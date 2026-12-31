//! Independent speaker check after target extraction. No voice data goes over the network.
use crate::{
    audio::read_wav_mono_16k,
    model::{download_file, windows_ascii_path},
};
use sherpa_onnx::{SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig};
use std::path::Path;

const MODEL: &str = "wespeaker_en_voxceleb_resnet34_LM.onnx";
const MODEL_BYTES: u64 = 26_530_589;
const RATE: usize = 16_000;
// Cosine similarity, not a probability. Tune against held-out office recordings.
pub const MATCH_FLOOR: f32 = 0.32;

pub struct SpeakerVerifier {
    extractor: SpeakerEmbeddingExtractor,
    reference: Vec<f32>,
}

impl SpeakerVerifier {
    pub fn load(root: &Path, profile: &Path) -> Result<Self, String> {
        Self::from_samples(root, &read_wav_mono_16k(profile)?)
    }

    pub fn from_samples(root: &Path, reference: &[f32]) -> Result<Self, String> {
        if reference.len() < 3 * RATE || !usable_enrollment(reference) {
            return Err("Record a clear voice profile in a quiet room first".into());
        }
        let model = root.join(MODEL);
        let installed = || model.metadata().is_ok_and(|m| m.len() == MODEL_BYTES);
        if !installed() {
            download_file(
                &format!(
                    "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/{MODEL}"
                ),
                &model,
                |_, _| {},
            )?;
        }
        if !installed() {
            return Err("Incomplete speaker model download".into());
        }
        let extractor = SpeakerEmbeddingExtractor::create(&SpeakerEmbeddingExtractorConfig {
            model: Some(windows_ascii_path(&model)?),
            ..Default::default()
        })
        .ok_or("Could not start WeSpeaker")?;
        let reference = embedding(&extractor, reference).ok_or("Could not read enrolled voice")?;
        Ok(Self {
            extractor,
            reference,
        })
    }

    // Check each few seconds so an early match cannot authorize an entire long recording.
    pub fn score(&self, samples: &[f32]) -> Option<f32> {
        let mut lowest = None;
        let block = (samples.len() / (4 * RATE)).max(1);
        for part in samples.chunks(samples.len().div_ceil(block).max(1)) {
            let Some(active) = trim_quiet(part) else {
                continue;
            };
            let current = embedding(&self.extractor, active)?;
            let sim = self
                .reference
                .iter()
                .zip(current)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            lowest = Some(lowest.map_or(sim, |prev: f32| prev.min(sim)));
        }
        lowest
    }

    // Score unvoiced-filtered whisper audio. Uses a single embedding up to 8s so a brief
    // noisy pause does not reject an otherwise clear whisper; for longer clips, takes the
    // median of 4s windows while still guarding against an imposter tail.
    pub fn score_whisper(&self, samples: &[f32]) -> Option<f32> {
        let active = trim_quiet(samples)?;
        if active.len() <= 8 * RATE {
            let current = embedding(&self.extractor, active)?;
            return Some(
                self.reference
                    .iter()
                    .zip(current)
                    .map(|(a, b)| a * b)
                    .sum::<f32>(),
            );
        }
        let block = (active.len() / (4 * RATE)).max(1);
        let mut scores = Vec::with_capacity(block);
        for part in active.chunks(active.len().div_ceil(block).max(1)) {
            let Some(seg) = trim_quiet(part) else {
                continue;
            };
            let Some(current) = embedding(&self.extractor, seg) else {
                continue;
            };
            let sim: f32 = self
                .reference
                .iter()
                .zip(current)
                .map(|(a, b)| a * b)
                .sum();
            scores.push(sim);
        }
        if scores.is_empty() {
            return None;
        }
        scores.sort_by(f32::total_cmp);
        let min_score = scores[0];
        let med_score = scores[scores.len() / 2];
        Some(if min_score < 0.30 { min_score } else { med_score })
    }
}

fn embedding(model: &SpeakerEmbeddingExtractor, audio: &[f32]) -> Option<Vec<f32>> {
    if audio.len() < RATE / 4 {
        return None;
    }
    let stream = model.create_stream()?;
    stream.accept_waveform(RATE as i32, audio);
    stream.input_finished();
    if !model.is_ready(&stream) {
        return None;
    }
    let mut v = model.compute(&stream)?;
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= 1e-8 {
        return None;
    }
    for x in &mut v {
        *x /= norm;
    }
    Some(v)
}

fn energy(frame: &[f32]) -> f32 {
    frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32
}

fn trim_quiet(samples: &[f32]) -> Option<&[f32]> {
    let energies: Vec<f32> = samples.chunks(320).map(energy).collect();
    if energies.is_empty() {
        return None;
    }
    let min_energy = 0.0003f32.powi(2);
    let mut nonzero: Vec<f32> = energies.iter().copied().filter(|&e| e > 1e-10).collect();
    let threshold = if nonzero.len() >= 10 {
        nonzero.sort_by(f32::total_cmp);
        let floor = nonzero[nonzero.len() * 15 / 100];
        let p90 = nonzero[nonzero.len() * 90 / 100];
        if p90 > floor * 4.0 {
            (floor * 2.5).min(p90 * 0.20).max(min_energy)
        } else {
            min_energy
        }
    } else {
        min_energy
    };
    let from = energies.iter().position(|&e| e > threshold)?.saturating_sub(5) * 320;
    let to = (energies.iter().rposition(|&e| e > threshold)? + 6) * 320;
    Some(&samples[from..to.min(samples.len())])
}

pub fn usable_enrollment(samples: &[f32]) -> bool {
    let mut levels: Vec<_> = samples.chunks_exact(320).map(energy).collect();
    if levels.len() < 150 || samples.iter().any(|s| !s.is_finite()) {
        return false;
    }
    levels.sort_by(f32::total_cmp);
    let floor = levels[levels.len() / 10];
    let threshold = (floor * 3.0).max(0.0004f32.powi(2));
    levels.iter().filter(|&&v| v > threshold).count() >= 50
        && samples.iter().filter(|s| s.abs() >= 0.999).count() < samples.len() / 100
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_short_clipped_and_stationary_enrollment() {
        assert!(!usable_enrollment(&vec![0.01; RATE * 4]));
        assert!(!usable_enrollment(&vec![0.0; RATE]));
        let mut voice = vec![0.0001; RATE * 4];
        voice[RATE..RATE * 3].fill(0.001);
        assert!(usable_enrollment(&voice));
        voice[RATE..RATE * 3].fill(1.0);
        assert!(!usable_enrollment(&voice));
    }

    #[test]
    fn trim_quiet_strips_boosted_room_tone_margins() {
        // Simulates 2s of post-AGC room tone (rms ~0.01) around 2s of speech (rms ~0.08)
        let mut clip = vec![0.01f32; RATE * 6];
        clip[RATE * 2..RATE * 4].fill(0.08);
        let trimmed = trim_quiet(&clip).expect("active speech should survive");
        assert!(trimmed.len() < RATE * 3, "len={}", trimmed.len());
        assert!(trimmed.len() >= RATE * 2, "len={}", trimmed.len());
    }
}

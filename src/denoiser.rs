use crate::model::{SAMPLE_RATE, download_file, windows_ascii_path};
use crate::settings::VoiceIsolationMode;
use crate::speaker::{MATCH_FLOOR, SpeakerVerifier};
use crate::whisper_dsp::post_isolation_normalize;
use sherpa_onnx::{
    OfflineSpeechDenoiser, OfflineSpeechDenoiserConfig, OfflineSpeechDenoiserDpdfNetModelConfig,
    OfflineSpeechDenoiserModelConfig, OfflineSpeechDenoiserVoxLockModelConfig,
    OnlineSpeechDenoiser, OnlineSpeechDenoiserConfig,
};
use std::fs;
use std::path::Path;

const DPDFNET2_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/dpdfnet2.onnx";
const VOXLOCK_ENROLL_URL: &str = "https://github.com/arbazsiddiqui/voxlock/releases/download/sherpa-onnx-models/voxlock_enroll.onnx";
const VOXLOCK_CHUNK_INT8_URL: &str = "https://github.com/arbazsiddiqui/voxlock/releases/download/sherpa-onnx-models/voxlock_chunk_int8.onnx";

/// Minimum WAV size (~3.0 s at 16 kHz mono 16-bit PCM = 96,044 bytes) required by VoxLock.
const MIN_VOICE_PROFILE_BYTES: u64 = 96_000;

/// Batch 320 ms at 16 kHz to amortize inference overhead.
const STREAM_CHUNK_SAMPLES: usize = 5120;

enum PrimaryDenoiser {
    /// Offline DPDFNet-2 honors `attenuation_limit_db = 15.0` (Online DPDFNet ignores it and
    /// over-attenuates soft syllables). Runs at ~6.7x RT on CPU.
    OfflineDpdfNet(OfflineSpeechDenoiser),
    PrivateWhisper(SpeakerVerifier),
    StreamingVoxLock {
        voxlock: OnlineSpeechDenoiser,
        verifier: SpeakerVerifier,
    },
}

pub const WHISPER_MATCH_FLOOR: f32 = 0.42;

fn check_whisper(
    score: Option<f32>,
    unvoiced_snr_db: f32,
    unvoiced_fraction: f32,
) -> Result<(), &'static str> {
    if !unvoiced_snr_db.is_finite() || unvoiced_snr_db < 4.0 {
        return Err("Whisper closer to the mic.");
    }
    if !unvoiced_fraction.is_finite() || unvoiced_fraction < 0.45 {
        return Err("Voiced speech detected.");
    }
    let Some(score) = score.filter(|s| s.is_finite()) else {
        return Err("Try a longer whisper.");
    };
    if score < WHISPER_MATCH_FLOOR {
        return Err("Whisper profile mismatch.");
    }
    Ok(())
}

pub struct VoiceDenoiser {
    primary: PrimaryDenoiser,
    mode: VoiceIsolationMode,
    threads: i32,
    enrolled_profile_mtime: Option<u64>,
    // Streaming buffers populated incrementally while the user speaks
    pending_in: Vec<f32>,
    pub last_score: Option<f32>,
    pub whisper_rejection: Option<&'static str>,
    stream_out: Vec<f32>,
}

impl VoiceDenoiser {
    pub fn load_or_download<F>(
        models_root: &Path,
        voice_profile: &Path,
        mode: VoiceIsolationMode,
        threads: i32,
        mut on_status: F,
    ) -> Result<Option<Self>, String>
    where
        F: FnMut(&str),
    {
        if mode == VoiceIsolationMode::Off {
            return Ok(None);
        }

        if mode.personalized() && !has_voice_profile(voice_profile) {
            return Err(format!(
                "{} needs enrollment in Microphone settings.",
                mode.short_label()
            ));
        }
        ensure_denoiser_files(models_root, mode, &mut on_status)?;
        on_status(&format!("Loading {}…", mode.short_label()));

        let root_str = windows_ascii_path(models_root)?;
        let denoiser_threads = threads.clamp(1, 2);

        let build_offline_dpdfnet = || -> Option<OfflineSpeechDenoiser> {
            let model_path = format!("{root_str}/dpdfnet2.onnx");
            let cfg = OfflineSpeechDenoiserConfig {
                model: OfflineSpeechDenoiserModelConfig {
                    dpdfnet: OfflineSpeechDenoiserDpdfNetModelConfig {
                        model: Some(model_path),
                        // True 15 dB suppression cap (honored by OfflineSpeechDenoiser) keeps
                        // soft syllables intact while removing loud laptop fan/room noise.
                        attenuation_limit_db: 15.0,
                    },
                    num_threads: denoiser_threads,
                    provider: Some("cpu".into()),
                    ..Default::default()
                },
            };
            OfflineSpeechDenoiser::create(&cfg)
        };

        let (primary, profile_mtime) = match mode {
            VoiceIsolationMode::DpdfNet2 => {
                let d = build_offline_dpdfnet().ok_or_else(|| {
                    format!(
                        "Failed to initialize sherpa-onnx OfflineSpeechDenoiser for {}",
                        mode.label()
                    )
                })?;
                (PrimaryDenoiser::OfflineDpdfNet(d), None)
            }
            VoiceIsolationMode::VoxLock => {
                on_status("Loading Office speaker check (27 MB)...");
                let verifier = SpeakerVerifier::load(models_root, voice_profile)?;
                let enroll_path = format!("{root_str}/voxlock/voxlock_enroll.onnx");
                let chunk_path = format!("{root_str}/voxlock/voxlock_chunk_int8.onnx");
                let voice_sample = Some(windows_ascii_path(voice_profile)?);
                let mtime =
                    Some(voice_profile_mtime(voice_profile).ok_or("Voice profile unavailable")?);
                let cfg = OnlineSpeechDenoiserConfig {
                    model: OfflineSpeechDenoiserModelConfig {
                        voxlock: OfflineSpeechDenoiserVoxLockModelConfig {
                            enroll_model: Some(enroll_path),
                            chunk_model: Some(chunk_path),
                            voice_sample,
                        },
                        num_threads: denoiser_threads,
                        provider: Some("cpu".into()),
                        ..Default::default()
                    },
                };
                let voxlock = OnlineSpeechDenoiser::create(&cfg).ok_or_else(|| {
                    format!(
                        "Failed to initialize sherpa-onnx OnlineSpeechDenoiser for {}",
                        mode.label()
                    )
                })?;
                (
                    PrimaryDenoiser::StreamingVoxLock { voxlock, verifier },
                    mtime,
                )
            }
            VoiceIsolationMode::PrivateWhisper => {
                let reference = crate::audio::read_wav_mono_16k(voice_profile)?;
                let prepared = crate::whisper_dsp::prepare_whisper_profile(&reference)?;
                let verifier = SpeakerVerifier::from_samples(models_root, &prepared)?;
                let stamp =
                    voice_profile_mtime(voice_profile).ok_or("Whisper profile unavailable")?;
                (PrimaryDenoiser::PrivateWhisper(verifier), Some(stamp))
            }
            VoiceIsolationMode::Off => unreachable!(),
        };

        Ok(Some(Self {
            primary,
            mode,
            threads: denoiser_threads,
            enrolled_profile_mtime: profile_mtime,
            pending_in: Vec::with_capacity(SAMPLE_RATE as usize * 10),
            last_score: None,
            whisper_rejection: None,
            stream_out: Vec::with_capacity(SAMPLE_RATE as usize * 15),
        }))
    }

    pub fn mode(&self) -> VoiceIsolationMode {
        self.mode
    }

    pub fn is_enrolled(&self) -> bool {
        self.enrolled_profile_mtime.is_some()
    }

    pub fn matches_config(
        &self,
        mode: VoiceIsolationMode,
        threads: i32,
        voice_profile: &Path,
    ) -> bool {
        let wanted_threads = threads.clamp(1, 2);
        if self.mode != mode || self.threads != wanted_threads {
            return false;
        }
        if mode.personalized() {
            let current_mtime = if has_voice_profile(voice_profile) {
                voice_profile_mtime(voice_profile)
            } else {
                None
            };
            self.enrolled_profile_mtime == current_mtime
        } else {
            true
        }
    }

    /// Reset streaming state at the start of a new dictation (<1 ms, no reload).
    pub fn begin_stream(&mut self) {
        if let PrimaryDenoiser::StreamingVoxLock { voxlock, .. } = &self.primary {
            voxlock.reset();
        }
        self.pending_in.clear();
        self.last_score = None;
        self.whisper_rejection = None;
        self.stream_out.clear();
    }

    /// Feed newly recorded 16 kHz mono samples incrementally while the user speaks.
    pub fn push_stream(&mut self, samples_16k: &[f32]) {
        if samples_16k.is_empty() {
            return;
        }
        match &self.primary {
            PrimaryDenoiser::OfflineDpdfNet(_) | PrimaryDenoiser::PrivateWhisper(_) => {
                // Accumulate resampled 16 kHz audio for fast offline 15 dB-capped DPDFNet-2 pass
                self.pending_in.extend_from_slice(samples_16k);
            }
            PrimaryDenoiser::StreamingVoxLock { voxlock, .. } => {
                self.pending_in.extend_from_slice(samples_16k);
                let mut chunks = self.pending_in.chunks_exact(STREAM_CHUNK_SAMPLES);
                for chunk in &mut chunks {
                    self.stream_out
                        .extend_from_slice(&voxlock.run(chunk, SAMPLE_RATE).samples);
                }
                let consumed = self.pending_in.len() - chunks.remainder().len();
                self.pending_in.drain(..consumed);
            }
        }
    }

    /// Flush the trailing partial chunk when recording ends and return the final isolated,
    /// soft-voice-normalized audio ready for ASR.
    pub fn finish_stream(&mut self, tail_16k: &[f32], soft_voice_boost: bool) -> (Vec<f32>, bool) {
        self.push_stream(tail_16k);
        let collected = match &self.primary {
            PrimaryDenoiser::PrivateWhisper(verifier) => {
                // Voiced-speech isolation can erase breath consonants. Instead, isolate unvoiced
                // frames + suppress voiced harmonics for WeSpeaker, then feed 140 Hz ASR audio.
                let raw = std::mem::take(&mut self.pending_in);
                let Some(prepared) = crate::whisper_dsp::prepare_private_whisper_verify(&raw) else {
                    self.whisper_rejection = Some("Whisper closer to the mic.");
                    return (Vec::new(), false);
                };
                self.last_score = verifier.score_whisper(&prepared.verify_samples);
                if let Err(reason) = check_whisper(
                    self.last_score,
                    prepared.unvoiced_snr_db,
                    prepared.unvoiced_fraction,
                ) {
                    self.whisper_rejection = Some(reason);
                    return (Vec::new(), false);
                }
                return (crate::whisper_dsp::private_whisper_for_asr(&raw), true);
            }
            PrimaryDenoiser::OfflineDpdfNet(dpdf) => {
                let raw = std::mem::take(&mut self.pending_in);
                if raw.is_empty() {
                    Vec::new()
                } else {
                    dpdf.run(&raw, SAMPLE_RATE).samples
                }
            }
            PrimaryDenoiser::StreamingVoxLock { voxlock, .. } => {
                if !self.pending_in.is_empty() {
                    let isolated = voxlock.run(&self.pending_in, SAMPLE_RATE);
                    self.stream_out.extend_from_slice(&isolated.samples);
                }
                self.stream_out.extend_from_slice(&voxlock.flush().samples);
                std::mem::take(&mut self.stream_out)
            }
        };
        self.pending_in.clear();
        let (out, has_speech, _) = post_isolation_normalize(&collected, soft_voice_boost);
        if !has_speech {
            return (Vec::new(), false);
        }
        if let PrimaryDenoiser::StreamingVoxLock { verifier, .. } = &self.primary {
            self.last_score = verifier.score(&out);
            if !self.last_score.is_some_and(|score| score >= MATCH_FLOOR) {
                return (Vec::new(), false);
            }
        }
        (out, true)
    }

    /// Snapshot of the trailing `max_secs` of audio for live pill captions.
    pub fn stream_tail_snapshot(&self, max_secs: usize) -> Vec<f32> {
        let max_len = (SAMPLE_RATE as usize).saturating_mul(max_secs.max(2));
        match &self.primary {
            PrimaryDenoiser::OfflineDpdfNet(dpdf) => {
                let start = self.pending_in.len().saturating_sub(max_len);
                let slice = &self.pending_in[start..];
                if slice.len() < SAMPLE_RATE as usize {
                    return Vec::new();
                }
                dpdf.run(slice, SAMPLE_RATE).samples
            }
            // Do not expose speech before the independent speaker check.
            PrimaryDenoiser::StreamingVoxLock { .. } | PrimaryDenoiser::PrivateWhisper(_) => {
                Vec::new()
            }
        }
    }
}

/// Prepare a voice enrollment recording for VoxLock without altering spectral phase:
/// keeps the natural raw mic timbre so `voxlock_enroll.onnx` matches live mic audio 1-to-1.
pub fn prepare_enrollment_samples(samples_16k: &[f32]) -> Vec<f32> {
    let (hpf_only, has_sp, _) = post_isolation_normalize(samples_16k, false);
    if has_sp && hpf_only.len() >= (SAMPLE_RATE as usize * 3) {
        hpf_only
    } else {
        samples_16k.to_vec()
    }
}

fn ensure_denoiser_files<F>(
    root: &Path,
    mode: VoiceIsolationMode,
    on_status: &mut F,
) -> Result<(), String>
where
    F: FnMut(&str),
{
    let files: Vec<(&str, &str, u64)> = match mode {
        VoiceIsolationMode::DpdfNet2 => {
            vec![("dpdfnet2.onnx", DPDFNET2_URL, 5_000_000)]
        }
        VoiceIsolationMode::VoxLock => vec![
            ("voxlock/voxlock_enroll.onnx", VOXLOCK_ENROLL_URL, 5_000_000),
            (
                "voxlock/voxlock_chunk_int8.onnx",
                VOXLOCK_CHUNK_INT8_URL,
                30_000_000,
            ),
        ],
        VoiceIsolationMode::Off | VoiceIsolationMode::PrivateWhisper => Vec::new(),
    };

    for (rel, url, min_bytes) in files {
        let dest = root.join(rel.replace('/', "\\"));
        let already_present = fs::metadata(&dest)
            .map(|m| m.len() >= min_bytes)
            .unwrap_or(false);
        if already_present {
            continue;
        }
        on_status(&format!("Downloading {rel}…"));
        download_file(url, &dest, |done, total| {
            if let Some(total) = total
                && total > 0
            {
                let pct = (done * 100) / total;
                on_status(&format!("Downloading {rel} ({pct}%)"));
            }
        })?;
    }
    Ok(())
}

pub fn has_voice_profile(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.len() >= MIN_VOICE_PROFILE_BYTES)
        .unwrap_or(false)
}

pub fn voice_profile_duration_secs(path: &Path) -> Option<f32> {
    let bytes = fs::metadata(path).ok()?.len();
    if bytes < MIN_VOICE_PROFILE_BYTES {
        return None;
    }
    let pcm_bytes = bytes.saturating_sub(44);
    let secs = pcm_bytes as f32 / (SAMPLE_RATE as f32 * 2.0);
    Some(secs)
}

fn voice_profile_mtime(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_gate_requires_unvoiced_snr_fraction_and_speaker_match() {
        assert!(check_whisper(Some(0.62), 20.0, 0.85).is_ok());
        assert!(check_whisper(Some(0.45), 6.0, 0.60).is_ok());
        // Stationary fan noise alone (low SNR) rejected even with high score
        assert!(check_whisper(Some(0.60), 1.8, 0.90).is_err());
        // Voiced speaker alone (low unvoiced fraction) rejected
        assert!(check_whisper(Some(0.60), 22.0, 0.27).is_err());
        // Different whisperer (low speaker score) rejected
        assert!(check_whisper(Some(0.39), 25.0, 0.90).is_err());
        assert!(check_whisper(None, 25.0, 0.90).is_err());
    }

    #[test]
    fn whisper_is_separate_and_fails_closed_without_enrollment() {
        let mode = VoiceIsolationMode::PrivateWhisper;
        assert_ne!(
            mode.profile_path(),
            VoiceIsolationMode::VoxLock.profile_path()
        );
        let root =
            std::env::temp_dir().join(format!("flow-whisper-missing-{}", std::process::id()));
        let result =
            VoiceDenoiser::load_or_download(&root, &root.join("missing.wav"), mode, 2, |_| {
                panic!("no downloads before enrollment")
            });
        assert!(matches!(result, Err(msg) if msg.contains("Private Whisper")));
    }

    #[test]
    fn office_without_profile_is_blocked_before_download() {
        let root = std::env::temp_dir().join(format!("flow-missing-{}", std::process::id()));
        let result = VoiceDenoiser::load_or_download(
            &root,
            &root.join("missing.wav"),
            VoiceIsolationMode::VoxLock,
            2,
            |_| panic!("should not download before enrollment"),
        );
        assert!(matches!(result, Err(msg) if msg.contains("enroll")));
    }
}

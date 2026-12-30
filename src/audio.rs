use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices.filter_map(|d| d.name().ok()).collect();
    names.sort();
    names.dedup();
    names
}

pub struct AudioRecorder {
    _stream: Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    peak_rms: Arc<AtomicU32>,
    clip_frames: Arc<AtomicU32>,
    source_rate: u32,
}

impl AudioRecorder {
    pub fn start(preferred_device: Option<&str>) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = preferred_device
            .and_then(|wanted| {
                host.input_devices()
                    .ok()?
                    .find(|d| d.name().ok().as_deref() == Some(wanted))
            })
            .or_else(|| host.default_input_device())
            .ok_or_else(|| "No microphone input device found".to_string())?;

        let supported = device
            .default_input_config()
            .map_err(|e| format!("Failed to query microphone format: {e}"))?;
        let source_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(
            source_rate as usize * 15,
        )));
        let level = Arc::new(AtomicU32::new(0));
        let peak_rms = Arc::new(AtomicU32::new(0));
        let clip_frames = Arc::new(AtomicU32::new(0));

        let err_fn = |err| {
            let _ = err;
        };

        let samples_cb = Arc::clone(&samples);
        let level_cb = Arc::clone(&level);
        let peak_cb = Arc::clone(&peak_rms);
        let clip_cb = Arc::clone(&clip_frames);

        let stream = match sample_format {
            SampleFormat::F32 => device
                .build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        push_interleaved_f32(data, channels, &samples_cb, &level_cb, &peak_cb, &clip_cb)
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to open f32 audio stream: {e}"))?,
            SampleFormat::I16 => device
                .build_input_stream(
                    &config,
                    move |data: &[i16], _| {
                        let mono: Vec<f32> = data
                            .chunks_exact(channels)
                            .map(|frame| {
                                frame.iter().map(|&s| s as f32 / 32768.0).sum::<f32>()
                                    / channels as f32
                            })
                            .collect();
                        push_mono(&mono, &samples_cb, &level_cb, &peak_cb, &clip_cb);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to open i16 audio stream: {e}"))?,
            SampleFormat::U16 => device
                .build_input_stream(
                    &config,
                    move |data: &[u16], _| {
                        let mono: Vec<f32> = data
                            .chunks_exact(channels)
                            .map(|frame| {
                                frame
                                    .iter()
                                    .map(|&s| (s as f32 / 32768.0) - 1.0)
                                    .sum::<f32>()
                                    / channels as f32
                            })
                            .collect();
                        push_mono(&mono, &samples_cb, &level_cb, &peak_cb, &clip_cb);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to open u16 audio stream: {e}"))?,
            other => return Err(format!("Unsupported microphone sample format: {other:?}")),
        };

        stream
            .play()
            .map_err(|e| format!("Failed to start microphone capture: {e}"))?;

        Ok(Self {
            _stream: stream,
            samples,
            level,
            peak_rms,
            clip_frames,
            source_rate,
        })
    }

    /// Live input level normalized to 0.0..=1.0 for the overlay meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Maximum RMS observed since recording started (used for dead/muted mic detection).
    pub fn peak_rms(&self) -> f32 {
        f32::from_bits(self.peak_rms.load(Ordering::Relaxed))
    }

    /// True if microphone input has clipped repeatedly during this recording.
    pub fn is_clipping(&self) -> bool {
        self.clip_frames.load(Ordering::Relaxed) >= 4
    }

    /// Non-destructive snapshot of the trailing `max_secs` of recorded audio at 16 kHz mono
    /// for live caption preview inside the floating pill.
    pub fn snapshot_16k(&self, max_secs: usize) -> Vec<f32> {
        let max_src = (self.source_rate as usize).saturating_mul(max_secs.max(2));
        let slice_copy = {
            let Ok(guard) = self.samples.lock() else {
                return Vec::new();
            };
            if guard.is_empty() {
                return Vec::new();
            }
            let start = guard.len().saturating_sub(max_src);
            guard[start..].to_vec()
        };
        resample_linear(&slice_copy, self.source_rate, TARGET_SAMPLE_RATE)
    }

    /// Stop capture and return resampled 16 kHz mono f32 samples plus audio duration in ms.
    pub fn stop(self) -> (Vec<f32>, u64) {
        drop(self._stream);
        let raw = self
            .samples
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        let resampled = resample_linear(&raw, self.source_rate, TARGET_SAMPLE_RATE);
        let duration_ms = (resampled.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64;
        (resampled, duration_ms)
    }
}

fn push_interleaved_f32(
    data: &[f32],
    channels: usize,
    samples: &Arc<Mutex<Vec<f32>>>,
    level: &Arc<AtomicU32>,
    peak_rms: &Arc<AtomicU32>,
    clip_frames: &Arc<AtomicU32>,
) {
    if channels == 1 {
        push_mono(data, samples, level, peak_rms, clip_frames);
        return;
    }
    let mono: Vec<f32> = data
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect();
    push_mono(&mono, samples, level, peak_rms, clip_frames);
}

fn push_mono(
    mono: &[f32],
    samples: &Arc<Mutex<Vec<f32>>>,
    level: &Arc<AtomicU32>,
    peak_rms: &Arc<AtomicU32>,
    clip_frames: &Arc<AtomicU32>,
) {
    if mono.is_empty() {
        return;
    }
    let mut sum_sq = 0.0f32;
    let mut clipped = false;
    for &s in mono {
        sum_sq += s * s;
        if s.abs() >= 0.985 {
            clipped = true;
        }
    }
    let rms = (sum_sq / mono.len() as f32).sqrt();
    let meter = (rms * 7.5).clamp(0.0, 1.0);
    level.store(meter.to_bits(), Ordering::Relaxed);
    let prev_peak = f32::from_bits(peak_rms.load(Ordering::Relaxed));
    if rms > prev_peak {
        peak_rms.store(rms.to_bits(), Ordering::Relaxed);
    }
    if clipped {
        clip_frames.fetch_add(1, Ordering::Relaxed);
    }
    if let Ok(mut guard) = samples.lock() {
        guard.extend_from_slice(mono);
    }
}

pub fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return input.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((input.len() as f64) / ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = i as f64 * ratio;
        let idx = src.floor() as usize;
        let frac = (src - idx as f64) as f32;
        let a = input[idx.min(input.len() - 1)];
        let b = input[(idx + 1).min(input.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// Read a 16-bit or 32-bit float PCM WAV file for CLI benchmarking.
pub fn read_wav_mono_16k(path: &std::path::Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Unsupported file: expected RIFF WAVE".into());
    }
    let mut pos = 12usize;
    let mut audio_format = 1u16;
    let mut channels = 1u16;
    let mut sample_rate = TARGET_SAMPLE_RATE;
    let mut bits_per_sample = 16u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = (body_start + size).min(bytes.len());
        if id == b"fmt " && body_end - body_start >= 16 {
            audio_format = u16::from_le_bytes(bytes[body_start..body_start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(bytes[body_start + 2..body_start + 4].try_into().unwrap());
            sample_rate = u32::from_le_bytes(bytes[body_start + 4..body_start + 8].try_into().unwrap());
            bits_per_sample = u16::from_le_bytes(bytes[body_start + 14..body_start + 16].try_into().unwrap());
        } else if id == b"data" {
            data_slice = Some(&bytes[body_start..body_end]);
        }
        pos = body_start + size + (size % 2);
    }

    let data = data_slice.ok_or_else(|| "WAV file has no data chunk".to_string())?;
    let ch = channels.max(1) as usize;
    let mono: Vec<f32> = match (audio_format, bits_per_sample) {
        (1, 16) => data
            .chunks_exact(2 * ch)
            .map(|frame| {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]);
                    sum += s as f32 / 32768.0;
                }
                sum / ch as f32
            })
            .collect(),
        (3, 32) => data
            .chunks_exact(4 * ch)
            .map(|frame| {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let s = f32::from_le_bytes(frame[c * 4..c * 4 + 4].try_into().unwrap());
                    sum += s;
                }
                sum / ch as f32
            })
            .collect(),
        _ => return Err(format!("Unsupported WAV format={audio_format}, bits={bits_per_sample}")),
    };
    Ok(resample_linear(&mono, sample_rate, TARGET_SAMPLE_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_to_16k() {
        let input = vec![0.25f32; 48_000];
        let out = resample_linear(&input, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!((out[0] - 0.25).abs() < 1e-6);
    }
}

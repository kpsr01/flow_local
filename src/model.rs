use crate::settings::ModelVariant;
use sherpa_onnx::{
    OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
    OfflineWhisperModelConfig,
};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use windows::Win32::Storage::FileSystem::GetShortPathNameW;

pub const SAMPLE_RATE: i32 = 16_000;
const PEEL_HF_BASE_URL: &str = "https://huggingface.co/BananaPeelLabs/peel-listen-1/resolve/main";
const PARAKEET_V3_HF_URL: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main";
const WHISPER_BASE_HF_URL: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base/resolve/main";
const MIN_SILENCE_RMS: f32 = 0.0015;

pub struct PeelEngine {
    recognizer: OfflineRecognizer,
    variant: ModelVariant,
    threads: i32,
}

impl PeelEngine {
    pub fn load_or_download<F>(
        models_root: &Path,
        variant: ModelVariant,
        threads: i32,
        mut on_status: F,
    ) -> Result<Self, String>
    where
        F: FnMut(&str),
    {
        ensure_model_files(models_root, variant, &mut on_status)?;
        on_status(&format!("Loading {}…", variant.label()));

        let root_str = windows_ascii_path(models_root)?;
        let dir = variant.folder_name();

        let recognizer = match variant {
            ModelVariant::Int8_71Mb | ModelVariant::Int4_46Mb => {
                let encoder = format!("{root_str}/{dir}/encoder.int8.onnx");
                let decoder = format!("{root_str}/{dir}/decoder.int8.onnx");
                let joiner = format!("{root_str}/{dir}/joiner.int8.onnx");
                let tokens = format!("{root_str}/{dir}/tokens.txt");
                let bpe_vocab = format!("{root_str}/bpe.vocab");
                let low_mem_cfg = format!("{root_str}/low-memory.cfg");

                let build_config = |provider: String| {
                    let mut config = OfflineRecognizerConfig::default();
                    config.feat_config.sample_rate = SAMPLE_RATE;
                    config.feat_config.feature_dim = 80;
                    config.model_config = OfflineModelConfig {
                        transducer: OfflineTransducerModelConfig {
                            encoder: Some(encoder.clone()),
                            decoder: Some(decoder.clone()),
                            joiner: Some(joiner.clone()),
                        },
                        tokens: Some(tokens.clone()),
                        num_threads: threads,
                        provider: Some(provider),
                        model_type: Some("transducer".into()),
                        modeling_unit: Some("bpe".into()),
                        bpe_vocab: Some(bpe_vocab.clone()),
                        ..Default::default()
                    };
                    config.decoding_method = Some("modified_beam_search".into());
                    config.max_active_paths = 4;
                    config.hotwords_score = 1.0;
                    config
                };

                OfflineRecognizer::create(&build_config(format!("cpu:{low_mem_cfg}")))
                    .or_else(|| OfflineRecognizer::create(&build_config("cpu".into())))
                    .ok_or_else(|| {
                        "Failed to initialize sherpa-onnx OfflineRecognizer for Peel Listen 1"
                            .to_string()
                    })?
            }
            ModelVariant::ParakeetTdtV3 => {
                let encoder = format!("{root_str}/{dir}/encoder.int8.onnx");
                let decoder = format!("{root_str}/{dir}/decoder.int8.onnx");
                let joiner = format!("{root_str}/{dir}/joiner.int8.onnx");
                let tokens = format!("{root_str}/{dir}/tokens.txt");

                let mut config = OfflineRecognizerConfig::default();
                config.model_config = OfflineModelConfig {
                    transducer: OfflineTransducerModelConfig {
                        encoder: Some(encoder),
                        decoder: Some(decoder),
                        joiner: Some(joiner),
                    },
                    tokens: Some(tokens),
                    num_threads: threads,
                    provider: Some("cpu".into()),
                    model_type: Some("nemo_transducer".into()),
                    ..Default::default()
                };
                config.decoding_method = Some("greedy_search".into());

                OfflineRecognizer::create(&config).ok_or_else(|| {
                    "Failed to initialize sherpa-onnx OfflineRecognizer for Parakeet TDT 0.6B v3"
                        .to_string()
                })?
            }
            ModelVariant::WhisperBaseMulti => {
                let encoder = format!("{root_str}/{dir}/base-encoder.int8.onnx");
                let decoder = format!("{root_str}/{dir}/base-decoder.int8.onnx");
                let tokens = format!("{root_str}/{dir}/base-tokens.txt");

                Self::whisper_recognizer(encoder, decoder, tokens, "", threads)?
            }
        };

        Ok(Self {
            recognizer,
            variant,
            threads,
        })
    }

    fn whisper_recognizer(encoder: String, decoder: String, tokens: String, language: &str, threads: i32) -> Result<OfflineRecognizer, String> {
        let mut config = OfflineRecognizerConfig::default();
        config.feat_config.sample_rate = SAMPLE_RATE;
        config.feat_config.feature_dim = 80;
        config.model_config = OfflineModelConfig {
            whisper: OfflineWhisperModelConfig {
                encoder: Some(encoder),
                decoder: Some(decoder),
                language: Some(language.to_owned()),
                task: Some("transcribe".into()),
                tail_paddings: -1,
                enable_token_timestamps: false,
                enable_segment_timestamps: false,
            },
            tokens: Some(tokens),
            num_threads: threads,
            provider: Some("cpu".into()),
            ..Default::default()
        };
        config.decoding_method = Some("greedy_search".into());

        OfflineRecognizer::create(&config).ok_or_else(|| {
            "Failed to initialize sherpa-onnx OfflineRecognizer for Whisper"
                .to_string()
        })
    }

    pub fn variant(&self) -> ModelVariant {
        self.variant
    }

    pub fn threads(&self) -> i32 {
        self.threads
    }

    /// Transcribe 16 kHz mono f32 audio into text using default silence threshold.
    pub fn transcribe(&self, samples: &[f32], hotwords: &[String]) -> String {
        self.transcribe_with_min_rms(samples, hotwords, MIN_SILENCE_RMS)
    }

    /// Transcribe 16 kHz mono f32 audio into text with a configurable silence RMS floor
    /// (lowered when Whisper Mode / SNR gating has already validated speech presence).
    pub fn transcribe_with_min_rms(
        &self,
        samples: &[f32],
        hotwords: &[String],
        min_rms: f32,
    ) -> String {
        if samples.is_empty() || rms(samples) < min_rms {
            return String::new();
        }

        let formatted_hotwords = if self.variant.is_peel() {
            format_hotwords(hotwords)
        } else {
            String::new()
        };
        let mut parts_text = Vec::new();
        for piece in split_pieces(samples, SAMPLE_RATE as usize) {
            let mut padded = piece.to_vec();
            let min_samples = SAMPLE_RATE as usize;
            if padded.len() < min_samples {
                padded.resize(min_samples, 0.0);
            }

            let stream = if formatted_hotwords.is_empty() {
                self.recognizer.create_stream()
            } else {
                self.recognizer
                    .create_stream_with_hotwords(&formatted_hotwords)
            };
            stream.accept_waveform(SAMPLE_RATE, &padded);
            self.recognizer.decode(&stream);
            if let Some(result) = stream.get_result() {
                let decoded = if self.variant.is_peel() {
                    decode_peel_tokens(&result.text)
                } else if self.variant == ModelVariant::WhisperBaseMulti {
                    filter_whisper_hallucination(result.text.trim())
                } else {
                    result.text.trim().to_string()
                };
                if !decoded.is_empty() {
                    parts_text.push(decoded);
                }
            }
        }
        parts_text.join(" ")
    }
}

fn ensure_model_files<F>(root: &Path, variant: ModelVariant, on_status: &mut F) -> Result<(), String>
where
    F: FnMut(&str),
{
    let dir = variant.folder_name();
    let files: Vec<(String, String, u64)> = match variant {
        ModelVariant::Int8_71Mb | ModelVariant::Int4_46Mb => vec![
            (
                format!("{dir}/encoder.int8.onnx"),
                format!("{PEEL_HF_BASE_URL}/{dir}/encoder.int8.onnx"),
                1_000_000u64,
            ),
            (
                format!("{dir}/decoder.int8.onnx"),
                format!("{PEEL_HF_BASE_URL}/{dir}/decoder.int8.onnx"),
                100_000u64,
            ),
            (
                format!("{dir}/joiner.int8.onnx"),
                format!("{PEEL_HF_BASE_URL}/{dir}/joiner.int8.onnx"),
                50_000u64,
            ),
            (
                format!("{dir}/tokens.txt"),
                format!("{PEEL_HF_BASE_URL}/{dir}/tokens.txt"),
                100u64,
            ),
            (
                "bpe.vocab".to_string(),
                format!("{PEEL_HF_BASE_URL}/bpe.vocab"),
                100u64,
            ),
            (
                "low-memory.cfg".to_string(),
                format!("{PEEL_HF_BASE_URL}/low-memory.cfg"),
                10u64,
            ),
        ],
        ModelVariant::ParakeetTdtV3 => vec![
            (
                format!("{dir}/encoder.int8.onnx"),
                format!("{PARAKEET_V3_HF_URL}/encoder.int8.onnx"),
                400_000_000u64,
            ),
            (
                format!("{dir}/decoder.int8.onnx"),
                format!("{PARAKEET_V3_HF_URL}/decoder.int8.onnx"),
                5_000_000u64,
            ),
            (
                format!("{dir}/joiner.int8.onnx"),
                format!("{PARAKEET_V3_HF_URL}/joiner.int8.onnx"),
                2_000_000u64,
            ),
            (
                format!("{dir}/tokens.txt"),
                format!("{PARAKEET_V3_HF_URL}/tokens.txt"),
                10_000u64,
            ),
        ],
        ModelVariant::WhisperBaseMulti => vec![
            (
                format!("{dir}/base-encoder.int8.onnx"),
                format!("{WHISPER_BASE_HF_URL}/base-encoder.int8.onnx"),
                15_000_000u64,
            ),
            (
                format!("{dir}/base-decoder.int8.onnx"),
                format!("{WHISPER_BASE_HF_URL}/base-decoder.int8.onnx"),
                80_000_000u64,
            ),
            (
                format!("{dir}/base-tokens.txt"),
                format!("{WHISPER_BASE_HF_URL}/base-tokens.txt"),
                100_000u64,
            ),
        ],
    };

    for (rel, url, min_bytes) in &files {
        let dest = root.join(rel.replace('/', "\\"));
        let already_present = fs::metadata(&dest)
            .map(|m| m.len() >= *min_bytes)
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

pub(crate) fn download_file<F>(url: &str, dest: &Path, mut on_progress: F) -> Result<(), String>
where
    F: FnMut(u64, Option<u64>),
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let response = ureq::get(url)
        .call()
        .map_err(|e| format!("download {url} failed: {e}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());

    let temp: PathBuf = dest.with_extension(format!("{}.download", std::process::id()));
    let mut reader = response.into_reader();
    let result = (|| -> io::Result<()> {
        let mut out = File::create(&temp)?;
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        let mut last_reported_pct = u64::MAX;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            written += n as u64;
            if let Some(t) = total
                && t > 0
            {
                let pct = (written * 100) / t;
                if pct != last_reported_pct {
                    last_reported_pct = pct;
                    on_progress(written, Some(t));
                }
            }
        }
        out.flush()?;
        Ok(())
    })();

    if let Err(err) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("writing {} failed: {err}", dest.display()));
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&temp, dest).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("rename failed for {}: {e}", dest.display())
    })
}

pub(crate) fn windows_ascii_path(path: &Path) -> Result<String, String> {
    let raw = path.to_string_lossy().to_string();
    if raw.is_ascii() {
        return Ok(raw.replace('\\', "/"));
    }
    let wide: Vec<u16> = raw.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    let len = unsafe {
        GetShortPathNameW(
            windows::core::PCWSTR(wide.as_ptr()),
            Some(&mut buf),
        )
    };
    if len > 0 && (len as usize) < buf.len() {
        let short = String::from_utf16_lossy(&buf[..len as usize]);
        if short.is_ascii() {
            return Ok(short.replace('\\', "/"));
        }
    }
    Err(format!(
        "Model folder path contains non-ASCII characters and no short path is available: {raw}"
    ))
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Split audio longer than 25 s at the quietest 200 ms window in [15 s, 25 s],
/// matching Peel Listen 1's and Whisper's 30-second window constraint.
pub fn split_pieces(mut audio: &[f32], rate: usize) -> Vec<&[f32]> {
    let shortest = 15 * rate;
    let longest = 25 * rate;
    let step = (rate / 5).max(1);
    let hop = (step / 2).max(1);
    let mut pieces = Vec::new();

    while audio.len() > longest {
        let window = &audio[shortest..longest];
        let mut best_idx = 0usize;
        let mut best_energy = f64::INFINITY;
        let mut i = 0usize;
        while i + step <= window.len() {
            let energy: f64 = window[i..i + step]
                .iter()
                .map(|&s| (s as f64) * (s as f64))
                .sum::<f64>()
                / step as f64;
            if energy < best_energy {
                best_energy = energy;
                best_idx = i;
            }
            i += hop;
        }
        let cut = shortest + best_idx + hop;
        pieces.push(&audio[..cut]);
        audio = &audio[cut..];
    }
    if !audio.is_empty() {
        pieces.push(audio);
    }
    pieces
}

/// Format hotwords for sherpa-onnx `modified_beam_search` (slash-separated lowercase phrases).
pub fn format_hotwords(words: &[String]) -> String {
    words
        .iter()
        .filter_map(|w| {
            let cleaned: String = w
                .chars()
                .map(|c| {
                    let lc = c.to_ascii_lowercase();
                    if lc.is_ascii_lowercase() || lc == '\'' || lc == ' ' {
                        lc
                    } else {
                        ' '
                    }
                })
                .collect();
            let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.is_empty() {
                None
            } else {
                Some(collapsed)
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Decode Peel Listen 1's inline model tokens (`<cap>`, `<upp>`, `<.>`, `<,>`, `<?>`, `<unk>`).
pub fn decode_peel_tokens(raw: &str) -> String {
    let mut spaced = String::with_capacity(raw.len() + 16);
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel_end) = raw[i + 1..].find('>')
        {
            let tag = &raw[i..=i + 1 + rel_end];
            if !tag.contains(' ') && !tag[1..tag.len() - 1].contains('<') {
                spaced.push(' ');
                spaced.push_str(tag);
                spaced.push(' ');
                i += tag.len();
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        spaced.push(ch);
        i += ch.len_utf8();
    }

    let mut out: Vec<String> = Vec::new();
    for token in spaced.split_whitespace() {
        match token {
            "<cap>" => {
                if let Some(last) = out.last_mut() {
                    *last = capitalize_first_ascii_letter(last);
                }
            }
            "<upp>" => {
                if let Some(last) = out.last_mut() {
                    *last = last.to_uppercase();
                }
            }
            "<.>" | "<,>" | "<?>" => {
                if let Some(last) = out.last_mut() {
                    last.push(token.as_bytes()[1] as char);
                }
            }
            "<unk>" => {}
            word => out.push(word.to_string()),
        }
    }
    out.join(" ")
}

fn capitalize_first_ascii_letter(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut done = false;
    for ch in s.chars() {
        if !done && ch.is_ascii_lowercase() {
            result.push(ch.to_ascii_uppercase());
            done = true;
        } else {
            result.push(ch);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_peel_inline_tokens() {
        assert_eq!(
            decode_peel_tokens("hey <cap> peel <cap> <,> how are you <?>"),
            "Hey Peel, how are you?"
        );
        assert_eq!(
            decode_peel_tokens("use api <upp> keys <.> <unk>"),
            "use API keys."
        );
    }

    #[test]
    fn formats_hotwords() {
        let words = vec!["Bob Seger".into(), "Kubernetes!".into(), "  ".into()];
        assert_eq!(format_hotwords(&words), "bob seger/kubernetes");
    }

    #[test]
    fn splits_long_audio_at_quietest_point() {
        let rate = 1000;
        let mut audio = vec![0.5f32; 30 * rate];
        for s in &mut audio[18 * rate..19 * rate] {
            *s = 0.0;
        }
        let pieces = split_pieces(&audio, rate);
        assert_eq!(pieces.len(), 2);
        assert!((18 * rate..=19 * rate).contains(&pieces[0].len()));
        assert_eq!(pieces[0].len() + pieces[1].len(), audio.len());
    }

    #[test]
    fn filters_whisper_bracket_hallucinations() {
        assert_eq!(filter_whisper_hallucination("[Countdown]"), "");
        assert_eq!(filter_whisper_hallucination("[Sidebar sounds]"), "");
        assert_eq!(filter_whisper_hallucination("(sighs)"), "");
        assert_eq!(filter_whisper_hallucination("[BREATHES INDISTINCT"), "");
        assert_eq!(
            filter_whisper_hallucination("Hello, one two three."),
            "Hello, one two three."
        );
    }
}

/// Drop standalone Whisper non-speech caption hallucinations (e.g. `[Countdown]`, `[Sidebar sounds]`).
fn filter_whisper_hallucination(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return String::new();
    }
    let bracketed = (t.starts_with('[') && (t.ends_with(']') || !t.contains(']')))
        || (t.starts_with('(') && t.ends_with(')'))
        || (t.starts_with('*') && t.ends_with('*'));
    if bracketed {
        return String::new();
    }
    t.to_string()
}

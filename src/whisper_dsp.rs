use crate::settings::WhisperMode;
use std::f32::consts::PI;

const SAMPLE_RATE: f32 = 16_000.0;
const FRAME_LEN: usize = 320; // 20 ms at 16 kHz
const FFT_SIZE: usize = 512;
const FFT_HOP: usize = 256; // 50% overlap Hann window

const WHISPER_FFT_SIZE: usize = 1024;
const WHISPER_FFT_HOP: usize = 256;

/// Acoustic analysis of a 16 kHz mono recording used for Alexa-inspired
/// automatic whisper detection and SNR-aware silence gating.
#[derive(Clone, Copy, Debug, Default)]
pub struct WhisperAnalysis {
    pub overall_rms: f32,
    pub active_rms: f32,
    pub noise_floor_rms: f32,
    pub snr_db: f32,
    pub high_low_ratio: f32,
    pub voicing_ratio: f32,
    pub active_voicing: f32,
    pub has_speech: bool,
    pub is_whisper: bool,
}

#[derive(Clone, Debug)]
pub struct PrivateWhisperPrepared {
    pub verify_samples: Vec<f32>,
    pub unvoiced_snr_db: f32,
    pub unvoiced_fraction: f32,
}

#[derive(Clone, Debug)]
pub struct WhisperProcessResult {
    pub samples: Vec<f32>,
    pub analysis: WhisperAnalysis,
    pub applied_whisper_dsp: bool,
}

/// Analyze 16 kHz mono audio and optionally apply the whisper-safe DSP chain
/// (140 Hz HPF -> stationary-only Wiener spectral subtraction -> formant presence EQ
/// -> RMS-guided AGC + soft-knee limiter).
///
/// Crucially avoids pitch-based neural denoisers (like RNNoise/GTCRN/DeepFilterNet),
/// which treat unvoiced whispered speech (F0 = 0) as background noise and mute syllables.
pub fn process_for_asr(samples: &[f32], mode: WhisperMode) -> WhisperProcessResult {
    if samples.is_empty() {
        return WhisperProcessResult {
            samples: Vec::new(),
            analysis: WhisperAnalysis::default(),
            applied_whisper_dsp: false,
        };
    }

    // 1. Always analyze after a 140 Hz high-pass filter so fan/HVAC rumble doesn't skew RMS/tilt.
    let hpf = high_pass_biquad(samples, SAMPLE_RATE, 140.0, 0.7071);
    let analysis = analyze_hpf_audio(&hpf);

    let should_apply = match mode {
        WhisperMode::Off => false,
        WhisperMode::On => analysis.has_speech,
        WhisperMode::Auto => analysis.has_speech && analysis.is_whisper,
    };

    if !should_apply {
        return WhisperProcessResult {
            samples: samples.to_vec(),
            analysis,
            applied_whisper_dsp: false,
        };
    }

    let enhanced = enhance_whisper_hpf(&hpf);
    WhisperProcessResult {
        samples: enhanced,
        analysis,
        applied_whisper_dsp: true,
    }
}

/// Post-isolation conditioning after neural denoising (DPDFNet-2 or VoxLock 1.2):
/// 1. Gentle 100 Hz HPF to remove DC/sub-sonic thump.
/// 2. Checks active-frame RMS to confirm real target speech survived isolation
///    (pure room noise or erased background talkers drop near zero).
/// 3. When `boost_soft_voice` is enabled, lifts lightly spoken voice cleanly to ~0.08 active RMS
///    (capped at +24 dB) with a soft-knee tanh limiter so Peel/Whisper never miss soft speech.
pub fn post_isolation_normalize(samples: &[f32], boost_soft_voice: bool) -> (Vec<f32>, bool, f32) {
    if samples.is_empty() {
        return (Vec::new(), false, 0.0);
    }
    let hpf = high_pass_biquad(samples, SAMPLE_RATE, 100.0, 0.7071);

    let mut frame_rms: Vec<f32> = hpf
        .chunks(FRAME_LEN)
        .filter(|c| c.len() >= FRAME_LEN / 2)
        .map(slice_rms)
        .collect();
    let active_rms = if frame_rms.is_empty() {
        slice_rms(&hpf)
    } else {
        frame_rms.sort_by(|a, b| a.total_cmp(b));
        let top = (frame_rms.len() / 4).clamp(1, 24);
        frame_rms[frame_rms.len() - top..].iter().sum::<f32>() / top as f32
    };

    // Allow quieter sustained sound when it stands out from the local floor.
    let noise = frame_rms.get(frame_rms.len() / 5).copied().unwrap_or(0.0);
    let soft = boost_soft_voice && active_rms > noise * 2.0
        && frame_rms.iter().filter(|&&r| r >= 0.00015).count() >= 6;
    let minimum = if soft { 0.0002 } else { 0.0006 };
    if !active_rms.is_finite() || active_rms < minimum {
        return (Vec::new(), false, active_rms);
    }

    if !boost_soft_voice {
        return (hpf, true, active_rms);
    }

    const TARGET_ACTIVE_RMS: f32 = 0.08;
    const MAX_GAIN: f32 = 16.0; // +24 dB cap
    const LIMIT_KNEE: f32 = 0.92;
    let gain = (TARGET_ACTIVE_RMS / active_rms).clamp(1.0, MAX_GAIN);
    let out = hpf
        .iter()
        .map(|&s| {
            let boosted = s * gain;
            LIMIT_KNEE * (boosted / LIMIT_KNEE).tanh()
        })
        .collect();
    (out, true, active_rms)
}

/// Skip leading hardware/driver cold-start digital silence (e.g. Intel SST ~150 ms zero mute),
/// capped at 1 second so genuinely silent recordings still pass through and fail the SNR gate.
pub fn trim_leading_mute(samples: &[f32]) -> &[f32] {
    let max_skip = (SAMPLE_RATE as usize).min(samples.len().saturating_sub(FRAME_LEN));
    let mut start = 0usize;
    while start + FRAME_LEN <= max_skip {
        if slice_rms(&samples[start..start + FRAME_LEN]) > 5e-5 {
            break;
        }
        start += FRAME_LEN;
    }
    &samples[start..]
}

// Extract unvoiced frames, suppress narrowband voiced harmonics from nearby talkers
// (1024-pt STFT median comb suppressor + gentle stationary Wiener), and normalize for
// WeSpeaker verification. Applied identically to enrollment and live dictations.
pub fn prepare_private_whisper_verify(samples: &[f32]) -> Option<PrivateWhisperPrepared> {
    let trimmed = trim_leading_mute(samples);
    if trimmed.len() < FRAME_LEN * 12 {
        return None;
    }
    let h140 = high_pass_biquad(trimmed, SAMPLE_RATE, 140.0, 0.7071);
    let h600 = high_pass_biquad(trimmed, SAMPLE_RATE, 600.0, 0.7071);
    let num_frames = trimmed.len() / FRAME_LEN;
    if num_frames < 12 {
        return None;
    }

    let mut voics = Vec::with_capacity(num_frames);
    let mut rmss = Vec::with_capacity(num_frames);
    let mut nz_rmss = Vec::with_capacity(num_frames);
    for i in 0..num_frames {
        let s = i * FRAME_LEN;
        let v = biased_autocorrelation_voicing(&h140[s..s + FRAME_LEN]);
        let r = slice_rms(&h600[s..s + FRAME_LEN]);
        voics.push(v);
        rmss.push(r);
        if r > 5e-5 {
            nz_rmss.push(r);
        }
    }
    if nz_rmss.len() < 12 {
        return None;
    }
    nz_rmss.sort_by(f32::total_cmp);
    let overall_floor = nz_rmss[nz_rmss.len() / 5];

    let mut unv_idx = Vec::with_capacity(num_frames);
    let mut unv_rmss = Vec::with_capacity(num_frames);
    for i in 0..num_frames {
        if voics[i] < 0.48 {
            unv_idx.push(i);
            if rmss[i] > 5e-5 {
                unv_rmss.push(rmss[i]);
            }
        }
    }
    if unv_rmss.len() < 12 {
        return None;
    }
    unv_rmss.sort_by(f32::total_cmp);
    let u_floor = unv_rmss[unv_rmss.len() / 5];
    let top = (unv_rmss.len() / 4).clamp(1, 24);
    let u_active = unv_rmss[unv_rmss.len() - top..].iter().sum::<f32>() / top as f32;
    let unvoiced_snr_db = 20.0 * ((u_active + 1e-7) / (u_floor + 1e-7)).log10();

    let act_thr = (overall_floor * 2.0).max(u_active * 0.25);
    let mut act_total = 0usize;
    let mut act_unvoiced = 0usize;
    for i in 0..num_frames {
        if rmss[i] >= act_thr {
            act_total += 1;
            if voics[i] < 0.55 {
                act_unvoiced += 1;
            }
        }
    }
    let unvoiced_fraction = if act_total > 0 {
        act_unvoiced as f32 / act_total as f32
    } else {
        0.0
    };

    let mut kept = Vec::with_capacity(unv_idx.len() * FRAME_LEN);
    for &i in &unv_idx {
        let s = i * FRAME_LEN;
        kept.extend_from_slice(&h600[s..s + FRAME_LEN]);
    }
    let cleaned = suppress_harmonics_and_wiener_1024(&kept);
    let verify_samples = apply_agc_and_soft_limiter(&cleaned);

    Some(PrivateWhisperPrepared {
        verify_samples,
        unvoiced_snr_db,
        unvoiced_fraction,
    })
}

// Preserve whispered F1 vowel formants (300-600 Hz) for ASR after speaker verification passes.
// Smoothly ducks unambiguously voiced background-speaker bursts and guides AGC from unvoiced
// frames so a louder nearby talker cannot crush the whisper's gain.
pub fn private_whisper_for_asr(samples: &[f32]) -> Vec<f32> {
    let trimmed = trim_leading_mute(samples);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let h140 = high_pass_biquad(trimmed, SAMPLE_RATE, 140.0, 0.7071);
    let h600 = high_pass_biquad(trimmed, SAMPLE_RATE, 600.0, 0.7071);
    let num_frames = h140.len() / FRAME_LEN;
    if num_frames == 0 {
        return apply_agc_and_soft_limiter(&h140);
    }

    let mut voics = Vec::with_capacity(num_frames);
    let mut is_voiced_burst = vec![false; num_frames];
    for i in 0..num_frames {
        let s = i * FRAME_LEN;
        let f140 = &h140[s..s + FRAME_LEN];
        let f600 = &h600[s..s + FRAME_LEN];
        let v = biased_autocorrelation_voicing(f140);
        voics.push(v);
        let mut e_low = 0.0f32;
        let mut e_hi = 0.0f32;
        for j in 0..FRAME_LEN {
            let low = f140[j] - f600[j];
            e_low += low * low;
            e_hi += f600[j] * f600[j];
        }
        // Duck strongly voiced modal speech frames (high periodicity with low-band energy
        // or strong harmonic structure) so nearby voiced talkers do not hijack ASR or AGC.
        if v > 0.62 && (e_low > e_hi * 0.7 || v > 0.75) {
            is_voiced_burst[i] = true;
        }
    }

    // Expand sustained voiced-talker runs (3+ frames = >=60 ms) by +/- 1 frame to soften
    // adjacent voiced-talker consonants without touching genuine unvoiced whispers.
    let mut duck_frame = is_voiced_burst.clone();
    let mut run = 0usize;
    for i in 0..=num_frames {
        if i < num_frames && is_voiced_burst[i] {
            run += 1;
        } else {
            if run >= 3 {
                let start = i - run;
                if start > 0 {
                    duck_frame[start - 1] = true;
                }
                if i < num_frames {
                    duck_frame[i] = true;
                }
            }
            run = 0;
        }
    }

    let mut raw_gain = vec![1.0f32; h140.len()];
    for (i, &duck) in duck_frame.iter().enumerate() {
        if duck {
            let s = i * FRAME_LEN;
            raw_gain[s..s + FRAME_LEN].fill(0.04);
        }
    }

    // 20 ms moving-average smoothing on gain envelope to prevent clicks
    let half = FRAME_LEN / 2;
    let mut ducked = Vec::with_capacity(h140.len());
    let mut prefix = Vec::with_capacity(raw_gain.len() + 1);
    prefix.push(0.0f32);
    let mut acc = 0.0f32;
    for &g in &raw_gain {
        acc += g;
        prefix.push(acc);
    }
    let len = raw_gain.len();
    for i in 0..len {
        let lo = i.saturating_sub(half);
        let hi = (i + half).min(len);
        let g = (prefix[hi] - prefix[lo]) / (hi - lo).max(1) as f32;
        ducked.push(h140[i] * g);
    }

    // Compute AGC level from unvoiced frames so residual voiced bursts never crush whisper gain
    let mut unv_rms: Vec<f32> = (0..num_frames)
        .filter(|&i| voics[i] < 0.55)
        .map(|i| slice_rms(&ducked[i * FRAME_LEN..(i + 1) * FRAME_LEN]))
        .collect();
    let active_rms = if unv_rms.len() >= 4 {
        unv_rms.sort_by(f32::total_cmp);
        let top = (unv_rms.len() / 4).clamp(1, 24);
        unv_rms[unv_rms.len() - top..].iter().sum::<f32>() / top as f32
    } else {
        let mut all_rms: Vec<f32> = (0..num_frames)
            .map(|i| slice_rms(&ducked[i * FRAME_LEN..(i + 1) * FRAME_LEN]))
            .collect();
        all_rms.sort_by(f32::total_cmp);
        let top = (all_rms.len() / 4).clamp(1, 24);
        all_rms[all_rms.len() - top..].iter().sum::<f32>() / top as f32
    };

    const TARGET_ACTIVE_RMS: f32 = 0.075;
    const MAX_GAIN: f32 = 28.0;
    const LIMIT_KNEE: f32 = 0.90;
    let gain = if active_rms > 1e-6 {
        (TARGET_ACTIVE_RMS / active_rms).clamp(1.0, MAX_GAIN)
    } else {
        1.0
    };
    ducked
        .iter()
        .map(|&s| {
            let boosted = s * gain;
            LIMIT_KNEE * (boosted / LIMIT_KNEE).tanh()
        })
        .collect()
}

pub const MAX_WHISPER_VOICING: f32 = 0.62;

pub fn prepare_whisper_profile(samples: &[f32]) -> Result<Vec<f32>, String> {
    let Some(prepared) = prepare_private_whisper_verify(samples) else {
        return Err("Whisper closer to the mic in a quieter room for six seconds.".into());
    };
    if prepared.unvoiced_fraction < 0.55 {
        return Err("Voiced speech detected. Whisper without using your voice.".into());
    }
    if prepared.unvoiced_snr_db < 6.0
        || !crate::speaker::usable_enrollment(&prepared.verify_samples)
    {
        return Err("Whisper closer to the mic in a quieter room for six seconds.".into());
    }
    Ok(prepared.verify_samples)
}

/// Quick acoustic check on raw 16 kHz samples without modifying audio.
pub fn analyze_audio(samples: &[f32]) -> WhisperAnalysis {
    if samples.is_empty() {
        return WhisperAnalysis::default();
    }
    let hpf = high_pass_biquad(samples, SAMPLE_RATE, 140.0, 0.7071);
    analyze_hpf_audio(&hpf)
}

fn analyze_hpf_audio(hpf: &[f32]) -> WhisperAnalysis {
    if hpf.is_empty() {
        return WhisperAnalysis::default();
    }

    let overall_rms = slice_rms(hpf);

    // Frame-level energy stats (20 ms frames)
    let mut frame_rms: Vec<(usize, f32)> = hpf
        .chunks(FRAME_LEN)
        .enumerate()
        .filter(|(_, ch)| ch.len() >= FRAME_LEN / 2)
        .map(|(idx, ch)| (idx, slice_rms(ch)))
        .collect();

    if frame_rms.is_empty() {
        return WhisperAnalysis {
            overall_rms,
            active_rms: overall_rms,
            noise_floor_rms: overall_rms,
            snr_db: 0.0,
            high_low_ratio: 0.0,
            voicing_ratio: 0.0,
            active_voicing: 0.0,
            has_speech: overall_rms >= 0.0012,
            is_whisper: false,
        };
    }

    frame_rms.sort_by(|a, b| a.1.total_cmp(&b.1));
    let n = frame_rms.len();
    let noise_idx = ((n as f32) * 0.20).floor() as usize;
    let noise_floor_rms = frame_rms[noise_idx.min(n - 1)].1;

    let top_count = (n / 4).clamp(1, 24);
    let top_slice = &frame_rms[n - top_count..];
    let active_rms = top_slice.iter().map(|(_, r)| *r).sum::<f32>() / top_slice.len() as f32;

    let snr_db = 20.0 * ((active_rms + 1e-7) / (noise_floor_rms + 1e-7)).log10();

    // Compute voicing ratio (pitch autocorrelation) & spectral tilt (high vs low band energy)
    // on the loudest active frames.
    let mut voicing_sum = 0.0f32;
    let mut voicing_cnt = 0usize;
    let mut low_energy = 0.0f64;
    let mut high_energy = 0.0f64;

    let hann = hann_window(FFT_SIZE);
    let bin_hz = SAMPLE_RATE / FFT_SIZE as f32;
    let low_start = (150.0 / bin_hz).ceil() as usize;
    let low_end = (650.0 / bin_hz).floor() as usize;
    let high_start = (1400.0 / bin_hz).ceil() as usize;
    let high_end = (6000.0 / bin_hz).floor() as usize;

    for &(frame_idx, _) in top_slice.iter().rev().take(12) {
        let start = frame_idx * FRAME_LEN;
        let end = (start + FRAME_LEN).min(hpf.len());
        let frame = &hpf[start..end];
        if frame.len() >= 256 {
            voicing_sum += autocorrelation_voicing(frame);
            voicing_cnt += 1;
        }

        // 512-point FFT centered near frame start for spectral tilt
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let copy_len = (hpf.len() - start).min(FFT_SIZE);
        for i in 0..copy_len {
            re[i] = hpf[start + i] * hann[i];
        }
        fft_in_place(&mut re, &mut im, false);
        for k in low_start..=low_end.min(FFT_SIZE / 2) {
            low_energy += (re[k] as f64) * (re[k] as f64) + (im[k] as f64) * (im[k] as f64);
        }
        for k in high_start..=high_end.min(FFT_SIZE / 2) {
            high_energy += (re[k] as f64) * (re[k] as f64) + (im[k] as f64) * (im[k] as f64);
        }
    }

    let voicing_ratio = if voicing_cnt > 0 {
        voicing_sum / voicing_cnt as f32
    } else {
        0.0
    };
    // Twelve peak frames cover only 240 ms and may all belong to one vowel.
    // Recheck borderline clips over up to a second of active speech. Avoid
    // counting gaps, room tone or padding as evidence for a whisper.
    let mut active_voicing = voicing_ratio;
    if voicing_ratio > MAX_WHISPER_VOICING && voicing_ratio <= 0.75 {
        let min_level = (noise_floor_rms * 2.0).max(active_rms * 0.15);
        for &(index, level) in frame_rms.iter().rev().take((n / 4).min(50)).skip(12) {
            if level < min_level { break; }
            let start = index * FRAME_LEN;
            let frame = &hpf[start..(start + FRAME_LEN).min(hpf.len())];
            if frame.len() >= 256 {
                voicing_sum += autocorrelation_voicing(frame);
                voicing_cnt += 1;
            }
        }
        if voicing_cnt >= 20 {
            active_voicing = voicing_sum / voicing_cnt as f32;
        }
    }
    let high_low_ratio = ((high_energy + 1e-12) / (low_energy + 1e-12)) as f32;

    // SNR-aware speech gate: accepts faint whispers down to active_rms = 0.00022 if clearly above noise floor,
    // or stronger steady signals (active_rms >= 0.0025 even in constant background noise).
    let has_speech = (active_rms >= 0.00022 && snr_db >= 4.0) || active_rms >= 0.0025;

    // Alexa-inspired acoustic whisper classifier:
    // - Very quiet speech (active_rms < 0.0055): nearly always a whisper or ultra-soft speech needing gain+denoise
    // - Soft unvoiced speech (active_rms < 0.032): low pitch periodicity + elevated high-frequency energy
    let is_whisper = has_speech
        && active_rms < 0.045
        && (active_rms < 0.0055
            || (active_rms < 0.032 && voicing_ratio < 0.46 && high_low_ratio > 0.55)
            || (active_rms < 0.020 && voicing_ratio < 0.36));

    WhisperAnalysis {
        overall_rms,
        active_rms,
        noise_floor_rms,
        snr_db,
        high_low_ratio,
        voicing_ratio,
        active_voicing,
        has_speech,
        is_whisper,
    }
}

/// Core whisper-safe enhancement chain operating on 140 Hz high-passed 16 kHz mono audio:
/// 1. Stationary-only STFT Wiener noise subtraction (no F0/pitch gate!)
/// 2. Whisper formant presence EQ (+3.5 dB peaking shelf at 2.6 kHz, Q=0.75)
/// 3. Gentle 6.8 kHz high-shelf tame (-2.5 dB) to prevent harsh sibilant static
/// 4. Active-RMS guided AGC (target active RMS 0.075, capped at +29 dB) + soft-knee tanh limiter
fn enhance_whisper_hpf(hpf: &[f32]) -> Vec<f32> {
    let denoised = stationary_wiener_denoise(hpf);
    let shaped = peaking_eq_biquad(&denoised, SAMPLE_RATE, 2600.0, 0.75, 3.5);
    let tamed = high_shelf_biquad(&shaped, SAMPLE_RATE, 6600.0, -2.5);
    apply_agc_and_soft_limiter(&tamed)
}

/// Stationary-only STFT Wiener filter using the quietest 20% of frames to profile steady
/// laptop fan / AC noise. Never assumes vocal-fold periodicity, so unvoiced whispers survive intact.
fn stationary_wiener_denoise(input: &[f32]) -> Vec<f32> {
    if input.len() < FFT_SIZE {
        return input.to_vec();
    }

    let hann = hann_window(FFT_SIZE);
    let num_frames = (input.len() - FFT_SIZE) / FFT_HOP + 1;
    if num_frames < 4 {
        return input.to_vec();
    }

    let bins = FFT_SIZE / 2 + 1;
    let mut specs_re = Vec::with_capacity(num_frames);
    let mut specs_im = Vec::with_capacity(num_frames);
    let mut frame_energies = Vec::with_capacity(num_frames);

    for f in 0..num_frames {
        let start = f * FFT_HOP;
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let mut energy = 0.0f32;
        for i in 0..FFT_SIZE {
            let s = input[start + i];
            energy += s * s;
            re[i] = s * hann[i];
        }
        fft_in_place(&mut re, &mut im, false);
        specs_re.push(re);
        specs_im.push(im);
        frame_energies.push((f, energy));
    }

    // Estimate stationary noise power spectrum from the quietest 20% of non-zero frames
    // so leading hardware-mute zeros never collapse the noise profile.
    frame_energies.sort_by(|a, b| a.1.total_cmp(&b.1));
    let nonzero: Vec<(usize, f32)> = frame_energies
        .iter()
        .copied()
        .filter(|&(_, e)| e > 1e-10)
        .collect();
    let pool = if nonzero.len() >= 4 {
        &nonzero[..]
    } else {
        &frame_energies[..]
    };
    let noise_frame_count = (pool.len() / 5).clamp(2, 32).min(pool.len());
    let mut noise_psd = vec![0.0f32; bins];
    for &(f_idx, _) in &pool[..noise_frame_count] {
        let re = &specs_re[f_idx];
        let im = &specs_im[f_idx];
        for k in 0..bins {
            noise_psd[k] += re[k] * re[k] + im[k] * im[k];
        }
    }
    for v in &mut noise_psd {
        *v /= noise_frame_count as f32;
    }

    // Gentle Wiener subtraction (alpha=1.15, floor beta=0.18) + temporal gain smoothing
    const ALPHA: f32 = 1.15;
    const BETA: f32 = 0.18;
    let mut prev_gain = vec![1.0f32; bins];

    let mut out = vec![0.0f32; input.len()];
    let mut weight = vec![0.0f32; input.len()];

    for f in 0..num_frames {
        let mut re = specs_re[f];
        let mut im = specs_im[f];

        for k in 0..bins {
            let power = re[k] * re[k] + im[k] * im[k];
            let raw_gain = (1.0 - ALPHA * (noise_psd[k] / (power + 1e-10))).clamp(BETA, 1.0);
            let gain = 0.65 * raw_gain + 0.35 * prev_gain[k];
            prev_gain[k] = gain;

            re[k] *= gain;
            im[k] *= gain;
            if k > 0 && k < FFT_SIZE / 2 {
                re[FFT_SIZE - k] = re[k];
                im[FFT_SIZE - k] = -im[k];
            }
        }

        fft_in_place(&mut re, &mut im, true);
        let start = f * FFT_HOP;
        for i in 0..FFT_SIZE {
            // Synthesis Hann window makes COLA sum smooth across overlaps
            let w = hann[i];
            out[start + i] += re[i] * w;
            weight[start + i] += w * w;
        }
    }

    for i in 0..out.len() {
        if weight[i] > 1e-4 {
            out[i] /= weight[i];
        } else {
            out[i] = input[i];
        }
    }
    out
}

/// 1024-pt STFT harmonic-comb suppressor + gentle stationary Wiener filter for whisper verification.
/// Narrowband spectral peaks rising above a 15-bin local median are voiced harmonics from nearby
/// talkers; attenuating them preserves smooth broadband whispered formants while stripping
/// competing speech before speaker verification.
fn suppress_harmonics_and_wiener_1024(input: &[f32]) -> Vec<f32> {
    if input.len() < WHISPER_FFT_SIZE {
        return input.to_vec();
    }
    let hann = hann_window(WHISPER_FFT_SIZE);
    let num_frames = (input.len() - WHISPER_FFT_SIZE) / WHISPER_FFT_HOP + 1;
    if num_frames < 4 {
        return input.to_vec();
    }

    let bins = WHISPER_FFT_SIZE / 2 + 1;
    let mut specs_re = Vec::with_capacity(num_frames);
    let mut specs_im = Vec::with_capacity(num_frames);
    let mut frame_energies = Vec::with_capacity(num_frames);

    for f in 0..num_frames {
        let start = f * WHISPER_FFT_HOP;
        let mut re = [0.0f32; WHISPER_FFT_SIZE];
        let mut im = [0.0f32; WHISPER_FFT_SIZE];
        let mut energy = 0.0f32;
        for i in 0..WHISPER_FFT_SIZE {
            let s = input[start + i];
            energy += s * s;
            re[i] = s * hann[i];
        }
        fft_in_place(&mut re, &mut im, false);
        specs_re.push(re);
        specs_im.push(im);
        frame_energies.push((f, energy));
    }

    frame_energies.sort_by(|a, b| a.1.total_cmp(&b.1));
    let nonzero: Vec<(usize, f32)> = frame_energies
        .iter()
        .copied()
        .filter(|&(_, e)| e > 1e-10)
        .collect();
    let pool = if nonzero.len() >= 4 {
        &nonzero[..]
    } else {
        &frame_energies[..]
    };
    let noise_frame_count = (pool.len() / 5).clamp(2, 32).min(pool.len());
    let mut noise_psd = vec![0.0f32; bins];
    for &(f_idx, _) in &pool[..noise_frame_count] {
        let re = &specs_re[f_idx];
        let im = &specs_im[f_idx];
        for k in 0..bins {
            noise_psd[k] += re[k] * re[k] + im[k] * im[k];
        }
    }
    for v in &mut noise_psd {
        *v /= noise_frame_count as f32;
    }

    const MED_HALF: usize = 7; // 15-bin local spectral median (~234 Hz span at 15.6 Hz/bin)
    const HARM_THRESH: f32 = 1.6;
    const HARM_FLOOR: f32 = 0.08;
    const WIENER_ALPHA: f32 = 0.90;
    const WIENER_BETA: f32 = 0.22;

    let mut mags = vec![0.0f32; bins];
    let mut prev_wg = vec![1.0f32; bins];
    let mut out = vec![0.0f32; input.len()];
    let mut weight = vec![0.0f32; input.len()];

    for f in 0..num_frames {
        let mut re = specs_re[f];
        let mut im = specs_im[f];
        for k in 0..bins {
            mags[k] = (re[k] * re[k] + im[k] * im[k]).sqrt();
        }
        for k in 0..bins {
            let mut win = [0.0f32; 15];
            let mut cnt = 0usize;
            let lo = k.saturating_sub(MED_HALF);
            let hi = (k + MED_HALF).min(bins - 1);
            for j in lo..=hi {
                win[cnt] = mags[j];
                cnt += 1;
            }
            let slice = &mut win[..cnt];
            slice.sort_by(f32::total_cmp);
            let med = slice[cnt / 2];
            let ratio = mags[k] / (med + 1e-9);
            let hg = if ratio > HARM_THRESH {
                (HARM_THRESH / ratio).powf(1.5).clamp(HARM_FLOOR, 1.0)
            } else {
                1.0
            };
            let mag_h = mags[k] * hg;
            let pwr = mag_h * mag_h;
            let raw_wg = (1.0 - WIENER_ALPHA * (noise_psd[k] / (pwr + 1e-10))).clamp(WIENER_BETA, 1.0);
            let wg = 0.65 * raw_wg + 0.35 * prev_wg[k];
            prev_wg[k] = wg;
            let gain = hg * wg;

            re[k] *= gain;
            im[k] *= gain;
            if k > 0 && k < WHISPER_FFT_SIZE / 2 {
                re[WHISPER_FFT_SIZE - k] = re[k];
                im[WHISPER_FFT_SIZE - k] = -im[k];
            }
        }

        fft_in_place(&mut re, &mut im, true);
        let start = f * WHISPER_FFT_HOP;
        for i in 0..WHISPER_FFT_SIZE {
            let w = hann[i];
            out[start + i] += re[i] * w;
            weight[start + i] += w * w;
        }
    }

    for i in 0..out.len() {
        if weight[i] > 1e-4 {
            out[i] /= weight[i];
        } else {
            out[i] = input[i];
        }
    }
    out
}

/// Normalize active speech RMS to ~0.075 (capped at 28x = +29 dB) and apply soft-knee tanh limiting.
fn apply_agc_and_soft_limiter(input: &[f32]) -> Vec<f32> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut frame_rms: Vec<f32> = input
        .chunks(FRAME_LEN)
        .filter(|c| c.len() >= FRAME_LEN / 2)
        .map(slice_rms)
        .collect();
    let active_rms = if frame_rms.is_empty() {
        slice_rms(input)
    } else {
        frame_rms.sort_by(|a, b| a.total_cmp(b));
        let top = (frame_rms.len() / 4).clamp(1, 24);
        frame_rms[frame_rms.len() - top..].iter().sum::<f32>() / top as f32
    };

    const TARGET_ACTIVE_RMS: f32 = 0.075;
    const MAX_GAIN: f32 = 28.0; // +28.9 dB cap
    let gain = if active_rms > 1e-6 {
        (TARGET_ACTIVE_RMS / active_rms).clamp(1.0, MAX_GAIN)
    } else {
        1.0
    };

    const LIMIT_KNEE: f32 = 0.90;
    input
        .iter()
        .map(|&s| {
            let boosted = s * gain;
            LIMIT_KNEE * (boosted / LIMIT_KNEE).tanh()
        })
        .collect()
}

/// Biased autocorrelation peak across human pitch lags (70–355 Hz at 16 kHz).
/// Dividing by total frame energy avoids false high peaks on short overlap tails of unvoiced whispers.
fn biased_autocorrelation_voicing(frame: &[f32]) -> f32 {
    let n = frame.len();
    let energy: f32 = frame.iter().map(|&x| x * x).sum();
    if energy <= 1e-10 {
        return 0.0;
    }
    let min_lag = 45usize; // ~355 Hz
    let max_lag = 228usize.min(n.saturating_sub(16)); // ~70 Hz
    if max_lag <= min_lag {
        return 0.0;
    }
    let mut best = 0.0f32;
    for lag in min_lag..=max_lag {
        let len = n - lag;
        let mut dot = 0.0f32;
        for i in 0..len {
            dot += frame[i] * frame[i + lag];
        }
        let r = dot / energy;
        if r > best {
            best = r;
        }
    }
    best.clamp(0.0, 1.0)
}

/// Normalized autocorrelation peak across human fundamental pitch lags (70–355 Hz at 16 kHz).
fn autocorrelation_voicing(frame: &[f32]) -> f32 {
    let n = frame.len();
    let energy: f32 = frame.iter().map(|&x| x * x).sum();
    if energy <= 1e-10 {
        return 0.0;
    }
    let min_lag = 45usize; // ~355 Hz
    let max_lag = 228usize.min(n.saturating_sub(16)); // ~70 Hz
    if max_lag <= min_lag {
        return 0.0;
    }

    let mut best = 0.0f32;
    for lag in min_lag..=max_lag {
        let len = n - lag;
        let mut dot = 0.0f32;
        let mut e0 = 0.0f32;
        let mut e1 = 0.0f32;
        for i in 0..len {
            let a = frame[i];
            let b = frame[i + lag];
            dot += a * b;
            e0 += a * a;
            e1 += b * b;
        }
        let denom = (e0 * e1).sqrt();
        if denom > 1e-9 {
            let r = dot / denom;
            if r > best {
                best = r;
            }
        }
    }
    best.clamp(0.0, 1.0)
}

fn slice_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

fn hann_window(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / n as f32).cos()))
        .collect()
}

/// Pure-Rust in-place radix-2 Cooley-Tukey FFT (`n` must be a power of 2).
fn fft_in_place(re: &mut [f32], im: &mut [f32], inverse: bool) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let sign = if inverse { 1.0f32 } else { -1.0f32 };
    let mut len = 2usize;
    while len <= n {
        let ang = sign * 2.0 * PI / len as f32;
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let half = len / 2;
        let mut i = 0;
        while i < n {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
            i += len;
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / n as f32;
        for i in 0..n {
            re[i] *= inv_n;
            im[i] *= inv_n;
        }
    }
}

/// Standard Audio EQ Cookbook 2nd-order Butterworth high-pass biquad.
fn high_pass_biquad(input: &[f32], sample_rate: f32, cutoff_hz: f32, q: f32) -> Vec<f32> {
    let w0 = 2.0 * PI * (cutoff_hz / sample_rate).clamp(0.001, 0.49);
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = ((1.0 + cos_w0) * 0.5) / a0;
    let b1 = -(1.0 + cos_w0) / a0;
    let b2 = ((1.0 + cos_w0) * 0.5) / a0;
    let a1 = (-2.0 * cos_w0) / a0;
    let a2 = (1.0 - alpha) / a0;
    run_biquad(input, b0, b1, b2, a1, a2)
}

/// Audio EQ Cookbook 2nd-order peaking EQ biquad.
fn peaking_eq_biquad(input: &[f32], sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) -> Vec<f32> {
    let a = 10.0f32.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * (freq_hz / sample_rate).clamp(0.001, 0.49);
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha / a;
    let b0 = (1.0 + alpha * a) / a0;
    let b1 = (-2.0 * cos_w0) / a0;
    let b2 = (1.0 - alpha * a) / a0;
    let a1 = (-2.0 * cos_w0) / a0;
    let a2 = (1.0 - alpha / a) / a0;
    run_biquad(input, b0, b1, b2, a1, a2)
}

/// Audio EQ Cookbook 2nd-order high-shelf biquad.
fn high_shelf_biquad(input: &[f32], sample_rate: f32, freq_hz: f32, gain_db: f32) -> Vec<f32> {
    let a = 10.0f32.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * (freq_hz / sample_rate).clamp(0.001, 0.49);
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let sqrt_a = a.sqrt();
    let alpha = sin_w0 * 0.5 * 2.0f32.sqrt();
    let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + 2.0 * sqrt_a * alpha;
    let b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + 2.0 * sqrt_a * alpha)) / a0;
    let b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
    let b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - 2.0 * sqrt_a * alpha)) / a0;
    let a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
    let a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - 2.0 * sqrt_a * alpha) / a0;
    run_biquad(input, b0, b1, b2, a1, a2)
}

fn run_biquad(input: &[f32], b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(input.len());
    let mut x1 = 0.0f32;
    let mut x2 = 0.0f32;
    let mut y1 = 0.0f32;
    let mut y2 = 0.0f32;
    for &x0 in input {
        let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
        out.push(y0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg_noise(len: usize, amp: f32, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let v = ((s >> 33) as f32 / (u32::MAX as f32 / 2.0)) - 1.0;
                v * amp
            })
            .collect()
    }

    #[test]
    fn fft_roundtrip_is_exact() {
        let mut re = [0.0f32; 64];
        let mut im = [0.0f32; 64];
        for (i, v) in re.iter_mut().enumerate() {
            *v = (i as f32 * 0.23).sin() + 0.5 * (i as f32 * 0.71).cos();
        }
        let orig = re;
        fft_in_place(&mut re, &mut im, false);
        fft_in_place(&mut re, &mut im, true);
        for i in 0..64 {
            assert!((re[i] - orig[i]).abs() < 1e-4);
            assert!(im[i].abs() < 1e-4);
        }
    }

    #[test]
    fn detects_unvoiced_quiet_whisper_and_rejects_modal_voice() {
        let sr = 16_000usize;
        // 1) Synthetic modal voice (160 Hz fundamental + harmonics at normal RMS ~0.12)
        let modal: Vec<f32> = (0..sr)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.10 * (2.0 * PI * 160.0 * t).sin()
                    + 0.06 * (2.0 * PI * 320.0 * t).sin()
                    + 0.03 * (2.0 * PI * 480.0 * t).sin()
            })
            .collect();
        let m_an = analyze_audio(&modal);
        assert!(m_an.has_speech);
        assert!(m_an.voicing_ratio > 0.75, "voicing={}", m_an.voicing_ratio);
        assert!(!m_an.is_whisper);

        // 2) Synthetic whisper: quiet unvoiced burst (0.3s noise floor + 0.7s broadband high-freq burst)
        let mut whisper = lcg_noise(sr, 0.00015, 42);
        let burst = lcg_noise(sr * 6 / 10, 0.004, 99);
        let burst_hp = high_pass_biquad(&burst, 16_000.0, 1200.0, 0.7071);
        for (i, &b) in burst_hp.iter().enumerate() {
            whisper[sr * 3 / 10 + i] += b;
        }
        let w_an = analyze_audio(&whisper);
        assert!(w_an.has_speech, "snr={} active={}", w_an.snr_db, w_an.active_rms);
        assert!(w_an.is_whisper, "analysis={w_an:?}");
        assert!(w_an.voicing_ratio < 0.45);
        assert!(w_an.high_low_ratio > 0.55);

        // Enhance it and verify active energy rises cleanly into ASR sweet spot without clipping
        let res = process_for_asr(&whisper, WhisperMode::Auto);
        assert!(res.applied_whisper_dsp);
        let peak = res.samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.04 && peak <= 0.95, "peak={peak}");
    }

    #[test]
    fn stationary_room_hum_is_not_classified_as_speech() {
        let hum = lcg_noise(16_000, 0.0003, 7);
        let an = analyze_audio(&hum);
        assert!(!an.has_speech, "analysis={an:?}");
        let res = process_for_asr(&hum, WhisperMode::On);
        assert!(!res.applied_whisper_dsp);
    }

    #[test]
    fn hpf_strips_low_frequency_rumble() {
        let rumble: Vec<f32> = (0..8000)
            .map(|i| 0.3 * (2.0 * PI * 50.0 * i as f32 / 16_000.0).sin())
            .collect();
        let filtered = high_pass_biquad(&rumble, 16_000.0, 140.0, 0.7071);
        assert!(slice_rms(&filtered[1000..]) < slice_rms(&rumble[1000..]) * 0.2);
    }

    #[test]
    fn private_enrollment_rejects_silence_and_periodic_voice() {
        assert!(prepare_whisper_profile(&vec![0.0; 96000]).is_err());
        let speech: Vec<_> = (0..96000).map(|i| {
            let scale = if i % 16000 < 11000 { 0.02 } else { 0.0001 };
            scale * (2.0 * PI * 900.0 * i as f32 / 16000.0).sin()
        }).collect();
        assert!(prepare_whisper_profile(&speech).is_err());
    }

    #[test]
    fn very_soft_speech_needs_sustained_activity_above_the_floor() {
        let mut clip = vec![0.0; 32000];
        for (i, sample) in clip[8000..16000].iter_mut().enumerate() {
            *sample = 0.0005 * (2.0 * PI * 240.0 * i as f32 / 16000.0).sin();
        }
        assert!(post_isolation_normalize(&clip, true).1);
        assert!(!post_isolation_normalize(&clip, false).1);
        assert!(!post_isolation_normalize(&clip[8000..16000], true).1);
        clip.fill(0.0);
        clip[900] = 0.004;
        assert!(!post_isolation_normalize(&clip, true).1);
    }

    #[test]
    fn post_isolation_lifts_soft_voice_and_rejects_near_silence() {
        let silence = vec![0.0001f32; 8000];
        let (out_s, has_s, _) = post_isolation_normalize(&silence, true);
        assert!(!has_s && out_s.is_empty());

        let soft_voice: Vec<f32> = (0..8000)
            .map(|i| 0.006 * (2.0 * PI * 220.0 * i as f32 / 16_000.0).sin())
            .collect();
        let (out_v, has_v, rms_v) = post_isolation_normalize(&soft_voice, true);
        assert!(has_v && rms_v > 0.003);
        let out_rms = slice_rms(&out_v);
        assert!(out_rms > 0.05 && out_rms < 0.25, "out_rms={out_rms}");
    }

    #[test]
    fn trim_leading_mute_strips_cold_start_zeros_and_keeps_speech() {
        let mut clip = vec![0.0f32; 2560]; // 160 ms (8 x 20 ms frames) of hardware mute
        clip.extend(lcg_noise(4800, 0.004, 17));
        let trimmed = trim_leading_mute(&clip);
        assert_eq!(trimmed.len(), 4800);

        let all_zero = vec![0.0f32; 8000];
        let z_trimmed = trim_leading_mute(&all_zero);
        assert!(!z_trimmed.is_empty());

        let unvoiced = high_pass_biquad(&lcg_noise(8000, 0.008, 31), 16_000.0, 350.0, 0.7071);
        let asr_ready = private_whisper_for_asr(&unvoiced);
        assert!(slice_rms(&asr_ready) > 0.05);

        // Unvoiced whisper followed by a loud 180 Hz modal voiced burst: voiced burst is ducked
        let mut mixed = unvoiced.clone();
        for i in 0..8000 {
            mixed.push(0.04 * (2.0 * PI * 180.0 * i as f32 / 16_000.0).sin());
        }
        let ducked = private_whisper_for_asr(&mixed);
        assert!(
            slice_rms(&ducked[1000..7000]) > slice_rms(&ducked[9500..15000]),
            "whisper should stay louder than ducked voiced burst"
        );
    }
}

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::f32::consts::PI;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMOPTIONS_RAW,
    AudioCategory_Speech, AudioClientProperties, DEVICE_STATE_ACTIVE, IAudioCaptureClient,
    IAudioClient2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eCapture,
    eConsole,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::core::GUID;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

// PKEY_Device_FriendlyName {a45c254e-df1c-4efd-8020-67d146a850e0}, pid 14
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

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

enum CaptureBackend {
    Cpal(#[allow(dead_code)] Stream),
    WasapiRaw {
        stop_flag: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    },
}

pub struct AudioRecorder {
    backend: CaptureBackend,
    samples: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    peak_rms: Arc<AtomicU32>,
    clip_frames: Arc<AtomicU32>,
    live_samples: Arc<AtomicU32>,
    source_rate: u32,
    using_raw_mic: bool,
}

impl AudioRecorder {
    pub fn start_with_options(
        preferred_device: Option<&str>,
        prefer_raw: bool,
        boost_meter: bool,
    ) -> Result<Self, String> {
        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(48_000 * 15)));
        let level = Arc::new(AtomicU32::new(0));
        let peak_rms = Arc::new(AtomicU32::new(0));
        let clip_frames = Arc::new(AtomicU32::new(0));
        let live_samples = Arc::new(AtomicU32::new(0));

        if prefer_raw
            && let Ok((stop_flag, join, source_rate)) = start_wasapi_raw_capture(
                preferred_device,
                boost_meter,
                Arc::clone(&samples),
                Arc::clone(&level),
                Arc::clone(&peak_rms),
                Arc::clone(&clip_frames),
                Arc::clone(&live_samples),
            )
        {
            return Ok(Self {
                backend: CaptureBackend::WasapiRaw {
                    stop_flag,
                    join: Some(join),
                },
                samples,
                level,
                peak_rms,
                clip_frames,
                live_samples,
                source_rate,
                using_raw_mic: true,
            });
        }

        // Standard CPAL fallback (also used when prefer_raw is false or OEM driver rejects RAW)
        let host = cpal::default_host();
        let device = if let Some(wanted) = preferred_device {
            host.input_devices().map_err(|e| e.to_string())?
                .find(|d| d.name().ok().as_deref() == Some(wanted))
                .ok_or("Pinned mic unavailable. Check Microphone settings.")?
        } else {
            host.default_input_device().ok_or("No microphone input device found")?
        };

        let supported = device
            .default_input_config()
            .map_err(|e| format!("Failed to query microphone format: {e}"))?;
        let source_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let err_fn = |err| {
            let _ = err;
        };

        let samples_cb = Arc::clone(&samples);
        let level_cb = Arc::clone(&level);
        let peak_cb = Arc::clone(&peak_rms);
        let clip_cb = Arc::clone(&clip_frames);
        let live_cb = Arc::clone(&live_samples);

        let stream = match sample_format {
            SampleFormat::F32 => device
                .build_input_stream(
                    &config,
                    move |data: &[f32], _| {
                        push_interleaved_f32(
                            data,
                            channels,
                            boost_meter,
                            &samples_cb,
                            &level_cb,
                            &peak_cb,
                            &clip_cb,
                            &live_cb,
                        )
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
                        push_mono(&mono, boost_meter, &samples_cb, &level_cb, &peak_cb, &clip_cb, &live_cb);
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
                        push_mono(&mono, boost_meter, &samples_cb, &level_cb, &peak_cb, &clip_cb, &live_cb);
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
            backend: CaptureBackend::Cpal(stream),
            samples,
            level,
            peak_rms,
            clip_frames,
            live_samples,
            source_rate,
            using_raw_mic: false,
        })
    }

    /// True once the microphone has moved past initial digital-zero mute and ~240 ms gain ramp.
    pub fn is_warm(&self) -> bool {
        let needed = (self.source_rate.max(1) as u64 * 240 / 1000) as u32;
        self.live_samples.load(Ordering::Relaxed) >= needed
    }

    /// True if Windows WASAPI `AUDCLNT_STREAMOPTIONS_RAW` bypassed OS noise suppression.
    pub fn using_raw_mic(&self) -> bool {
        self.using_raw_mic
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

    /// Native capture sample rate before resampling to 16 kHz.
    pub fn source_rate(&self) -> u32 {
        self.source_rate
    }

    /// Drain newly captured raw mono samples since `*cursor`, advancing `*cursor`.
    /// Used to feed real-time streaming neural voice isolation while the user speaks.
    pub fn drain_new_raw(&self, cursor: &mut usize) -> Vec<f32> {
        let Ok(guard) = self.samples.lock() else {
            return Vec::new();
        };
        if *cursor >= guard.len() {
            return Vec::new();
        }
        let chunk = guard[*cursor..].to_vec();
        *cursor = guard.len();
        chunk
    }

    /// Stop capture and return only the remaining raw tail samples after `cursor`,
    /// along with the source sample rate and total recording duration in ms.
    pub fn stop_streaming(mut self, cursor: usize) -> (Vec<f32>, u32, u64) {
        match &mut self.backend {
            CaptureBackend::Cpal(_) => {}
            CaptureBackend::WasapiRaw { stop_flag, join } => {
                stop_flag.store(true, Ordering::Release);
                if let Some(handle) = join.take() {
                    let _ = handle.join();
                }
            }
        }
        drop(self.backend);
        let raw = self
            .samples
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        let total_ms = (raw.len() as u64 * 1000) / self.source_rate.max(1) as u64;
        let tail = if cursor < raw.len() {
            raw[cursor..].to_vec()
        } else {
            Vec::new()
        };
        (tail, self.source_rate, total_ms)
    }

    /// Stop capture and return anti-aliased 16 kHz mono f32 samples plus audio duration in ms.
    pub fn stop(mut self) -> (Vec<f32>, u64) {
        match &mut self.backend {
            CaptureBackend::Cpal(_) => {}
            CaptureBackend::WasapiRaw { stop_flag, join } => {
                stop_flag.store(true, Ordering::Release);
                if let Some(handle) = join.take() {
                    let _ = handle.join();
                }
            }
        }
        drop(self.backend);
        let raw = self
            .samples
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();
        let resampled = resample_anti_aliased(&raw, self.source_rate, TARGET_SAMPLE_RATE);
        let duration_ms = (resampled.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64;
        (resampled, duration_ms)
    }
}

#[derive(Clone, Copy, Debug)]
enum RawSampleEncoding {
    F32,
    I16,
    I32,
}

#[allow(clippy::too_many_arguments)]
fn start_wasapi_raw_capture(
    preferred_device: Option<&str>,
    boost_meter: bool,
    samples: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    peak_rms: Arc<AtomicU32>,
    clip_frames: Arc<AtomicU32>,
    live_samples: Arc<AtomicU32>,
) -> Result<(Arc<AtomicBool>, JoinHandle<()>, u32), String> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);
    let wanted = preferred_device.map(str::to_string);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

    let join = thread::Builder::new()
        .name("flowlocal-wasapi-raw".into())
        .spawn(move || unsafe {
            let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let res = run_wasapi_raw_loop(
                wanted.as_deref(),
                boost_meter,
                &stop_bg,
                &samples,
                &level,
                &peak_rms,
                &clip_frames,
                &live_samples,
                ready_tx,
            );
            let _ = res;
            if com_ok {
                CoUninitialize();
            }
        })
        .map_err(|e| format!("Failed to spawn WASAPI RAW capture thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_millis(800)) {
        Ok(Ok(rate)) => Ok((stop_flag, join, rate)),
        Ok(Err(err)) => {
            stop_flag.store(true, Ordering::Release);
            let _ = join.join();
            Err(err)
        }
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            Err("WASAPI RAW init timed out".into())
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_wasapi_raw_loop(
    wanted_device: Option<&str>,
    boost_meter: bool,
    stop_flag: &AtomicBool,
    samples: &Arc<Mutex<Vec<f32>>>,
    level: &Arc<AtomicU32>,
    peak_rms: &Arc<AtomicU32>,
    clip_frames: &Arc<AtomicU32>,
    live_samples: &Arc<AtomicU32>,
    ready_tx: mpsc::SyncSender<Result<u32, String>>,
) -> Result<(), String> {
    let init_result: Result<(IAudioClient2, IAudioCaptureClient, u32, usize, RawSampleEncoding), String> =
        (|| unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("IMMDeviceEnumerator failed: {e}"))?;

            let device = find_wasapi_capture_device(&enumerator, wanted_device)?;
            let client: IAudioClient2 = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient2 failed: {e}"))?;

            let props = AudioClientProperties {
                cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                bIsOffload: false.into(),
                eCategory: AudioCategory_Speech,
                Options: AUDCLNT_STREAMOPTIONS_RAW,
            };
            client
                .SetClientProperties(&props)
                .map_err(|e| format!("SetClientProperties(RAW) rejected: {e}"))?;

            let mix_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat failed: {e}"))?;
            let parsed = parse_waveformat(mix_ptr);
            let init_res = match parsed {
                Ok((rate, ch, enc)) => {
                    // 100 ms shared buffer in 100-ns units
                    let hr = client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        0,
                        1_000_000,
                        0,
                        mix_ptr,
                        None,
                    );
                    CoTaskMemFree(Some(mix_ptr as *const _));
                    hr.map_err(|e| format!("IAudioClient2::Initialize(RAW) failed: {e}"))?;
                    let capture: IAudioCaptureClient = client
                        .GetService()
                        .map_err(|e| format!("GetService(IAudioCaptureClient) failed: {e}"))?;
                    client
                        .Start()
                        .map_err(|e| format!("IAudioClient2::Start failed: {e}"))?;
                    Ok((client, capture, rate, ch, enc))
                }
                Err(err) => {
                    CoTaskMemFree(Some(mix_ptr as *const _));
                    Err(err)
                }
            };
            init_res
        })();

    let (client, capture, _sample_rate, channels, encoding) = match init_result {
        Ok(tuple) => {
            let _ = ready_tx.send(Ok(tuple.2));
            tuple
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err.clone()));
            return Err(err);
        }
    };

    let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
    while !stop_flag.load(Ordering::Acquire) {
        let mut drained_any = false;
        loop {
            let packet_frames = unsafe { capture.GetNextPacketSize() }.unwrap_or(0);
            if packet_frames == 0 {
                break;
            }
            drained_any = true;
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut flags: u32 = 0;
            if unsafe {
                capture.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            }
            .is_err()
            {
                break;
            }
            let frames = num_frames as usize;
            mono_buf.clear();
            if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null() {
                mono_buf.resize(frames, 0.0);
            } else {
                unsafe {
                    decode_wasapi_frames(data_ptr, frames, channels, encoding, &mut mono_buf);
                }
            }
            let _ = unsafe { capture.ReleaseBuffer(num_frames) };
            push_mono(
                &mono_buf,
                boost_meter,
                samples,
                level,
                peak_rms,
                clip_frames,
                live_samples,
            );
        }
        if !drained_any {
            thread::sleep(Duration::from_millis(8));
        }
    }

    let _ = unsafe { client.Stop() };
    Ok(())
}

unsafe fn find_wasapi_capture_device(
    enumerator: &IMMDeviceEnumerator,
    wanted_name: Option<&str>,
) -> Result<IMMDevice, String> {
    if let Some(wanted) = wanted_name
        && let Ok(collection) = unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
        && let Ok(count) = unsafe { collection.GetCount() }
    {
        for i in 0..count {
            if let Ok(dev) = unsafe { collection.Item(i) }
                && let Some(friendly) = unsafe { device_friendly_name(&dev) }
                && friendly.eq_ignore_ascii_case(wanted)
            {
                return Ok(dev);
            }
        }
    }
    if wanted_name.is_some() { return Err("Pinned mic unavailable".into()); }
    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
        .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))
}

unsafe fn device_friendly_name(dev: &IMMDevice) -> Option<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let prop = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }.ok()?;
    let pwstr = unsafe { PropVariantToStringAlloc(&prop) }.ok()?;
    let name = unsafe { pwstr.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    name
}

unsafe fn parse_waveformat(ptr: *const WAVEFORMATEX) -> Result<(u32, usize, RawSampleEncoding), String> {
    if ptr.is_null() {
        return Err("Null WAVEFORMATEX".into());
    }
    let wf = unsafe { &*ptr };
    let rate = wf.nSamplesPerSec;
    let channels = wf.nChannels.max(1) as usize;
    let bits = wf.wBitsPerSample;
    let tag = wf.wFormatTag;

    // IEEE float = 3, PCM = 1, EXTENSIBLE = 0xFFFE
    let enc = if tag == 3 && bits == 32 {
        RawSampleEncoding::F32
    } else if tag == 1 && bits == 16 {
        RawSampleEncoding::I16
    } else if tag == 1 && bits == 32 {
        RawSampleEncoding::I32
    } else if tag == 0xFFFE && wf.cbSize >= 22 {
        // WAVEFORMATEXTENSIBLE: SubFormat GUID starts at byte offset 24 (after 18-byte WAVEFORMATEX + 6 bytes)
        let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, 40) };
        let sub_data1 = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
        if sub_data1 == 3 && bits == 32 {
            RawSampleEncoding::F32
        } else if sub_data1 == 1 && bits == 16 {
            RawSampleEncoding::I16
        } else if sub_data1 == 1 && bits == 32 {
            RawSampleEncoding::I32
        } else {
            return Err(format!("Unsupported WASAPI extensible format sub={sub_data1}, bits={bits}"));
        }
    } else {
        return Err(format!("Unsupported WASAPI format tag={tag}, bits={bits}"));
    };

    Ok((rate, channels, enc))
}

unsafe fn decode_wasapi_frames(
    data_ptr: *const u8,
    frames: usize,
    channels: usize,
    encoding: RawSampleEncoding,
    out: &mut Vec<f32>,
) {
    let total_samples = frames * channels;
    let inv_ch = 1.0 / channels as f32;
    match encoding {
        RawSampleEncoding::F32 => {
            let slice = unsafe { std::slice::from_raw_parts(data_ptr as *const f32, total_samples) };
            for frame in slice.chunks_exact(channels) {
                let sum: f32 = frame.iter().copied().sum();
                out.push(sum * inv_ch);
            }
        }
        RawSampleEncoding::I16 => {
            let slice = unsafe { std::slice::from_raw_parts(data_ptr as *const i16, total_samples) };
            for frame in slice.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                out.push(sum * inv_ch);
            }
        }
        RawSampleEncoding::I32 => {
            let slice = unsafe { std::slice::from_raw_parts(data_ptr as *const i32, total_samples) };
            for frame in slice.chunks_exact(channels) {
                let sum: f32 = frame.iter().map(|&s| s as f32 / 2147483648.0).sum();
                out.push(sum * inv_ch);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_interleaved_f32(
    data: &[f32],
    channels: usize,
    boost_meter: bool,
    samples: &Arc<Mutex<Vec<f32>>>,
    level: &Arc<AtomicU32>,
    peak_rms: &Arc<AtomicU32>,
    clip_frames: &Arc<AtomicU32>,
    live_samples: &Arc<AtomicU32>,
) {
    if channels == 1 {
        push_mono(data, boost_meter, samples, level, peak_rms, clip_frames, live_samples);
        return;
    }
    let mono: Vec<f32> = data
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect();
    push_mono(&mono, boost_meter, samples, level, peak_rms, clip_frames, live_samples);
}

fn push_mono(
    mono: &[f32],
    boost_meter: bool,
    samples: &Arc<Mutex<Vec<f32>>>,
    level: &Arc<AtomicU32>,
    peak_rms: &Arc<AtomicU32>,
    clip_frames: &Arc<AtomicU32>,
    live_samples: &Arc<AtomicU32>,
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
    let prev_live = live_samples.load(Ordering::Relaxed);
    if prev_live > 0 || rms >= 0.00005 {
        live_samples.store(prev_live.saturating_add(mono.len() as u32), Ordering::Relaxed);
    }
    let meter = if boost_meter {
        // Log/dB-scaled meter for Whisper Mode (-64 dB .. -18 dB -> 0.0 .. 1.0)
        let db = 20.0 * (rms + 1e-6).log10();
        ((db + 64.0) / 46.0).clamp(0.0, 1.0)
    } else {
        // Smooth hybrid meter that responds gently to quiet whispers and cleanly to normal voice
        let linear = (rms * 7.5).clamp(0.0, 1.0);
        let soft = ((20.0 * (rms + 1e-6).log10() + 62.0) / 52.0).clamp(0.0, 0.55);
        linear.max(soft)
    };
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

/// Stateful 2nd-order low-pass biquad for click-free chunk-by-chunk anti-aliased resampling.
struct BiquadState {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadState {
    fn low_pass(sample_rate: f32, cutoff_hz: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (cutoff_hz / sample_rate).clamp(0.001, 0.49);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline]
    fn tick(&mut self, x0: f32) -> f32 {
        let y0 = self.b0 * x0 + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x0;
        self.y2 = self.y1;
        self.y1 = y0;
        y0
    }
}

/// Stateful anti-aliased streaming resampler (`source_rate` -> `TARGET_SAMPLE_RATE = 16 kHz`)
/// with continuous 4th-order Butterworth LPF and fractional phase across arbitrary chunk sizes.
pub struct StreamingResampler {
    from_rate: u32,
    to_rate: u32,
    stage1: Option<BiquadState>,
    stage2: Option<BiquadState>,
    ratio: f64,
    phase: f64,
    prev_sample: f32,
    has_prev: bool,
}

impl StreamingResampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let from_rate = from_rate.max(1);
        let to_rate = to_rate.max(1);
        let (stage1, stage2) = if from_rate > to_rate {
            let cutoff = (to_rate as f32 * 0.44).min(from_rate as f32 * 0.48);
            (
                Some(BiquadState::low_pass(from_rate as f32, cutoff, 0.5411961)),
                Some(BiquadState::low_pass(from_rate as f32, cutoff, 1.3065630)),
            )
        } else {
            (None, None)
        };
        Self {
            from_rate,
            to_rate,
            stage1,
            stage2,
            ratio: from_rate as f64 / to_rate as f64,
            phase: 0.0,
            prev_sample: 0.0,
            has_prev: false,
        }
    }

    pub fn from_rate(&self) -> u32 {
        self.from_rate
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.from_rate == self.to_rate {
            return input.to_vec();
        }

        // Apply continuous anti-aliasing low-pass filter
        let mut filtered = Vec::with_capacity(input.len() + 1);
        if self.has_prev {
            filtered.push(self.prev_sample);
        }
        for &s in input {
            let mut v = s;
            if let Some(s1) = self.stage1.as_mut() {
                v = s1.tick(v);
            }
            if let Some(s2) = self.stage2.as_mut() {
                v = s2.tick(v);
            }
            filtered.push(v);
        }
        let last_filtered = *filtered.last().unwrap();
        let avail = filtered.len() - 1;
        let mut out = Vec::with_capacity(((input.len() as f64) / self.ratio).ceil() as usize + 2);
        // `self.phase` is already relative to `filtered[0]` (`prev_sample` on subsequent chunks)
        let mut pos = self.phase;
        while pos < avail as f64 {
            let idx = pos.floor() as usize;
            let frac = (pos - idx as f64) as f32;
            let a = filtered[idx];
            let b = filtered[idx + 1];
            out.push(a + (b - a) * frac);
            pos += self.ratio;
        }
        self.phase = pos - (avail as f64);
        self.prev_sample = last_filtered;
        self.has_prev = true;
        out
    }
}

/// Anti-aliased resampler: applies a 4th-order Butterworth low-pass filter at 0.44 * to_rate
/// before interpolation when downsampling (e.g. 48 kHz -> 16 kHz) so high-frequency whisper
/// breath hiss (8–24 kHz) does not alias back into the 1–8 kHz speech formant band.
pub fn resample_anti_aliased(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return input.to_vec();
    }
    let filtered = if from_rate > to_rate {
        let cutoff = (to_rate as f32 * 0.44).min(from_rate as f32 * 0.48);
        // 4th-order Butterworth = two cascaded 2nd-order sections (Q = 0.5412, 1.3065)
        let stage1 = low_pass_biquad(input, from_rate as f32, cutoff, 0.5411961);
        low_pass_biquad(&stage1, from_rate as f32, cutoff, 1.3065630)
    } else {
        input.to_vec()
    };
    resample_linear(&filtered, from_rate, to_rate)
}

fn low_pass_biquad(input: &[f32], sample_rate: f32, cutoff_hz: f32, q: f32) -> Vec<f32> {
    let w0 = 2.0 * PI * (cutoff_hz / sample_rate).clamp(0.001, 0.49);
    let cos_w0 = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    let b0 = ((1.0 - cos_w0) * 0.5) / a0;
    let b1 = (1.0 - cos_w0) / a0;
    let b2 = ((1.0 - cos_w0) * 0.5) / a0;
    let a1 = (-2.0 * cos_w0) / a0;
    let a2 = (1.0 - alpha) / a0;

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

/// Write 16 kHz mono 16-bit PCM WAV for CLI recording & whisper benchmark calibration.
pub fn write_wav_mono_16k(path: &Path, samples: &[f32]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf.extend_from_slice(&clamped.to_le_bytes());
    }
    std::fs::write(path, buf).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

/// Read a 16-bit or 32-bit float PCM WAV file for CLI benchmarking.
pub fn read_wav_mono_16k(path: &Path) -> Result<Vec<f32>, String> {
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
    Ok(resample_anti_aliased(&mono, sample_rate, TARGET_SAMPLE_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_to_16k_without_dc_shift() {
        let input = vec![0.25f32; 48_000];
        let out = resample_anti_aliased(&input, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        // After filter settling (~20 samples), DC level matches 0.25
        assert!((out[1000] - 0.25).abs() < 1e-4);
    }

    #[test]
    fn anti_alias_attenuates_14khz_before_16k_downsample() {
        // 14 kHz tone at 48 kHz would alias to 2 kHz under naive linear resampling
        let tone: Vec<f32> = (0..4800)
            .map(|i| (2.0 * PI * 14_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let aliased = resample_linear(&tone, 48_000, 16_000);
        let clean = resample_anti_aliased(&tone, 48_000, 16_000);
        let rms_aliased: f32 = (aliased[200..].iter().map(|s| s * s).sum::<f32>() / (aliased.len() - 200) as f32).sqrt();
        let rms_clean: f32 = (clean[200..].iter().map(|s| s * s).sum::<f32>() / (clean.len() - 200) as f32).sqrt();
        assert!(rms_clean < rms_aliased * 0.12, "clean={rms_clean} aliased={rms_aliased}");
    }

    #[test]
    fn streaming_resampler_matches_batch_across_chunks() {
        let input: Vec<f32> = (0..4800)
            .map(|i| 0.4 * (2.0 * PI * 440.0 * i as f32 / 48_000.0).sin())
            .collect();
        let mut sr = StreamingResampler::new(48_000, 16_000);
        let mut streamed = Vec::new();
        for chunk in input.chunks(513) {
            streamed.extend_from_slice(&sr.process(chunk));
        }
        let batch = resample_anti_aliased(&input, 48_000, 16_000);
        assert!((streamed.len() as isize - batch.len() as isize).abs() <= 2);
        // Check mid-signal continuity matches closely
        let mut max_diff = 0.0f32;
        for i in 100..streamed.len().min(batch.len()) - 10 {
            max_diff = max_diff.max((streamed[i] - batch[i]).abs());
        }
        assert!(max_diff < 0.02, "max_diff={max_diff}");
    }
}

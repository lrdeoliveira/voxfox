//! Microphone capture, level metering, resampling to the recogniser's rate
//! and the short feedback tones.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Sample rate the speech recogniser expects.
pub const TARGET_RATE: u32 = 16_000;

pub struct Recorder {
    stream: Option<cpal::Stream>,
    buffer: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    rate: u32,
}

impl Recorder {
    pub fn new(level: Arc<AtomicU32>) -> Self {
        Self { stream: None, buffer: Arc::new(Mutex::new(Vec::new())), level, rate: TARGET_RATE }
    }

    pub fn input_device_names() -> Vec<String> {
        let host = cpal::default_host();
        let mut names = Vec::new();
        if let Ok(devices) = host.input_devices() {
            for d in devices {
                if let Ok(desc) = d.description() {
                    names.push(desc.name().to_string());
                }
            }
        }
        names
    }

    fn pick_device(preferred: &str) -> Option<cpal::Device> {
        let host = cpal::default_host();
        if !preferred.is_empty() {
            if let Ok(devices) = host.input_devices() {
                for d in devices {
                    if d.description().map(|x| x.name() == preferred).unwrap_or(false) {
                        return Some(d);
                    }
                }
            }
        }
        host.default_input_device()
    }

    /// Opens the microphone and starts collecting mono samples.
    pub fn start(&mut self, preferred_device: &str) -> Result<(), String> {
        self.stop_stream();
        let device = Self::pick_device(preferred_device).ok_or("Nenhum microfone encontrado")?;
        let config = device.default_input_config().map_err(|e| format!("Microfone indisponível: {e}"))?;
        let channels = config.channels().max(1) as usize;
        self.rate = config.sample_rate();
        self.buffer.lock().unwrap().clear();
        self.level.store(0f32.to_bits(), Ordering::Relaxed);

        let buffer = self.buffer.clone();
        let level = self.level.clone();
        let push = move |frame_sum: &mut dyn Iterator<Item = f32>| {
            let mut local: Vec<f32> = Vec::with_capacity(1024);
            let mut acc = 0.0f32;
            let mut n = 0usize;
            let mut energy = 0.0f32;
            for s in frame_sum {
                acc += s;
                n += 1;
                if n == channels {
                    let m = acc / channels as f32;
                    energy += m * m;
                    local.push(m);
                    acc = 0.0;
                    n = 0;
                }
            }
            if !local.is_empty() {
                let rms = (energy / local.len() as f32).sqrt();
                level.store(rms.to_bits(), Ordering::Relaxed);
                if let Ok(mut b) = buffer.lock() {
                    b.extend_from_slice(&local);
                }
            }
        };
        let err_fn = |e: cpal::Error| eprintln!("áudio: {e}");
        let format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_input_stream(
                stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| push(&mut data.iter().copied()),
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                stream_config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| push(&mut data.iter().map(|s| *s as f32 / 32768.0)),
                err_fn,
                None,
            ),
            cpal::SampleFormat::I32 => device.build_input_stream(
                stream_config,
                move |data: &[i32], _: &cpal::InputCallbackInfo| {
                    push(&mut data.iter().map(|s| *s as f32 / 2_147_483_648.0))
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                stream_config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    push(&mut data.iter().map(|s| (*s as f32 - 32768.0) / 32768.0))
                },
                err_fn,
                None,
            ),
            other => return Err(format!("Formato de áudio não suportado: {other}")),
        }
        .map_err(|e| format!("Não foi possível abrir o microfone: {e}"))?;
        stream.play().map_err(|e| format!("Não foi possível iniciar o microfone: {e}"))?;
        self.stream = Some(stream);
        Ok(())
    }

    fn stop_stream(&mut self) {
        self.stream = None;
        self.level.store(0f32.to_bits(), Ordering::Relaxed);
    }

    /// Stops and returns the recording as 16 kHz mono.
    pub fn stop(&mut self) -> Vec<f32> {
        self.stop_stream();
        let raw = std::mem::take(&mut *self.buffer.lock().unwrap());
        resample(&raw, self.rate, TARGET_RATE)
    }

    pub fn cancel(&mut self) {
        self.stop_stream();
        self.buffer.lock().unwrap().clear();
    }
}

/// Windowed-sinc resampler (good enough for speech, any ratio).
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let cutoff = if ratio > 1.0 { 1.0 / ratio } else { 1.0 };
    let half = 16i64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let center = i as f64 * ratio;
        let base = center.floor() as i64;
        let span = (half as f64 / cutoff).ceil() as i64;
        let mut acc = 0.0f64;
        let mut wsum = 0.0f64;
        for k in (base - span)..=(base + span) {
            if k < 0 || k as usize >= input.len() {
                continue;
            }
            let x = (k as f64 - center) * cutoff;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
            let wpos = x / half as f64;
            if wpos.abs() >= 1.0 {
                continue;
            }
            let window = 0.5 + 0.5 * (std::f64::consts::PI * wpos).cos();
            let w = sinc * window;
            acc += input[k as usize] as f64 * w;
            wsum += w;
        }
        out.push(if wsum.abs() > 1e-9 { (acc / wsum) as f32 } else { 0.0 });
    }
    out
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Reads a PCM WAV file (16-bit or float) as 16 kHz mono.
pub fn read_wav(path: &std::path::Path) -> Result<Vec<f32>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("arquivo WAV inválido".into());
    }
    let mut pos = 12;
    let (mut fmt, mut channels, mut rate, mut bits) = (1u16, 1u16, 16_000u32, 16u16);
    let mut samples: Vec<f32> = Vec::new();
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let body = &data[pos + 8..(pos + 8 + size).min(data.len())];
        if id == b"fmt " && body.len() >= 16 {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            channels = u16::from_le_bytes([body[2], body[3]]).max(1);
            rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" {
            let all: Vec<f32> = match (fmt, bits) {
                (1, 16) | (0xFFFE, 16) => body
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                    .collect(),
                (3, 32) | (0xFFFE, 32) => body
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
                _ => return Err(format!("formato WAV não suportado ({fmt}, {bits} bits)")),
            };
            samples = all
                .chunks(channels as usize)
                .map(|f| f.iter().sum::<f32>() / f.len() as f32)
                .collect();
        }
        pos += 8 + size + (size & 1);
    }
    Ok(resample(&samples, rate, TARGET_RATE))
}

/// One synthesized feedback tone: a list of (frequency Hz, duration ms) notes.
#[derive(Clone, Copy)]
pub enum Tone {
    Start,
    Stop,
    Lock,
    Paste,
    Error,
}

impl Tone {
    fn notes(self) -> &'static [(f32, u32)] {
        match self {
            Tone::Start => &[(660.0, 55), (880.0, 70)],
            Tone::Stop => &[(880.0, 55), (660.0, 70)],
            Tone::Lock => &[(740.0, 45), (740.0, 45), (988.0, 80)],
            Tone::Paste => &[(1046.0, 40)],
            Tone::Error => &[(330.0, 90), (262.0, 130)],
        }
    }
}

/// Plays a tone on the default output without blocking the caller.
pub fn play_tone(tone: Tone, volume: f32) {
    std::thread::spawn(move || {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else { return };
        let Ok(config) = device.default_output_config() else { return };
        let rate = config.sample_rate() as f32;
        let channels = config.channels().max(1) as usize;
        let mut wave: Vec<f32> = Vec::new();
        for (freq, ms) in tone.notes() {
            let n = (rate * *ms as f32 / 1000.0) as usize;
            for i in 0..n {
                let t = i as f32 / rate;
                let attack = (i as f32 / (rate * 0.006)).min(1.0);
                let release = ((n - i) as f32 / (rate * 0.02)).min(1.0);
                wave.push((t * freq * std::f32::consts::TAU).sin() * attack * release * 0.22 * volume);
            }
        }
        let total_ms = wave.len() as f32 / rate * 1000.0;
        let pos = Arc::new(Mutex::new(0usize));
        let wave = Arc::new(wave);
        let format = config.sample_format();
        let cfg: cpal::StreamConfig = config.into();
        let (w, p) = (wave.clone(), pos.clone());
        let next = move || -> f32 {
            let mut i = p.lock().unwrap();
            let v = w.get(*i).copied().unwrap_or(0.0);
            *i += 1;
            v
        };
        let err_fn = |_e: cpal::Error| {};
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                cfg,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    for frame in data.chunks_mut(channels) {
                        let v = next();
                        frame.iter_mut().for_each(|s| *s = v);
                    }
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                cfg,
                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    for frame in data.chunks_mut(channels) {
                        let v = (next() * 32767.0) as i16;
                        frame.iter_mut().for_each(|s| *s = v);
                    }
                },
                err_fn,
                None,
            ),
            _ => return,
        };
        if let Ok(stream) = stream {
            if stream.play().is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(total_ms as u64 + 120));
            }
        }
    });
}

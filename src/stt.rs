//! Free, on-device speech-to-text: model catalogue, download and inference.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ModelInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub file: &'static str,
    pub size_mb: u32,
}

/// Speech models the app can fetch (open, multilingual, run offline).
pub const MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "fast",
        label: "Rápido",
        hint: "Mais leve; bom para frases curtas",
        file: "ggml-base.bin",
        size_mb: 148,
    },
    ModelInfo {
        id: "balanced",
        label: "Equilibrado",
        hint: "Boa precisão em português, resposta rápida",
        file: "ggml-small.bin",
        size_mb: 488,
    },
    ModelInfo {
        id: "precise",
        label: "Preciso",
        hint: "Melhor qualidade; recomendado em Macs com chip Apple",
        file: "ggml-large-v3-turbo-q5_0.bin",
        size_mb: 574,
    },
];

const MODEL_BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";

pub fn model_by_id(id: &str) -> ModelInfo {
    MODELS.iter().copied().find(|m| m.id == id).unwrap_or(MODELS[2])
}

pub fn model_path(dir: &Path, model: &ModelInfo) -> PathBuf {
    dir.join(model.file)
}

pub fn model_installed(dir: &Path, model: &ModelInfo) -> bool {
    std::fs::metadata(model_path(dir, model))
        .map(|m| m.len() > (model.size_mb as u64) * 900_000)
        .unwrap_or(false)
}

#[derive(Default)]
pub struct DownloadProgress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

/// Downloads a model into `dir` (to a `.part` file first, then renamed).
pub fn download_model(dir: &Path, model: &ModelInfo, progress: Arc<DownloadProgress>) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let url = format!("{MODEL_BASE_URL}{}", model.file);
    let dest = model_path(dir, model);
    let part = dest.with_extension("part");
    #[cfg(not(target_os = "macos"))]
    #[allow(deprecated)]
    {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut response = ureq::get(&url).call().map_err(|e| format!("Falha no download: {e}"))?;
    let total = response.body().content_length().unwrap_or(model.size_mb as u64 * 1_048_576);
    progress.total.store(total, Ordering::Relaxed);
    progress.done.store(0, Ordering::Relaxed);
    let mut reader = response.body_mut().with_config().limit(4 * 1024 * 1024 * 1024).reader();
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err("Download cancelado".into());
        }
        let n = reader.read(&mut chunk).map_err(|e| format!("Falha no download: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
        progress.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Whether the speech engine found a graphics card. Asks the engine's list of
/// devices, which is simply empty of cards on a computer without a driver (the
/// Vulkan-specific calls would end the program there).
#[cfg(target_os = "windows")]
fn graphics_card_in_use() -> bool {
    unsafe extern "C" {
        fn ggml_backend_dev_by_type(kind: i32) -> *mut std::ffi::c_void;
    }
    const CARD: i32 = 1;
    const BUILT_IN: i32 = 2;
    unsafe { !ggml_backend_dev_by_type(CARD).is_null() || !ggml_backend_dev_by_type(BUILT_IN).is_null() }
}

pub struct Engine {
    ctx: WhisperContext,
}

pub struct Request<'a> {
    pub samples: &'a [f32],
    /// ISO code such as "pt"; empty = detect automatically.
    pub language: &'a str,
    /// Vocabulary hint (personal dictionary words).
    pub prompt: &'a str,
}

impl Engine {
    pub fn load(path: &Path, model_id: &str) -> Result<Self, String> {
        // The packages for Intel/AMD are built for processors from 2013 on.
        #[cfg(all(target_arch = "x86_64", not(target_os = "macos")))]
        if !(is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") && is_x86_feature_detected!("f16c") && is_x86_feature_detected!("bmi2")) {
            return Err("Este processador não tem as instruções AVX2, necessárias para o reconhecimento de voz.".into());
        }
        whisper_rs::install_logging_hooks();
        crate::leave_cleanly_at_exit();
        let path_str = path.to_str().ok_or("caminho do modelo inválido")?;
        let ctx = WhisperContext::new_with_params(path_str, WhisperContextParameters::default())
            // A graphics card without room for the model: use the processor.
            .or_else(|_| {
                let mut params = WhisperContextParameters::default();
                params.use_gpu(false);
                WhisperContext::new_with_params(path_str, params)
            })
            .map_err(|e| format!("Não foi possível carregar o modelo de voz: {e}"))?;
        crate::leave_cleanly_at_exit();
        let _ = model_id;
        let engine = Self { ctx };
        // The first use of a model makes the graphics driver prepare its
        // programs, which can take many seconds. Doing it here, on a moment of
        // silence, keeps the first dictation from waiting for it.
        #[cfg(target_os = "windows")]
        if graphics_card_in_use() {
            let _ = engine.transcribe(&Request { samples: &[], language: "pt", prompt: "" });
        }
        Ok(engine)
    }

    pub fn transcribe(&self, req: &Request) -> Result<String, String> {
        // The recogniser needs at least one second of audio; pad short clips.
        let min_len = (crate::audio::TARGET_RATE as f32 * 1.1) as usize;
        let mut padded;
        let samples: &[f32] = if req.samples.len() < min_len {
            padded = req.samples.to_vec();
            padded.resize(min_len, 0.0);
            &padded
        } else {
            req.samples
        };
        let mut state = self.ctx.create_state().map_err(|e| e.to_string())?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
        params.set_n_threads(threads as i32);
        if req.language.is_empty() || req.language == "auto" {
            params.set_language(Some("auto"));
        } else {
            params.set_language(Some(req.language));
        }
        params.set_translate(false);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        if !req.prompt.is_empty() {
            params.set_initial_prompt(req.prompt);
        }
        state.full(params, samples).map_err(|e| format!("Falha na transcrição: {e}"))?;
        let mut text = String::new();
        for segment in state.as_iter() {
            if segment.no_speech_probability() > 0.8 {
                continue;
            }
            if let Ok(piece) = segment.to_str_lossy() {
                text.push_str(&piece);
            }
        }
        Ok(text.trim().to_string())
    }
}

/// Checks that the model server can be reached: reads the first bytes of the
/// smallest model and stops.
pub fn probe_download() -> Result<usize, String> {
    use std::io::Read;
    #[cfg(not(target_os = "macos"))]
    #[allow(deprecated)]
    {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let url = format!("{MODEL_BASE_URL}{}", MODELS[0].file);
    let mut response = ureq::get(&url).call().map_err(|e| format!("Falha no download: {e}"))?;
    let mut reader = response.body_mut().with_config().limit(4 * 1024 * 1024 * 1024).reader();
    let mut chunk = vec![0u8; 64 * 1024];
    let n = reader.read(&mut chunk).map_err(|e| format!("Falha no download: {e}"))?;
    if n == 0 { Err("Falha no download: resposta vazia".into()) } else { Ok(n) }
}

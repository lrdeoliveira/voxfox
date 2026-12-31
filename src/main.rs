//! VoxFox — free, on-device voice typing for macOS, Windows and Linux.
// A normal Windows start shows only the app's window, not a console.
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
#[cfg(target_os = "macos")]
mod bundle;
mod engine;
mod icon;
mod keys;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod sys;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod sys;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[path = "linux.rs"]
mod sys;
mod store;
mod stt;
mod textproc;
mod ui;

use eframe::egui;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// App information macOS reads from the program itself (name, microphone text).
#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__TEXT,__info_plist")]
static INFO_PLIST: [u8; include_bytes!("../Info.plist").len()] = *include_bytes!("../Info.plist");

pub fn save_png(path: &std::path::Path, image: &egui::ColorImage) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(file) = std::fs::File::create(path) else { return };
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), image.width() as u32, image.height() as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    if let Ok(mut writer) = encoder.write_header() {
        let bytes: Vec<u8> = image.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b(), 255]).collect();
        let _ = writer.write_image_data(&bytes);
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn _exit(code: i32) -> !;
}

static EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

extern "C" fn leave_now() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    let code = EXIT_CODE.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(target_os = "macos")]
    unsafe {
        _exit(code)
    }
    #[cfg(not(target_os = "macos"))]
    std::process::exit(code)
}

/// The speech library's GPU clean-up aborts when it runs during a normal
/// process exit, so once a model is loaded the app leaves without it.
/// Everything is already saved by then.
pub fn leave_cleanly_at_exit() {
    // Called before and after each model load: the handler registered last
    // runs first, so it must come after the library sets up its own.
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 12 {
        #[cfg(target_os = "macos")]
        unsafe {
            atexit(leave_now);
        }
    }
}

pub fn quit(code: i32) -> ! {
    EXIT_CODE.store(code, std::sync::atomic::Ordering::SeqCst);
    leave_now();
    std::process::exit(code)
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

const HELP: &str = "VoxFox — ditado por voz gratuito, direto no computador

Uso:
  voxfox                      abre o aplicativo
  voxfox --transcribe a.wav   transcreve um arquivo WAV e mostra o texto
  voxfox --screenshot a.png   abre, salva uma imagem da janela e sai
  voxfox --no-app             abre sem o pacote de aplicativo (para testes)
  voxfox --check-permissions  mostra o que o macOS permite ao aplicativo
  voxfox --check-microphone   abre o microfone por um instante e confere se ele é solto
  voxfox --install            (Mac) instala o aplicativo na pasta Aplicativos
  voxfox --version            mostra a versão
";

/// Console mode: transcribe a WAV file with the installed model.
fn transcribe_file(path: &str) -> i32 {
    let store = store::Store::load();
    let settings = store.data.settings.clone();
    let dir = store.models_dir();
    let model = stt::MODELS
        .iter()
        .copied()
        .find(|m| m.id == settings.model_id && stt::model_installed(&dir, m))
        .or_else(|| stt::MODELS.iter().copied().rev().find(|m| stt::model_installed(&dir, m)));
    let Some(model) = model else {
        eprintln!("Nenhum modelo de voz instalado. Abra o VoxFox e baixe um em Ajustes.");
        return 2;
    };
    let samples = match audio::read_wav(std::path::Path::new(path)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Não foi possível ler o áudio: {e}");
            return 1;
        }
    };
    let engine = match stt::Engine::load(&stt::model_path(&dir, &model), model.id) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let language = if settings.auto_detect_language || settings.languages.len() != 1 {
        String::new()
    } else {
        settings.languages[0].clone()
    };
    let words: Vec<&str> = store.data.dictionary.iter().map(|d| d.word.as_str()).collect();
    let prompt = words.join(", ");
    match engine.transcribe(&stt::Request { samples: &samples, language: &language, prompt: &prompt }) {
        Ok(raw) => {
            let opts = textproc::Options {
                style: textproc::Style::from_id(&settings.style_other),
                remove_fillers: settings.remove_fillers,
                voice_commands: settings.voice_commands,
                language: if language.is_empty() { "pt" } else { &language },
                dictionary: &store.data.dictionary,
                snippets: &store.data.snippets,
            };
            let text = textproc::process(&raw, &opts, &textproc::Context::default());
            println!("{}", text.trim_end());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("VoxFox {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Some(path) = arg_value(&args, "--transcribe") {
        quit(transcribe_file(&path));
    }
    if args.iter().any(|a| a == "--check-download") {
        // Reaches the model server and reads the start of the smallest model.
        quit(match stt::probe_download() {
            Ok(bytes) => {
                println!("download ok ({bytes} bytes lidos)");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        });
    }
    if let Some(path) = arg_value(&args, "--icon") {
        quit(if std::fs::write(&path, icon::png(256)).is_ok() { 0 } else { 1 });
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(path) = arg_value(&args, "--permissions-report") {
            let _ = std::fs::write(&path, bundle::permissions_report() + "fim\n");
            quit(0);
        }
        if let Some(path) = arg_value(&args, "--microphone-report") {
            let _ = std::fs::write(&path, bundle::microphone_report() + "fim\n");
            quit(0);
        }
        if args.iter().any(|a| a == "--check-microphone") {
            quit(bundle::check_microphone());
        }
        if args.iter().any(|a| a == "--check-permissions") {
            quit(bundle::check_permissions());
        }
        if args.iter().any(|a| a == "--install") {
            quit(bundle::install());
        }
    }
    let shot = arg_value(&args, "--screenshot").map(PathBuf::from);
    let checking = shot.is_some();

    // A normal start runs as a real app so macOS can grant it the microphone,
    // the global shortcut and pasting under its own name.
    #[cfg(target_os = "macos")]
    {
        if !checking && !bundle::inside_bundle() && !args.iter().any(|a| a == "--no-app") {
            if let Some(code) = bundle::run_as_app() {
                quit(code);
            }
        }
        if let Some(pid) = arg_value(&args, "--launcher-pid").and_then(|p| p.parse::<i32>().ok()) {
            bundle::follow_launcher(pid);
        }
        if !checking {
            bundle::take_over();
        }
    }

    // Two copies would both answer the shortcut and type everything twice.
    #[cfg(target_os = "windows")]
    if !checking && !sys::claim_single_instance() {
        quit(0);
    }

    let icon = egui::IconData { rgba: icon::rgba(256), width: 256, height: 256 };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VoxFox")
        .with_app_id("voxfox")
        .with_icon(std::sync::Arc::new(icon))
        .with_inner_size(ui::HUB_SIZE)
        .with_min_inner_size(ui::HUB_MIN_SIZE)
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false);
    if checking {
        viewport = viewport.with_active(false);
    } else {
        // The status pill's window is only see-through when the main window
        // asks for a see-through surface too (it still paints itself fully).
        viewport = viewport.with_transparent(true);
    }
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    #[cfg(target_os = "macos")]
    if checking {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activate_ignoring_other_apps(false);
            // A check is not a second copy of the app: it stays out of the
            // Dock and the app switcher while it draws its picture.
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }));
    }
    let result = eframe::run_native(
        "VoxFox",
        options,
        Box::new(move |cc| {
            ui::setup_look(&cc.egui_ctx);
            let store = if checking {
                // A check never changes the person's data.
                let loaded = store::Store::load();
                store::Store::ephemeral(loaded.data)
            } else {
                store::Store::load()
            };
            let store = Arc::new(Mutex::new(store));
            let handle = engine::start(cc.egui_ctx.clone(), store, !checking);
            Ok(Box::new(ui::App::new(handle, shot)))
        }),
    );
    if let Err(e) = result {
        eprintln!("Não foi possível abrir a janela: {e}");
        quit(1);
    }
    quit(0);
}

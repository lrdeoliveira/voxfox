//! Runs VoxFox as a real macOS app. macOS only grants the microphone,
//! the global shortcut and pasting to an app with its own identity; a bare
//! program started by another app borrows that app's (missing) permissions.
//! So a normal start wraps the program in "VoxFox.app" next to it and
//! opens that instead.

use std::path::{Path, PathBuf};
use std::process::Command;

const BUNDLE_NAME: &str = "VoxFox.app";
const BUNDLE_BINARY: &str = "voxfox";
const BUNDLE_ID: &str = "app.voxfox.desktop";
/// Changes when the way the bundle is signed changes, so it is signed again.
const SIGNING_SCHEME: &str = "identifier-v1";

pub fn inside_bundle() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(|s| s.contains(".app/Contents/MacOS/")))
        .unwrap_or(false)
}

fn bundle_plist() -> String {
    let base = include_str!("../Info.plist");
    let extra = "  <key>CFBundleIconFile</key>\n  <string>AppIcon</string>\n  <key>NSPrincipalClass</key>\n  <string>NSApplication</string>\n  <key>LSMinimumSystemVersion</key>\n  <string>12.0</string>\n</dict>";
    base.replacen("</dict>", extra, 1)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Creates or refreshes the app bundle next to the program. Returns its path.
fn prepare(exe: &Path) -> Result<PathBuf, String> {
    prepare_in(exe, exe.parent().ok_or("sem pasta")?, true)
}

/// Creates or refreshes the app bundle inside the given folder.
/// `stop_running` closes a copy of that bundle that is open (the caller opens
/// the new one right away); without it the open copy keeps running and the
/// new version is used the next time the app is opened.
fn prepare_in(exe: &Path, dir: &Path, stop_running: bool) -> Result<PathBuf, String> {
    let bundle = dir.join(BUNDLE_NAME);
    let macos = bundle.join("Contents/MacOS");
    let resources = bundle.join("Contents/Resources");
    std::fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&resources).map_err(|e| e.to_string())?;
    let target = macos.join(BUNDLE_BINARY);
    let plist_path = bundle.join("Contents/Info.plist");
    let plist = bundle_plist();
    let plist_same = std::fs::read_to_string(&plist_path).map(|p| p == plist).unwrap_or(false);
    let icon = resources.join("AppIcon.icns");
    // The bundle keeps an untouched copy of the program to compare with,
    // because signing changes the copy that runs.
    let pristine = resources.join("program.bin");
    // The signature names the app by its identifier instead of by the exact
    // build, so permissions the person grants survive a rebuild.
    let scheme = resources.join("signing.txt");
    let scheme_same = std::fs::read_to_string(&scheme).map(|t| t == SIGNING_SCHEME).unwrap_or(false);
    let up_to_date = target.exists() && plist_same && scheme_same && same_file(exe, &pristine);
    if up_to_date {
        return Ok(bundle);
    }
    // A new version replaces the one that may still be running.
    if stop_running {
        let pattern = format!("^{}/Contents/MacOS/{BUNDLE_BINARY}", bundle.display());
        let _ = Command::new("pkill").args(["-f", &pattern]).status();
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    let staged = macos.join(format!("{BUNDLE_BINARY}.new"));
    std::fs::copy(exe, &staged).map_err(|e| e.to_string())?;
    std::fs::rename(&staged, &target).map_err(|e| e.to_string())?;
    std::fs::copy(exe, &pristine).map_err(|e| e.to_string())?;
    std::fs::write(&plist_path, plist).map_err(|e| e.to_string())?;
    std::fs::write(bundle.join("Contents/PkgInfo"), "APPL????").map_err(|e| e.to_string())?;
    if !icon.exists() {
        let iconset = resources.join("AppIcon.iconset");
        if std::fs::create_dir_all(&iconset).is_ok() {
            let sizes: [(&str, u32); 10] = [
                ("icon_16x16.png", 16),
                ("icon_16x16@2x.png", 32),
                ("icon_32x32.png", 32),
                ("icon_32x32@2x.png", 64),
                ("icon_128x128.png", 128),
                ("icon_128x128@2x.png", 256),
                ("icon_256x256.png", 256),
                ("icon_256x256@2x.png", 512),
                ("icon_512x512.png", 512),
                ("icon_512x512@2x.png", 1024),
            ];
            for (name, size) in sizes {
                let _ = std::fs::write(iconset.join(name), crate::icon::png(size));
            }
            let _ = Command::new("iconutil").args(["-c", "icns"]).arg(&iconset).arg("-o").arg(&icon).output();
            let _ = std::fs::remove_dir_all(&iconset);
        }
    }
    // Sign the bundle so macOS ties the name, icon and permission texts to it.
    std::fs::write(&scheme, SIGNING_SCHEME).map_err(|e| e.to_string())?;
    // Finder and synced folders leave notes on the bundle that make signing
    // fail, which would leave an app that macOS refuses to open; clear them.
    let _ = Command::new("xattr").arg("-cr").arg(&bundle).output();
    let requirement = format!("-r=designated => identifier \"{BUNDLE_ID}\"");
    let signed = Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-", "--identifier", BUNDLE_ID])
        .arg(&requirement)
        .arg(&bundle)
        .output();
    match signed {
        Ok(out) if out.status.success() => Ok(bundle),
        failed => {
            // Only a bundle that was signed counts as up to date, so a failed
            // signing is tried again on the next start.
            let _ = std::fs::remove_file(&scheme);
            match failed {
                Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

/// Opens the app bundle and waits until it quits. Returns its exit code, or
/// None when the bundle could not be prepared (the caller then runs directly).
pub fn run_as_app() -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let bundle = match prepare(&exe) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Não foi possível preparar o aplicativo ({e}); abrindo direto.");
            return None;
        }
    };
    let mut cmd = Command::new("open");
    cmd.arg("-W");
    if let Ok(dir) = std::env::var("VOXFOX_DATA_DIR") {
        if !dir.is_empty() {
            cmd.arg("--env").arg(format!("VOXFOX_DATA_DIR={dir}"));
        }
    }
    cmd.arg(&bundle).arg("--args").arg("--launcher-pid").arg(std::process::id().to_string());
    match cmd.status() {
        Ok(status) if status.success() => Some(0),
        Ok(status) => {
            eprintln!("O macOS não abriu o aplicativo (código {:?}); abrindo direto.", status.code());
            None
        }
        Err(_) => None,
    }
}

/// Puts the app in the Applications folder so it opens like any other app
/// (Launchpad, Spotlight, Dock). Returns the exit code.
pub fn install() -> i32 {
    let Ok(exe) = std::env::current_exe() else { return 1 };
    let mut folders = vec![PathBuf::from("/Applications")];
    if let Some(home) = dirs::home_dir() {
        folders.push(home.join("Applications"));
    }
    let mut last_error = String::new();
    for folder in folders {
        if std::fs::create_dir_all(&folder).is_err() {
            continue;
        }
        match prepare_in(&exe, &folder, false) {
            Ok(bundle) => {
                println!("VoxFox instalado em {}", bundle.display());
                return 0;
            }
            Err(e) => last_error = e,
        }
    }
    eprintln!("Não foi possível instalar o aplicativo ({last_error}).");
    1
}

/// Only one VoxFox listens to the keyboard at a time: the copy that
/// opens last asks the one already running (for the same data) to close.
pub fn take_over() {
    let file = crate::store::data_dir().join("running.pid");
    let me = std::process::id() as i32;
    if let Some(other) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<i32>().ok()) {
        if other > 1 && other != me && crate::sys::process_alive(other) {
            let name = Command::new("ps").args(["-p", &other.to_string(), "-o", "comm="]).output();
            let is_ours = name.map(|o| String::from_utf8_lossy(&o.stdout).contains(BUNDLE_BINARY)).unwrap_or(false);
            if is_ours {
                let _ = Command::new("kill").arg(other.to_string()).status();
                for _ in 0..30 {
                    if !crate::sys::process_alive(other) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    let _ = std::fs::create_dir_all(crate::store::data_dir());
    let _ = std::fs::write(&file, me.to_string());
}

/// Runs the app once, hidden, only to report which permissions macOS gives
/// it, and prints that report. Returns the exit code.
pub fn check_permissions() -> i32 {
    let Ok(exe) = std::env::current_exe() else { return 1 };
    let bundle = match prepare(&exe) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("Não foi possível preparar o aplicativo ({e}).");
            return 1;
        }
    };
    run_report(&bundle, "--permissions-report")
}

/// Opens the microphone for a moment inside the app and reports whether
/// macOS shows it as switched on before, during and after.
pub fn check_microphone() -> i32 {
    let Ok(exe) = std::env::current_exe() else { return 1 };
    match prepare(&exe) {
        Ok(bundle) => run_report(&bundle, "--microphone-report"),
        Err(e) => {
            eprintln!("Não foi possível preparar o aplicativo ({e}).");
            1
        }
    }
}

/// Runs a hidden copy of the app with one reporting option and prints what
/// it wrote.
fn run_report(bundle: &Path, option: &str) -> i32 {
    let report = std::env::temp_dir().join(format!("voxfox-relatorio-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&report);
    let status = Command::new("open").args(["-n", "-g"]).arg(bundle).arg("--args").arg(option).arg(&report).status();
    let mut text = String::new();
    for _ in 0..150 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        text = std::fs::read_to_string(&report).unwrap_or_default();
        if text.ends_with("fim\n") {
            break;
        }
    }
    let _ = std::fs::remove_file(&report);
    if text.is_empty() {
        eprintln!("O aplicativo não respondeu ({status:?}).");
        return 1;
    }
    print!("{}", text.trim_end_matches("fim\n"));
    0
}

/// Opens and closes the microphone the way a dictation does, noting what
/// macOS says about it at each step.
pub fn microphone_report() -> String {
    use crate::sys::microphone_in_use;
    let show = |v: Option<bool>| match v {
        Some(true) => "ligado",
        Some(false) => "desligado",
        None => "desconhecido",
    };
    let mut out = format!("antes: {}\n", show(microphone_in_use()));
    let level = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut recorder = crate::audio::Recorder::new(level);
    match recorder.start("") {
        Ok(()) => {
            std::thread::sleep(std::time::Duration::from_millis(700));
            out += &format!("gravando: {}\n", show(microphone_in_use()));
        }
        Err(e) => out += &format!("erro ao abrir: {e}\n"),
    }
    recorder.cancel();
    std::thread::sleep(std::time::Duration::from_millis(300));
    out += &format!("0,3 s depois de parar: {}\n", show(microphone_in_use()));
    std::thread::sleep(std::time::Duration::from_millis(1500));
    out += &format!("1,8 s depois de parar: {}\n", show(microphone_in_use()));
    out
}

/// What macOS currently allows this app to do, one line per permission.
pub fn permissions_report() -> String {
    use crate::sys;
    let yes = |b: bool| if b { "sim" } else { "não" };
    let mic = match sys::microphone_permission() {
        sys::MicPermission::Granted => "sim",
        sys::MicPermission::Denied => "não",
        sys::MicPermission::NotAsked => "ainda não pedido",
    };
    format!(
        "acessibilidade: {}\nescutar teclas: {}\nenviar teclas: {}\nmicrofone: {}\n",
        yes(sys::accessibility_granted()),
        yes(sys::input_monitoring_granted()),
        yes(sys::can_post_events()),
        mic
    )
}

/// Quits the app when the program that opened it goes away.
pub fn follow_launcher(pid: i32) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if !crate::sys::process_alive(pid) {
            crate::quit(0);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_bundle_carries_the_program_version() {
        let version = format!("<string>{}</string>", env!("CARGO_PKG_VERSION"));
        assert!(super::bundle_plist().contains(&version), "Info.plist and Cargo.toml disagree on the version");
    }
}

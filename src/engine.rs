//! The dictation state machine: shortcut handling, recording, transcription
//! hand-off, text delivery and notices. Runs on its own thread so dictation
//! keeps working whatever the windows are doing. Timings: app/MECHANICS.md.

use crate::audio::{self, Recorder, Tone};
use crate::sys::{self, KeyEvent};
use crate::store::{self, HistoryItem, Store};
use crate::stt::{self, DownloadProgress};
use crate::textproc;
use eframe::egui;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A press shorter than this is a "tap": it waits this long for a second
/// press (which locks hands-free) before the dictation is dropped.
pub const DEBOUNCE_MS: u64 = 500;
/// Another key pressed this soon after starting cancels the dictation.
pub const OTHER_KEY_GRACE_MS: u64 = 1000;
/// Recording continues this long after the key is released.
pub const POST_RELEASE_MS: u64 = 300;
/// Longest dictation and when the warning appears.
pub const MAX_SESSION_SECS: u64 = 20 * 60;
pub const WARN_SESSION_SECS: u64 = 19 * 60;
/// "Taking longer than usual" appears after this much processing.
pub const PROCESSING_DELAY_MS: u64 = 4000;
/// How long a notice stays on screen.
pub const NOTICE_MS: u64 = 6000;
/// Seconds of pure digital silence before the microphone warning.
pub const SILENT_START_SECS: f32 = 6.0;
/// The level meter is refreshed at this pace.
pub const LEVEL_INTERVAL_MS: u64 = 150;
/// The paste-last shortcut acts this long after all its keys are released.
pub const PASTE_LAST_DELAY_MS: u64 = 25;
/// Gap between key-down and key-up of the synthetic paste keystroke.
pub const PASTE_KEY_HOLD_MS: u64 = 5;
/// Wait between writing the clipboard and pressing paste (estimated).
pub const CLIPBOARD_SETTLE_MS: u64 = 60;
/// The previous clipboard comes back after this long (estimated).
pub const CLIPBOARD_RESTORE_MS: u64 = 900;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    Listening,
    Processing,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub kind: NoticeKind,
    pub until: Instant,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ModelState {
    Missing,
    Loading,
    Ready(String),
    Failed(String),
}

pub struct DownloadView {
    pub model_id: String,
    pub progress: Arc<DownloadProgress>,
}

pub struct Shared {
    pub phase: Phase,
    pub locked: bool,
    pub started_at: Option<Instant>,
    pub notice: Option<Notice>,
    pub level: f32,
    pub model: ModelState,
    pub download: Option<DownloadView>,
    pub download_error: Option<String>,
    pub tap_ok: bool,
    pub accessibility_ok: bool,
    pub mic: sys::MicPermission,
    pub capturing: bool,
    pub capture_live: Vec<u16>,
    pub captured: Option<Vec<u16>>,
    pub last_text: String,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            locked: false,
            started_at: None,
            notice: None,
            level: 0.0,
            model: ModelState::Missing,
            download: None,
            download_error: None,
            tap_ok: false,
            accessibility_ok: false,
            mic: sys::MicPermission::NotAsked,
            capturing: false,
            capture_live: Vec::new(),
            captured: None,
            last_text: String::new(),
        }
    }
}

pub enum Cmd {
    Key(KeyEvent),
    /// The microphone button inside the app.
    UiToggle,
    UiCancel,
    /// Opens the microphone for a moment so macOS shows its permission prompt.
    MicPrompt,
    SettingsChanged,
    Download(String),
    CancelDownload,
    DownloadFinished(String, Result<(), String>),
    Capture(bool),
    Worker(WorkerMsg),
}

pub enum WorkerMsg {
    Loaded(Result<String, String>),
    Done { job: u64, result: Result<String, String> },
}

enum WorkerCmd {
    Load { path: std::path::PathBuf, id: String },
    Transcribe { job: u64, samples: Vec<f32>, language: String, prompt: String },
}

/// What the key tap needs to decide, instantly, whether to hide a key.
#[derive(Default)]
struct TapView {
    pressed: BTreeSet<u16>,
    swallowed: BTreeSet<u16>,
    combos: Vec<Vec<u16>>,
    cancel: Vec<u16>,
    busy: bool,
    capturing: bool,
}

#[derive(Clone)]
pub struct Handle {
    pub tx: Sender<Cmd>,
    pub shared: Arc<Mutex<Shared>>,
    pub store: Arc<Mutex<Store>>,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

pub fn pill_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("voxfox-pill")
}

struct Session {
    /// Started from the app's own button: the text is copied, not pasted.
    from_ui: bool,
    app_name: String,
    max_level: f32,
    warned_limit: bool,
    warned_silence: bool,
}

struct Job {
    id: u64,
    from_ui: bool,
    app_name: String,
    duration: f32,
    context: textproc::Context,
    started: Instant,
    delay_noticed: bool,
    cancelled: bool,
    language: String,
}

struct Engine {
    ctx: egui::Context,
    shared: Arc<Mutex<Shared>>,
    store: Arc<Mutex<Store>>,
    tap_view: Arc<Mutex<TapView>>,
    worker: Sender<WorkerCmd>,
    tx: Sender<Cmd>,
    recorder: Recorder,
    level: Arc<AtomicU32>,
    pressed: BTreeSet<u16>,
    ptt_active: bool,
    phase: Phase,
    locked: bool,
    started: Instant,
    session: Option<Session>,
    job: Option<Job>,
    next_job: u64,
    tap_deadline: Option<Instant>,
    stop_deadline: Option<Instant>,
    paste_last_armed: bool,
    paste_last_at: Option<Instant>,
    last_level_push: Instant,
    level_acc: (f32, u32),
    capture_max: BTreeSet<u16>,
    capturing: bool,
    loaded_model: Option<String>,
    last_perm_check: Instant,
    /// False until the first permission check, so only a change made while
    /// the app is open is announced.
    perm_seen: bool,
    /// False during a picture check: nothing is loaded or listened to.
    live: bool,
}

/// Starts the engine, the recogniser worker and the key tap.
pub fn start(ctx: egui::Context, store: Arc<Mutex<Store>>, listen_keys: bool) -> Handle {
    let (tx, rx) = channel::<Cmd>();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let tap_view = Arc::new(Mutex::new(TapView::default()));
    let (wtx, wrx) = channel::<WorkerCmd>();

    let worker_tx = tx.clone();
    std::thread::Builder::new()
        .name("recogniser".into())
        .spawn(move || worker_loop(wrx, worker_tx))
        .ok();

    // On Linux the copied text only stays available while some clipboard
    // handle of this program is alive, so one is kept for the whole run.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if let Ok(clipboard) = arboard::Clipboard::new() {
        std::mem::forget(clipboard);
    }

    if listen_keys {
        // The shortcut and pasting need Accessibility: ask right away, with
        // the system's own window, instead of waiting for a button press.
        if !sys::accessibility_granted() && std::env::var_os("VOXFOX_TEST").is_none() {
            sys::prompt_accessibility();
        }
        let (ktx, krx) = channel::<KeyEvent>();
        let view = tap_view.clone();
        sys::start_key_tap(ktx, Box::new(move |ev| tap_decide(&view, ev)));
        let forward = tx.clone();
        std::thread::Builder::new()
            .name("key-forward".into())
            .spawn(move || {
                while let Ok(ev) = krx.recv() {
                    if forward.send(Cmd::Key(ev)).is_err() {
                        break;
                    }
                }
            })
            .ok();
    }

    let handle = Handle { tx: tx.clone(), shared: shared.clone(), store: store.clone() };
    let level = Arc::new(AtomicU32::new(0));
    let mut engine = Engine {
        ctx,
        shared,
        store,
        tap_view,
        worker: wtx,
        tx,
        recorder: Recorder::new(level.clone()),
        level,
        pressed: BTreeSet::new(),
        ptt_active: false,
        phase: Phase::Idle,
        locked: false,
        started: Instant::now(),
        session: None,
        job: None,
        next_job: 1,
        tap_deadline: None,
        stop_deadline: None,
        paste_last_armed: false,
        paste_last_at: None,
        last_level_push: Instant::now(),
        level_acc: (0.0, 0),
        capture_max: BTreeSet::new(),
        capturing: false,
        loaded_model: None,
        last_perm_check: Instant::now() - Duration::from_secs(10),
        perm_seen: false,
        live: listen_keys,
    };
    std::thread::Builder::new()
        .name("dictation".into())
        .spawn(move || engine.run(rx))
        .ok();
    handle
}

/// Writes one line to the file named by VOXFOX_KEY_LOG (when set), to
/// see what the global shortcut listener receives on a given computer.
fn key_log(line: &str) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let path = FILE.get_or_init(|| std::env::var_os("VOXFOX_KEY_LOG").filter(|v| !v.is_empty()).map(Into::into));
    if let Some(path) = path {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// Runs inside the key tap: keeps its own pressed-key picture and says
/// whether this (non-modifier) key must be hidden from the focused app.
fn tap_decide(view: &Arc<Mutex<TapView>>, ev: &KeyEvent) -> bool {
    let Ok(mut v) = view.lock() else { return false };
    let key = sys::normalize_key(ev.keycode);
    reconcile_modifiers(&mut v.pressed, ev.flags, if ev.modifier { Some(key) } else { None });
    if ev.down {
        v.pressed.insert(key);
    } else {
        v.pressed.remove(&key);
    }
    if ev.modifier {
        return false;
    }
    if !ev.down {
        return v.swallowed.remove(&key);
    }
    let now: Vec<u16> = v.pressed.iter().copied().collect();
    let hit = v.capturing
        || v.combos.iter().any(|c| c.len() > 1 && *c == now)
        || (v.busy && v.cancel == now);
    if hit {
        v.swallowed.insert(key);
    }
    hit
}

/// Drops keys the system says are no longer held (a missed key-up), so one
/// lost event cannot leave the shortcuts dead until the app restarts.
fn reconcile_modifiers(pressed: &mut BTreeSet<u16>, flags: u64, skip: Option<u16>) {
    let stale: Vec<u16> = pressed
        .iter()
        .copied()
        .filter(|k| Some(*k) != skip)
        .filter(|k| match sys::modifier_flag(*k) {
            Some(bit) => flags & bit == 0,
            None => !sys::key_is_down(*k),
        })
        .collect();
    for k in stale {
        pressed.remove(&k);
    }
}

fn worker_loop(rx: Receiver<WorkerCmd>, tx: Sender<Cmd>) {
    let mut engine: Option<stt::Engine> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCmd::Load { path, id } => {
                engine = None;
                let result = stt::Engine::load(&path, &id);
                let msg = match result {
                    Ok(e) => {
                        engine = Some(e);
                        Ok(id)
                    }
                    Err(e) => Err(e),
                };
                let _ = tx.send(Cmd::Worker(WorkerMsg::Loaded(msg)));
            }
            WorkerCmd::Transcribe { job, samples, language, prompt } => {
                let result = match &engine {
                    Some(e) => e.transcribe(&stt::Request { samples: &samples, language: &language, prompt: &prompt }),
                    None => Err("O modelo de voz não está carregado".to_string()),
                };
                let _ = tx.send(Cmd::Worker(WorkerMsg::Done { job, result }));
            }
        }
    }
}

/// Turns a raw microphone level (RMS) into 0..1 for the meter (estimated curve).
pub fn meter_level(rms: f32) -> f32 {
    if rms <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db + 55.0) / 40.0).clamp(0.0, 1.0)
}

fn shortcut_label(keys: &[u16]) -> String {
    keys.iter().map(|k| sys::key_name(*k)).collect::<Vec<_>>().join(" + ")
}

impl Engine {
    fn run(&mut self, rx: Receiver<Cmd>) {
        self.sync_settings();
        if self.live {
            self.ensure_model();
        }
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(cmd) => self.handle(cmd),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            self.tick();
        }
    }

    /// The settings, with every shortcut in the order the pressed-key
    /// picture uses (ascending), so the two can be compared directly.
    fn settings(&self) -> store::Settings {
        let mut s = self.store.lock().unwrap().data.settings.clone();
        for combo in [&mut s.shortcut_ptt, &mut s.shortcut_hands_free, &mut s.shortcut_paste_last, &mut s.shortcut_cancel] {
            combo.sort();
            combo.dedup();
        }
        s
    }

    fn sync_settings(&mut self) {
        let s = self.settings();
        if let Ok(mut v) = self.tap_view.lock() {
            v.combos = vec![s.shortcut_hands_free.clone(), s.shortcut_paste_last.clone(), s.shortcut_ptt.clone()];
            v.cancel = s.shortcut_cancel.clone();
        }
    }

    fn publish(&self) {
        if let Ok(mut sh) = self.shared.lock() {
            sh.phase = self.phase;
            sh.locked = self.locked;
            sh.started_at = if self.phase == Phase::Listening { Some(self.started) } else { None };
        }
        if let Ok(mut v) = self.tap_view.lock() {
            v.busy = self.phase != Phase::Idle;
        }
        self.repaint();
    }

    fn repaint(&self) {
        self.ctx.request_repaint();
        self.ctx.request_repaint_of(pill_viewport_id());
    }

    fn notify(&self, kind: NoticeKind, title: &str, body: &str) {
        if let Ok(mut sh) = self.shared.lock() {
            sh.notice = Some(Notice {
                title: title.to_string(),
                body: body.to_string(),
                kind,
                until: Instant::now() + Duration::from_millis(NOTICE_MS),
            });
        }
        if kind == NoticeKind::Error {
            self.tone(Tone::Error);
        }
        self.repaint();
    }

    fn tone(&self, tone: Tone) {
        if self.settings().sound_effects {
            audio::play_tone(tone, 1.0);
        }
    }

    fn ensure_model(&mut self) {
        let (model, dir) = {
            let st = self.store.lock().unwrap();
            (stt::model_by_id(&st.data.settings.model_id), st.models_dir())
        };
        if self.loaded_model.as_deref() == Some(model.id) {
            return;
        }
        let state = if stt::model_installed(&dir, &model) {
            let _ = self.worker.send(WorkerCmd::Load { path: stt::model_path(&dir, &model), id: model.id.to_string() });
            self.loaded_model = Some(model.id.to_string());
            ModelState::Loading
        } else {
            self.loaded_model = None;
            ModelState::Missing
        };
        self.shared.lock().unwrap().model = state;
        self.repaint();
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Key(ev) => self.on_key(ev),
            Cmd::UiToggle => match self.phase {
                Phase::Idle => self.start_dictation(true, true),
                Phase::Listening => self.finish(),
                Phase::Processing => {}
            },
            Cmd::UiCancel => self.cancel(false),
            Cmd::MicPrompt => {
                if self.phase == Phase::Idle {
                    let mic = self.settings().microphone;
                    if self.recorder.start(&mic).is_ok() {
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    self.recorder.cancel();
                    self.last_perm_check = Instant::now() - Duration::from_secs(10);
                }
            }
            Cmd::SettingsChanged => {
                self.sync_settings();
                self.ensure_model();
            }
            Cmd::Download(id) => self.start_download(&id),
            Cmd::CancelDownload => {
                if let Some(d) = &self.shared.lock().unwrap().download {
                    d.progress.cancel.store(true, Ordering::Relaxed);
                }
            }
            Cmd::DownloadFinished(id, result) => {
                {
                    let mut sh = self.shared.lock().unwrap();
                    sh.download = None;
                    sh.download_error = result.as_ref().err().cloned();
                }
                if result.is_ok() {
                    {
                        let mut st = self.store.lock().unwrap();
                        st.data.settings.model_id = id;
                        st.save();
                    }
                    self.loaded_model = None;
                    self.ensure_model();
                }
                self.repaint();
            }
            Cmd::Capture(on) => {
                self.capturing = on;
                self.capture_max.clear();
                if let Ok(mut v) = self.tap_view.lock() {
                    v.capturing = on;
                }
                let mut sh = self.shared.lock().unwrap();
                sh.capturing = on;
                sh.capture_live.clear();
                sh.captured = None;
            }
            Cmd::Worker(WorkerMsg::Loaded(result)) => {
                let state = match result {
                    Ok(id) => ModelState::Ready(id),
                    Err(e) => {
                        self.loaded_model = None;
                        ModelState::Failed(e)
                    }
                };
                self.shared.lock().unwrap().model = state;
                self.repaint();
            }
            Cmd::Worker(WorkerMsg::Done { job, result }) => self.on_transcribed(job, result),
        }
    }

    fn start_download(&mut self, id: &str) {
        let model = stt::model_by_id(id);
        let dir = self.store.lock().unwrap().models_dir();
        let progress = Arc::new(DownloadProgress::default());
        {
            let mut sh = self.shared.lock().unwrap();
            if sh.download.is_some() {
                return;
            }
            sh.download = Some(DownloadView { model_id: model.id.to_string(), progress: progress.clone() });
            sh.download_error = None;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = stt::download_model(&dir, &model, progress).map(|_| ());
            let _ = tx.send(Cmd::DownloadFinished(model.id.to_string(), result));
            ctx.request_repaint();
        });
        self.repaint();
    }

    // ----- keys -------------------------------------------------------

    fn on_key(&mut self, ev: KeyEvent) {
        let key = sys::normalize_key(ev.keycode);
        key_log(&format!(
            "tecla {} ({}) {}{}",
            ev.keycode,
            sys::key_name(ev.keycode),
            if ev.down { "desce" } else { "sobe" },
            if ev.repeat { " repetição" } else { "" }
        ));
        reconcile_modifiers(&mut self.pressed, ev.flags, if ev.modifier { Some(key) } else { None });
        if ev.down {
            if ev.repeat {
                return;
            }
            self.pressed.insert(key);
        } else {
            self.pressed.remove(&key);
        }

        if self.capturing {
            if ev.down {
                self.capture_max = self.pressed.clone();
                self.shared.lock().unwrap().capture_live = self.capture_max.iter().copied().collect();
            } else if self.pressed.is_empty() && !self.capture_max.is_empty() {
                let keys: Vec<u16> = self.capture_max.iter().copied().collect();
                self.capturing = false;
                if let Ok(mut v) = self.tap_view.lock() {
                    v.capturing = false;
                }
                let mut sh = self.shared.lock().unwrap();
                sh.capturing = false;
                sh.captured = Some(keys);
            }
            self.ctx.request_repaint();
            return;
        }

        let s = self.settings();
        let now: Vec<u16> = self.pressed.iter().copied().collect();
        if ev.down {
            if !s.shortcut_cancel.is_empty() && now == s.shortcut_cancel && self.phase != Phase::Idle {
                self.cancel(false);
            } else if !s.shortcut_hands_free.is_empty() && now == s.shortcut_hands_free {
                self.on_hands_free();
            } else if !s.shortcut_ptt.is_empty() && now == s.shortcut_ptt {
                self.ptt_active = true;
                self.on_ptt_down();
            } else if !s.shortcut_paste_last.is_empty() && now == s.shortcut_paste_last {
                self.paste_last_armed = true;
            } else if self.phase == Phase::Listening
                && !self.locked
                && self.started.elapsed() < Duration::from_millis(OTHER_KEY_GRACE_MS)
                && !self.session.as_ref().map(|x| x.from_ui).unwrap_or(false)
            {
                // The person is reaching for some other shortcut: drop the dictation.
                let leads_to_shortcut = [&s.shortcut_hands_free, &s.shortcut_paste_last, &s.shortcut_ptt]
                    .iter()
                    .any(|c| now.iter().all(|k| c.contains(k)));
                if !leads_to_shortcut {
                    self.dismiss();
                    self.notify(
                        NoticeKind::Info,
                        "Ditado cancelado",
                        &format!(
                            "Outra tecla foi pressionada no início. Segure só {} para ditar.",
                            shortcut_label(&s.shortcut_ptt)
                        ),
                    );
                }
            }
        } else {
            if self.ptt_active && s.shortcut_ptt.contains(&key) {
                self.ptt_active = false;
                self.on_ptt_up();
            }
            if self.paste_last_armed && self.pressed.is_empty() {
                self.paste_last_armed = false;
                self.paste_last_at = Some(Instant::now() + Duration::from_millis(PASTE_LAST_DELAY_MS));
            }
        }
    }

    fn on_ptt_down(&mut self) {
        match self.phase {
            Phase::Idle => self.start_dictation(false, false),
            Phase::Listening => {
                let quick = self.tap_deadline.is_some() || self.started.elapsed() < Duration::from_millis(DEBOUNCE_MS);
                if quick {
                    if !self.locked {
                        self.lock();
                    } else {
                        self.dismiss();
                    }
                } else if self.locked {
                    self.finish();
                }
            }
            Phase::Processing => {
                self.notify(NoticeKind::Info, "Ainda transcrevendo", "Espere o ditado anterior terminar para começar outro.");
            }
        }
    }

    fn on_ptt_up(&mut self) {
        if self.phase != Phase::Listening || self.locked {
            return;
        }
        if self.started.elapsed() < Duration::from_millis(DEBOUNCE_MS) {
            // A tap: keep listening briefly in case a second press locks it.
            self.tap_deadline = Some(Instant::now() + Duration::from_millis(DEBOUNCE_MS));
        } else {
            self.stop_deadline = Some(Instant::now() + Duration::from_millis(POST_RELEASE_MS));
        }
    }

    fn on_hands_free(&mut self) {
        match self.phase {
            Phase::Idle => self.start_dictation(true, false),
            Phase::Listening => {
                if !self.locked {
                    self.lock();
                } else if self.started.elapsed() < Duration::from_millis(DEBOUNCE_MS) {
                    self.dismiss();
                } else {
                    self.finish();
                }
            }
            Phase::Processing => {}
        }
    }

    fn lock(&mut self) {
        self.locked = true;
        self.tap_deadline = None;
        self.stop_deadline = None;
        self.tone(Tone::Lock);
        self.publish();
    }

    // ----- session ----------------------------------------------------

    fn start_dictation(&mut self, locked: bool, from_ui: bool) {
        key_log(&format!("ditado pedido (travado: {locked}, pelo botão: {from_ui})"));
        let model = self.shared.lock().unwrap().model.clone();
        match model {
            ModelState::Ready(_) => {}
            ModelState::Loading => {
                self.notify(NoticeKind::Info, "Preparando o modelo de voz", "Tente de novo em alguns segundos.");
                return;
            }
            ModelState::Missing => {
                self.notify(NoticeKind::Warning, "Falta o modelo de voz", "Abra o VoxFox e baixe um modelo em Ajustes.");
                return;
            }
            ModelState::Failed(e) => {
                self.notify(NoticeKind::Error, "Modelo de voz com problema", &e);
                return;
            }
        }
        if sys::microphone_permission() == sys::MicPermission::Denied {
            self.notify(
                NoticeKind::Error,
                "Microfone bloqueado",
                "Libere o VoxFox em Ajustes do Sistema → Privacidade e Segurança → Microfone.",
            );
            return;
        }
        let mic = self.settings().microphone;
        if let Err(e) = self.recorder.start(&mic) {
            key_log(&format!("microfone indisponível: {e}"));
            self.notify(NoticeKind::Error, "Microfone indisponível", &e);
            return;
        }
        key_log("ditado iniciado");
        self.phase = Phase::Listening;
        self.locked = locked;
        self.started = Instant::now();
        self.tap_deadline = None;
        self.stop_deadline = None;
        self.session = Some(Session {
            from_ui,
            app_name: String::new(),
            max_level: 0.0,
            warned_limit: false,
            warned_silence: false,
        });
        self.shared.lock().unwrap().notice = None;
        self.tone(Tone::Start);
        self.publish();
        if !from_ui {
            let s = self.settings();
            sys::shortcut_started(if locked { &s.shortcut_hands_free } else { &s.shortcut_ptt });
            let name = sys::frontmost_app_name();
            if let Some(s) = self.session.as_mut() {
                s.app_name = name;
            }
        }
    }

    /// Drops the current recording without transcribing it.
    fn dismiss(&mut self) {
        self.recorder.cancel();
        self.phase = Phase::Idle;
        self.locked = false;
        self.session = None;
        self.tap_deadline = None;
        self.stop_deadline = None;
        self.publish();
    }

    fn cancel(&mut self, silent: bool) {
        match self.phase {
            Phase::Listening => {
                self.dismiss();
                if !silent {
                    self.tone(Tone::Stop);
                }
            }
            Phase::Processing => {
                if let Some(job) = self.job.as_mut() {
                    job.cancelled = true;
                }
                self.phase = Phase::Idle;
                self.publish();
            }
            Phase::Idle => {
                self.shared.lock().unwrap().notice = None;
                self.repaint();
            }
        }
    }

    /// Stops recording and sends the audio to the recogniser.
    fn finish(&mut self) {
        if self.phase != Phase::Listening {
            return;
        }
        let samples = self.recorder.stop();
        let session = self.session.take();
        self.tap_deadline = None;
        self.stop_deadline = None;
        self.locked = false;
        self.tone(Tone::Stop);
        let duration = samples.len() as f32 / audio::TARGET_RATE as f32;
        if duration < 0.25 || audio::rms(&samples) < 1e-5 {
            self.phase = Phase::Idle;
            self.publish();
            self.notify(NoticeKind::Warning, "Não ouvimos você", "Nenhum áudio chegou do microfone. Confira o microfone e a permissão.");
            return;
        }
        let (language, prompt) = {
            let st = self.store.lock().unwrap();
            let s = &st.data.settings;
            let language = if s.auto_detect_language || s.languages.len() != 1 { String::new() } else { s.languages[0].clone() };
            let words: Vec<&str> = st.data.dictionary.iter().map(|d| d.word.trim()).filter(|w| !w.is_empty()).take(120).collect();
            (language, words.join(", "))
        };
        let from_ui = session.as_ref().map(|s| s.from_ui).unwrap_or(false);
        let context = if from_ui {
            textproc::Context::default()
        } else {
            sys::focused_text_context()
                .map(|(before, selected, after)| textproc::Context { before, after, selected })
                .unwrap_or_default()
        };
        let id = self.next_job;
        self.next_job += 1;
        self.job = Some(Job {
            id,
            from_ui,
            app_name: session.map(|s| s.app_name).unwrap_or_default(),
            duration,
            context,
            started: Instant::now(),
            delay_noticed: false,
            cancelled: false,
            language: language.clone(),
        });
        self.phase = Phase::Processing;
        self.publish();
        let _ = self.worker.send(WorkerCmd::Transcribe { job: id, samples, language, prompt });
    }

    fn on_transcribed(&mut self, job_id: u64, result: Result<String, String>) {
        let Some(job) = self.job.take() else { return };
        if job.id != job_id {
            self.job = Some(job);
            return;
        }
        if !job.cancelled {
            self.phase = Phase::Idle;
        }
        let raw = match result {
            Ok(raw) => raw,
            Err(e) => {
                self.publish();
                self.notify(NoticeKind::Error, "Algo deu errado", &e);
                return;
            }
        };
        let (text, style_id) = {
            let st = self.store.lock().unwrap();
            let s = &st.data.settings;
            let style_id = style_for_app(s, &job.app_name);
            let language = if job.language.is_empty() { s.languages.first().cloned().unwrap_or_default() } else { job.language.clone() };
            let opts = textproc::Options {
                style: textproc::Style::from_id(&style_id),
                remove_fillers: s.remove_fillers,
                voice_commands: s.voice_commands,
                language: &language,
                dictionary: &st.data.dictionary,
                snippets: &st.data.snippets,
            };
            (textproc::process(&raw, &opts, &job.context), style_id)
        };
        let _ = style_id;
        if text.trim().is_empty() {
            self.publish();
            if !job.cancelled {
                self.notify(NoticeKind::Warning, "Não ouvimos você", "Fale um pouco mais perto do microfone e tente de novo.");
            }
            return;
        }
        let mut pasted = false;
        if !job.cancelled {
            pasted = self.deliver(&text, job.from_ui);
        }
        let words = store::count_words(&text);
        {
            let mut st = self.store.lock().unwrap();
            let now = store::now_ms();
            st.record_stats(words, job.duration, now);
            st.add_history(HistoryItem {
                id: 0,
                created_ms: now,
                text: text.trim().to_string(),
                raw_text: raw.trim().to_string(),
                duration_secs: job.duration,
                words,
                language: job.language.clone(),
                pasted,
                error: String::new(),
            });
        }
        self.shared.lock().unwrap().last_text = text.clone();
        self.publish();
    }

    /// Puts the text into the focused app (paste keystroke) or, when that is
    /// not possible, on the clipboard. Returns true when it was pasted.
    fn deliver(&mut self, text: &str, from_ui: bool) -> bool {
        let keep = self.settings().copy_to_clipboard;
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            self.notify(NoticeKind::Error, "Área de transferência indisponível", "O texto ficou guardado no histórico.");
            return false;
        };
        if from_ui || !sys::accessibility_granted() {
            let _ = clipboard.set_text(text.trim().to_string());
            let body = if from_ui {
                format!("Cole onde quiser com {}.", sys::PASTE_HINT)
            } else {
                format!("Cole com {}. Para colar sozinho, libere Acessibilidade em Ajustes.", sys::PASTE_HINT)
            };
            self.notify(NoticeKind::Success, "Texto copiado", &body);
            return false;
        }
        // Never paste onto the Desktop or a folder: that would save the
        // dictation there as a file nobody asked for.
        if sys::paste_would_make_file() {
            let _ = clipboard.set_text(text.trim().to_string());
            let body = format!("Nenhum campo de texto em foco. Clique onde quer escrever e cole com {}.", sys::PASTE_HINT);
            self.notify(NoticeKind::Info, "Texto copiado", &body);
            return false;
        }
        let previous = clipboard.get_text().ok();
        if clipboard.set_text(text.to_string()).is_err() {
            self.notify(NoticeKind::Error, "Não foi possível colar", "O texto ficou guardado no histórico.");
            return false;
        }
        std::thread::sleep(Duration::from_millis(CLIPBOARD_SETTLE_MS));
        sys::paste_keystroke(PASTE_KEY_HOLD_MS);
        self.tone(Tone::Paste);
        if !keep {
            let expected = text.to_string();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(CLIPBOARD_RESTORE_MS));
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    if cb.get_text().ok().as_deref() == Some(expected.as_str()) {
                        match previous {
                            Some(p) => {
                                let _ = cb.set_text(p);
                            }
                            None => {
                                let _ = cb.clear();
                            }
                        }
                    }
                }
            });
        }
        true
    }

    fn paste_last(&mut self) {
        let text = self.shared.lock().unwrap().last_text.clone();
        let text = if text.is_empty() {
            self.store.lock().unwrap().data.history.first().map(|h| h.text.clone()).unwrap_or_default()
        } else {
            text
        };
        if text.is_empty() {
            self.notify(NoticeKind::Info, "Nada para colar", "Ainda não há nenhum ditado.");
            return;
        }
        self.deliver(&text, false);
    }

    // ----- timers -----------------------------------------------------

    fn tick(&mut self) {
        let now = Instant::now();
        if let Some(at) = self.paste_last_at {
            if now >= at {
                self.paste_last_at = None;
                self.paste_last();
            }
        }
        if self.phase == Phase::Listening {
            if let Some(deadline) = self.tap_deadline {
                if now >= deadline {
                    self.dismiss();
                    let key = shortcut_label(&self.settings().shortcut_ptt);
                    self.notify(
                        NoticeKind::Info,
                        &format!("Não toque. Segure {key}."),
                        &format!("Segure {key} enquanto fala e solte para ver o texto."),
                    );
                    return;
                }
            }
            if let Some(deadline) = self.stop_deadline {
                if now >= deadline {
                    self.finish();
                    return;
                }
            }
            let raw = f32::from_bits(self.level.load(Ordering::Relaxed));
            self.level_acc.0 += raw;
            self.level_acc.1 += 1;
            let elapsed = self.started.elapsed();
            let mut warn_limit = false;
            let mut warn_silence = false;
            if let Some(s) = self.session.as_mut() {
                s.max_level = s.max_level.max(raw);
                if elapsed.as_secs() >= WARN_SESSION_SECS && !s.warned_limit {
                    s.warned_limit = true;
                    warn_limit = true;
                }
                if elapsed.as_secs_f32() >= SILENT_START_SECS && s.max_level <= 0.0 && !s.warned_silence {
                    s.warned_silence = true;
                    warn_silence = true;
                }
            }
            if warn_limit {
                self.notify(NoticeKind::Warning, "Falta menos de 1 minuto", "O ditado para ao chegar no limite de 20 minutos.");
            }
            if warn_silence {
                self.notify(NoticeKind::Warning, "Nenhum áudio recebido", "Não estamos ouvindo nada. Confira o microfone e a permissão.");
            }
            if elapsed.as_secs() >= MAX_SESSION_SECS {
                self.finish();
                self.notify(NoticeKind::Info, "Sessão encerrada", "Cada ditado vai até 20 minutos.");
                return;
            }
            if self.last_level_push.elapsed() >= Duration::from_millis(LEVEL_INTERVAL_MS) {
                let avg = if self.level_acc.1 > 0 { self.level_acc.0 / self.level_acc.1 as f32 } else { 0.0 };
                self.level_acc = (0.0, 0);
                self.last_level_push = now;
                self.shared.lock().unwrap().level = meter_level(avg);
            }
        } else if self.phase == Phase::Processing {
            let mut delayed = false;
            if let Some(job) = self.job.as_mut() {
                if !job.delay_noticed && job.started.elapsed() >= Duration::from_millis(PROCESSING_DELAY_MS) {
                    job.delay_noticed = true;
                    delayed = true;
                }
            }
            if delayed {
                self.notify(NoticeKind::Info, "Demorando mais que o normal…", "Seu áudio continua sendo transcrito.");
            }
        }
        // Notices expire; permissions are re-read now and then.
        let expired = {
            let sh = self.shared.lock().unwrap();
            sh.notice.as_ref().map(|n| now >= n.until).unwrap_or(false)
        };
        if expired {
            self.shared.lock().unwrap().notice = None;
            self.repaint();
        }
        if self.last_perm_check.elapsed() >= Duration::from_secs(2) {
            self.last_perm_check = now;
            let (tap, ax, mic) = (sys::tap_running(), sys::accessibility_granted(), sys::microphone_permission());
            let mut sh = self.shared.lock().unwrap();
            let shortcut_came_alive = self.perm_seen && self.live && !sh.tap_ok && tap;
            self.perm_seen = true;
            if sh.tap_ok != tap || sh.accessibility_ok != ax || sh.mic != mic {
                sh.tap_ok = tap;
                sh.accessibility_ok = ax;
                sh.mic = mic;
                drop(sh);
                self.ctx.request_repaint();
            } else {
                drop(sh);
            }
            if shortcut_came_alive {
                let label = shortcut_label(&self.settings().shortcut_ptt);
                self.notify(NoticeKind::Success, "Atalho ativado", &format!("Segure {label} em qualquer app para ditar."));
            }
        }
    }
}

/// Apps that belong to each style category (the rest is "other").
pub const STYLE_APPS: &[(&str, &[&str])] = &[
    ("work", &["Slack", "Microsoft Teams"]),
    ("email", &["Mail", "Microsoft Outlook", "Superhuman", "Gmail"]),
    ("personal", &["Messages", "Mensagens", "WhatsApp", "WeChat", "Messenger", "Telegram"]),
];

pub fn style_category(app_name: &str) -> &'static str {
    for (category, apps) in STYLE_APPS {
        if apps.iter().any(|a| a.eq_ignore_ascii_case(app_name)) {
            return category;
        }
    }
    "other"
}

fn style_for_app(s: &store::Settings, app_name: &str) -> String {
    match style_category(app_name) {
        "work" => s.style_work.clone(),
        "email" => s.style_email.clone(),
        "personal" => s.style_personal.clone(),
        _ => s.style_other.clone(),
    }
}

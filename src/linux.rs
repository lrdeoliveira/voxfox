//! Linux glue: global key listening (X11 RECORD extension), synthetic paste
//! keystroke (XTEST) and active-window lookup, through the pure-Rust X11
//! client. Under a Wayland session only the keys typed into X11 windows are
//! visible, so the global shortcut is limited there.
#![allow(dead_code)]

pub use crate::keys::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::record::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

// Key codes of the standard Linux keyboard map (evdev code + 8).
pub const KEY_V: u16 = 55;
pub const KEY_SPACE: u16 = 65;
pub const KEY_ESCAPE: u16 = 9;
pub const KEY_RETURN: u16 = 36;
const KEY_SHIFT: u16 = 50;
const KEY_SHIFT_RIGHT: u16 = 62;
const KEY_CONTROL: u16 = 37;
const KEY_CONTROL_RIGHT: u16 = 105;
const KEY_ALT: u16 = 64;
const KEY_ALT_RIGHT: u16 = 108;
const KEY_SUPER: u16 = 133;
const KEY_SUPER_RIGHT: u16 = 134;

/// Shortcuts a new installation starts with.
pub const DEFAULT_PTT: &[u16] = &[KEY_CONTROL, KEY_ALT];
pub const DEFAULT_HANDS_FREE: &[u16] = &[KEY_CONTROL, KEY_ALT, KEY_SPACE];
pub const DEFAULT_PASTE_LAST: &[u16] = &[KEY_CONTROL, KEY_V, KEY_ALT];
pub const DEFAULT_CANCEL: &[u16] = &[KEY_ESCAPE];
/// How the paste shortcut is written for the person.
pub const PASTE_HINT: &str = "Ctrl+V";
/// The modifier keys, as named in messages.
pub const MODIFIER_NAMES: &str = "Ctrl, Alt, Super ou Shift";

/// Combinations desktops and most apps already use (sorted key codes).
pub const BLOCKED_SHORTCUTS: &[&[u16]] = &[
    &[KEY_CONTROL, 54],
    &[KEY_CONTROL, 55],
    &[KEY_CONTROL, 53],
    &[KEY_CONTROL, 52],
    &[KEY_CONTROL, 38],
    &[KEY_CONTROL, 39],
    &[23, KEY_ALT],
    &[KEY_ALT, 70],
    &[KEY_CONTROL, KEY_ALT, 119],
];

const STATE_SHIFT: u16 = 1 << 0;
const STATE_CONTROL: u16 = 1 << 2;
const STATE_ALT: u16 = 1 << 3;
const STATE_SUPER: u16 = 1 << 6;

struct TapState {
    tx: Mutex<Sender<KeyEvent>>,
    swallow: Box<SwallowFn>,
}

/// One key transition exactly as the X server reported it.
#[derive(Clone, Copy)]
struct RawKey {
    code: u8,
    down: bool,
    time: u32,
    state: u16,
}

static TAP_STATE: OnceLock<TapState> = OnceLock::new();
static TAP_RUNNING: AtomicBool = AtomicBool::new(false);
/// Until this moment (milliseconds since the app started) the paste keys the
/// app presses itself are not treated as the person's.
static OWN_KEYS_UNTIL: AtomicU64 = AtomicU64::new(0);
static OWN_KEYS: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn app_clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// A second connection for questions and for pressing keys.
fn helper() -> Option<&'static (RustConnection, xproto::Window)> {
    static HELPER: OnceLock<Option<(RustConnection, xproto::Window)>> = OnceLock::new();
    HELPER
        .get_or_init(|| {
            let (conn, screen) = x11rb::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            Some((conn, root))
        })
        .as_ref()
}

fn flags_with(key: u16, down: bool, state: u16) -> u64 {
    let mut flags = 0;
    for (bit, flag) in [(STATE_SHIFT, FLAG_SHIFT), (STATE_CONTROL, FLAG_CONTROL), (STATE_ALT, FLAG_OPTION), (STATE_SUPER, FLAG_COMMAND)] {
        if state & bit != 0 {
            flags |= flag;
        }
    }
    // The server's state is the one from just before this event.
    if let Some(flag) = modifier_flag(key) {
        if down {
            flags |= flag;
        } else {
            flags &= !flag;
        }
    }
    flags
}

/// Listens to every key press and release on the display. Returns only when
/// the listening could not start or the connection ended.
fn record_keys(raw: &Sender<RawKey>) -> Option<()> {
    let (control, _) = x11rb::connect(None).ok()?;
    let (data, _) = x11rb::connect(None).ok()?;
    control.extension_information(record::X11_EXTENSION_NAME).ok()??;
    control.record_query_version(record::X11_XML_VERSION.0 as _, record::X11_XML_VERSION.1 as _).ok()?.reply().ok()?;
    let context = control.generate_id().ok()?;
    let empty = record::Range8 { first: 0, last: 0 };
    let empty_ext = record::ExtRange { major: empty, minor: record::Range16 { first: 0, last: 0 } };
    let range = record::Range {
        core_requests: empty,
        core_replies: empty,
        ext_requests: empty_ext,
        ext_replies: empty_ext,
        delivered_events: empty,
        device_events: record::Range8 { first: xproto::KEY_PRESS_EVENT, last: xproto::KEY_RELEASE_EVENT },
        errors: empty,
        client_started: false,
        client_died: false,
    };
    control.record_create_context(context, 0, &[record::CS::ALL_CLIENTS.into()], &[range]).ok()?.check().ok()?;
    control.flush().ok()?;
    const FROM_SERVER: u8 = 0;
    let replies = data.record_enable_context(context).ok()?;
    TAP_RUNNING.store(true, Ordering::SeqCst);
    for reply in replies {
        let Ok(reply) = reply else { break };
        if reply.client_swapped || reply.category != FROM_SERVER {
            continue;
        }
        for event in reply.data.chunks_exact(32) {
            let kind = event[0] & 0x7f;
            if kind != xproto::KEY_PRESS_EVENT && kind != xproto::KEY_RELEASE_EVENT {
                continue;
            }
            let key = RawKey {
                code: event[1],
                down: kind == xproto::KEY_PRESS_EVENT,
                time: u32::from_ne_bytes([event[4], event[5], event[6], event[7]]),
                state: u16::from_ne_bytes([event[28], event[29]]),
            };
            if raw.send(key).is_err() {
                return None;
            }
        }
    }
    Some(())
}

/// Turns the raw stream into key events: a release followed at once by a
/// press of the same key is the keyboard's auto-repeat, not a new press.
fn forward_keys(raw: Receiver<RawKey>) {
    let Some(state) = TAP_STATE.get() else { return };
    let mut held = [false; 256];
    let mut waiting: Option<RawKey> = None;
    let emit = |key: RawKey, repeat: bool, held: &mut [bool; 256]| {
        if app_clock() < OWN_KEYS_UNTIL.load(Ordering::SeqCst) && OWN_KEYS.lock().map(|k| k.contains(&key.code)).unwrap_or(false) {
            return;
        }
        let repeat = repeat || (key.down && held[key.code as usize]);
        held[key.code as usize] = key.down;
        let code = key.code as u16;
        let ev = KeyEvent { keycode: code, down: key.down, repeat, modifier: is_modifier(code), flags: flags_with(code, key.down, key.state) };
        let _ = (state.swallow)(&ev);
        if let Ok(tx) = state.tx.lock() {
            let _ = tx.send(ev);
        }
    };
    loop {
        let key = match waiting.take() {
            Some(k) => k,
            None => match raw.recv() {
                Ok(k) => k,
                Err(_) => return,
            },
        };
        if key.down {
            emit(key, false, &mut held);
            continue;
        }
        match raw.recv_timeout(Duration::from_millis(8)) {
            Ok(next) if next.down && next.code == key.code && next.time.wrapping_sub(key.time) <= 1 => {
                emit(next, true, &mut held);
            }
            Ok(next) => {
                emit(key, false, &mut held);
                waiting = Some(next);
            }
            Err(RecvTimeoutError::Timeout) => emit(key, false, &mut held),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Starts the global key listener on its own threads. Returns immediately;
/// use [`tap_running`] to know whether the display allowed it.
pub fn start_key_tap(tx: Sender<KeyEvent>, swallow: Box<SwallowFn>) {
    if TAP_STATE.set(TapState { tx: Mutex::new(tx), swallow }).is_err() {
        return;
    }
    let (raw_tx, raw_rx) = channel::<RawKey>();
    std::thread::Builder::new().name("key-repeat".into()).spawn(move || forward_keys(raw_rx)).ok();
    std::thread::Builder::new()
        .name("key-tap".into())
        .spawn(move || loop {
            let _ = record_keys(&raw_tx);
            TAP_RUNNING.store(false, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(2));
        })
        .ok();
}

pub fn tap_running() -> bool {
    TAP_RUNNING.load(Ordering::SeqCst)
}

fn wayland_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").map(|v| v.eq_ignore_ascii_case("wayland")).unwrap_or(false)
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// A note for the person when this system limits the global shortcut.
pub fn shortcut_note() -> Option<&'static str> {
    if wayland_session() {
        Some("Nesta sessão (Wayland) o atalho só é visto em parte dos apps e o texto pode não ser colado sozinho. Para tudo funcionar, entre com a sessão “Xorg/X11” na tela de login, ou use o botão Ditar agora.")
    } else if !tap_running() {
        Some("Não foi possível escutar o teclado neste ambiente. Use o botão Ditar agora.")
    } else {
        None
    }
}

fn keymap() -> Option<Vec<u8>> {
    let (conn, _) = helper()?;
    Some(conn.query_keymap().ok()?.reply().ok()?.keys.to_vec())
}

fn down_in(keys: &[u8], code: u16) -> bool {
    keys.get(code as usize / 8).map(|byte| byte & (1 << (code % 8)) != 0).unwrap_or(false)
}

/// Whether the keyboard itself reports this key as held right now.
pub fn key_is_down(keycode: u16) -> bool {
    match keymap() {
        Some(keys) => down_in(&keys, keycode),
        None => true,
    }
}

/// The key that types the letter "v" on the current layout.
fn paste_letter_key() -> u8 {
    let lookup = || -> Option<u8> {
        let (conn, _) = helper()?;
        let setup = conn.setup();
        let first = setup.min_keycode;
        let count = setup.max_keycode.saturating_sub(first).saturating_add(1);
        let map = conn.get_keyboard_mapping(first, count).ok()?.reply().ok()?;
        let per = map.keysyms_per_keycode as usize;
        if per == 0 {
            return None;
        }
        map.keysyms.chunks(per).position(|syms| syms.first() == Some(&0x76)).map(|i| first + i as u8)
    };
    lookup().unwrap_or(KEY_V as u8)
}

fn fake_key(conn: &RustConnection, root: xproto::Window, code: u8, down: bool) {
    let kind = if down { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT };
    let _ = conn.xtest_fake_input(kind, code, x11rb::CURRENT_TIME, root, 0, 0, 0);
}

/// Waits (briefly) for the person to let go of the keys that would turn the
/// paste shortcut into something else.
fn wait_for_free_modifiers() {
    let busy = || match keymap() {
        Some(keys) => [KEY_ALT, KEY_ALT_RIGHT, KEY_SUPER, KEY_SUPER_RIGHT, KEY_SHIFT, KEY_SHIFT_RIGHT].iter().any(|k| down_in(&keys, *k)),
        None => false,
    };
    let started = Instant::now();
    while busy() && started.elapsed() < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn is_terminal(app_name: &str) -> bool {
    let name = app_name.to_lowercase();
    ["terminal", "konsole", "xterm", "alacritty", "kitty", "tilix", "terminator", "wezterm", "foot", "urxvt", "guake", "yakuake", "ptyxis"]
        .iter()
        .any(|t| name.contains(t))
}

/// Presses the paste shortcut in the focused app: Ctrl+V, or Ctrl+Shift+V
/// in a terminal.
pub fn paste_keystroke(hold_ms: u64) {
    let Some((conn, root)) = helper() else { return };
    wait_for_free_modifiers();
    let letter = paste_letter_key();
    let shift = is_terminal(&frontmost_app_name());
    let control_held = keymap().map(|k| down_in(&k, KEY_CONTROL) || down_in(&k, KEY_CONTROL_RIGHT)).unwrap_or(false);
    if let Ok(mut own) = OWN_KEYS.lock() {
        *own = vec![letter, KEY_CONTROL as u8, KEY_SHIFT as u8];
    }
    OWN_KEYS_UNTIL.store(app_clock() + hold_ms.max(5) + 250, Ordering::SeqCst);
    if !control_held {
        fake_key(conn, *root, KEY_CONTROL as u8, true);
    }
    if shift {
        fake_key(conn, *root, KEY_SHIFT as u8, true);
    }
    fake_key(conn, *root, letter, true);
    let _ = conn.flush();
    std::thread::sleep(Duration::from_millis(hold_ms.max(5)));
    fake_key(conn, *root, letter, false);
    if shift {
        fake_key(conn, *root, KEY_SHIFT as u8, false);
    }
    if !control_held {
        fake_key(conn, *root, KEY_CONTROL as u8, false);
    }
    let _ = conn.flush();
}

/// Whether a paste right now would create a file instead of typing text
/// (only the Mac's Finder does that).
pub fn paste_would_make_file() -> bool {
    false
}

/// Called when a dictation starts from the shortcut (nothing to do here).
pub fn shortcut_started(_keys: &[u16]) {}

/// Human name of a key code for showing shortcuts.
pub fn key_name(keycode: u16) -> String {
    const ROWS: &[(u16, &str)] = &[(10, "1234567890"), (24, "QWERTYUIOP"), (38, "ASDFGHJKL"), (52, "ZXCVBNM")];
    for (first, letters) in ROWS {
        if keycode >= *first && ((keycode - first) as usize) < letters.len() {
            return letters[(keycode - first) as usize..][..1].to_string();
        }
    }
    let s = match keycode {
        KEY_SHIFT | KEY_SHIFT_RIGHT => "Shift",
        KEY_CONTROL | KEY_CONTROL_RIGHT => "Ctrl",
        KEY_ALT | KEY_ALT_RIGHT => "Alt",
        KEY_SUPER | KEY_SUPER_RIGHT => "Super",
        KEY_SPACE => "Espaço",
        KEY_ESCAPE => "Esc",
        KEY_RETURN => "Enter",
        23 => "Tab",
        22 => "Backspace",
        119 => "Delete",
        118 => "Insert",
        110 => "Home",
        115 => "End",
        112 => "Page Up",
        117 => "Page Down",
        66 => "Caps Lock",
        113 => "←",
        111 => "↑",
        114 => "→",
        116 => "↓",
        67..=76 => return format!("F{}", keycode - 66),
        95 => "F11",
        96 => "F12",
        20 => "-",
        21 => "=",
        34 => "[",
        35 => "]",
        47 => ";",
        48 => "'",
        49 => "`",
        51 => "\\",
        59 => ",",
        60 => ".",
        61 => "/",
        _ => return format!("Tecla {keycode}"),
    };
    s.to_string()
}

/// Left/right variants of a modifier collapse into one identity.
pub fn normalize_key(keycode: u16) -> u16 {
    match keycode {
        KEY_SHIFT_RIGHT => KEY_SHIFT,
        KEY_CONTROL_RIGHT => KEY_CONTROL,
        KEY_ALT_RIGHT => KEY_ALT,
        KEY_SUPER_RIGHT => KEY_SUPER,
        k => k,
    }
}

pub fn is_modifier(keycode: u16) -> bool {
    matches!(normalize_key(keycode), KEY_SHIFT | KEY_CONTROL | KEY_ALT | KEY_SUPER)
}

/// Flag bit that must be set while the given (normalised) modifier is held.
pub fn modifier_flag(keycode: u16) -> Option<u64> {
    match normalize_key(keycode) {
        KEY_SUPER => Some(FLAG_COMMAND),
        KEY_SHIFT => Some(FLAG_SHIFT),
        KEY_ALT => Some(FLAG_OPTION),
        KEY_CONTROL => Some(FLAG_CONTROL),
        _ => None,
    }
}

/// Order in which a shortcut's keys are written (modifiers first).
pub fn key_rank(keycode: u16) -> u8 {
    match normalize_key(keycode) {
        KEY_CONTROL => 0,
        KEY_SUPER => 1,
        KEY_ALT => 2,
        KEY_SHIFT => 3,
        _ => 5,
    }
}

/// Keys that may be a shortcut on their own (Esc and the F keys).
pub fn standalone_key(keycode: u16) -> bool {
    keycode == KEY_ESCAPE || (67..=76).contains(&keycode) || keycode == 95 || keycode == 96
}

// ---------------------------------------------------------------------------
// Things only macOS gates behind a permission.

pub fn accessibility_granted() -> bool {
    true
}

pub fn prompt_accessibility() -> bool {
    true
}

pub fn microphone_permission() -> MicPermission {
    MicPermission::Granted
}

pub fn open_privacy_pane(_pane: &str) {}

/// Text around the cursor of the focused field (not read on Linux).
pub fn focused_text_context() -> Option<(String, String, String)> {
    None
}

/// Class name of the window in front ("firefox", "gnome-terminal-server"…).
pub fn frontmost_app_name() -> String {
    let lookup = || -> Option<String> {
        let (conn, root) = helper()?;
        let atom = conn.intern_atom(true, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom;
        if atom == x11rb::NONE {
            return None;
        }
        let active = conn.get_property(false, *root, atom, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?;
        let window = active.value32()?.next()?;
        if window == x11rb::NONE {
            return None;
        }
        let class = conn.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256).ok()?.reply().ok()?;
        // "instance\0class\0": the class is the app's name.
        let parts: Vec<&[u8]> = class.value.split(|b| *b == 0).filter(|p| !p.is_empty()).collect();
        parts.last().map(|p| String::from_utf8_lossy(p).to_string())
    };
    lookup().unwrap_or_default()
}

fn pointer() -> Option<xproto::QueryPointerReply> {
    let (conn, root) = helper()?;
    conn.query_pointer(*root).ok()?.reply().ok()
}

/// Pointer position on the screen, in the same units the windows use.
pub fn cursor_position(pixels_per_point: f32) -> Option<(f32, f32)> {
    if let Some((x, y, _)) = scripted_pointer() {
        return Some((x, y));
    }
    let reply = pointer()?;
    let scale = pixels_per_point.max(0.1);
    Some((reply.root_x as f32 / scale, reply.root_y as f32 / scale))
}

pub fn mouse_button_down() -> bool {
    if let Some((_, _, down)) = scripted_pointer() {
        return down;
    }
    pointer().map(|reply| u16::from(reply.mask) & 0x0100 != 0).unwrap_or(false)
}

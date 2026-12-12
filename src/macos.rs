//! macOS glue: global key listening (event tap), synthetic paste keystroke and
//! privacy-permission checks. Written against the public CoreGraphics /
//! ApplicationServices C API.
#![allow(non_upper_case_globals, non_snake_case, dead_code)]

pub use crate::keys::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

type CFTypeRef = *const c_void;
type CGEventRef = *mut c_void;
type CFMachPortRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFStringRef = *const c_void;
type CGEventTapProxy = *mut c_void;

type TapCallback = extern "C" fn(CGEventTapProxy, u32, CGEventRef, *mut c_void) -> CGEventRef;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    fn CFMachPortCreateRunLoopSource(alloc: CFTypeRef, port: CFMachPortRef, order: isize) -> CFRunLoopSourceRef;
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRun();
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(source: *mut c_void, virtual_key: u16, key_down: bool) -> CGEventRef;
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

const EVENT_KEY_DOWN: u32 = 10;
const EVENT_KEY_UP: u32 = 11;
const EVENT_FLAGS_CHANGED: u32 = 12;
const EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const EVENT_TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;
const FIELD_AUTOREPEAT: u32 = 8;
const FIELD_KEYCODE: u32 = 9;


pub const KEY_V: u16 = 9;
pub const KEY_SPACE: u16 = 49;
pub const KEY_ESCAPE: u16 = 53;
pub const KEY_RETURN: u16 = 36;
pub const KEY_FN: u16 = 63;

struct TapState {
    tx: Mutex<Sender<KeyEvent>>,
    swallow: Box<SwallowFn>,
}

static TAP_STATE: OnceLock<TapState> = OnceLock::new();
static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TAP_RUNNING: AtomicBool = AtomicBool::new(false);
static TAP_ACTIVE: AtomicBool = AtomicBool::new(false);

fn modifier_down(keycode: u16, flags: u64) -> Option<bool> {
    let mask = match keycode {
        54 | 55 => FLAG_COMMAND,
        56 | 60 => FLAG_SHIFT,
        58 | 61 => FLAG_OPTION,
        59 | 62 => FLAG_CONTROL,
        63 | 179 => FLAG_FN,
        _ => return None,
    };
    Some(flags & mask != 0)
}

extern "C" fn tap_callback(_proxy: CGEventTapProxy, kind: u32, event: CGEventRef, _user: *mut c_void) -> CGEventRef {
    if kind == EVENT_TAP_DISABLED_BY_TIMEOUT || kind == EVENT_TAP_DISABLED_BY_USER {
        let port = TAP_PORT.load(Ordering::SeqCst);
        if !port.is_null() {
            unsafe { CGEventTapEnable(port, true) };
        }
        return event;
    }
    let Some(state) = TAP_STATE.get() else { return event };
    let (keycode, flags, repeat) = unsafe {
        (
            CGEventGetIntegerValueField(event, FIELD_KEYCODE) as u16,
            CGEventGetFlags(event),
            CGEventGetIntegerValueField(event, FIELD_AUTOREPEAT) != 0,
        )
    };
    let ev = match kind {
        EVENT_KEY_DOWN => KeyEvent { keycode, down: true, repeat, modifier: false, flags },
        EVENT_KEY_UP => KeyEvent { keycode, down: false, repeat: false, modifier: false, flags },
        EVENT_FLAGS_CHANGED => match modifier_down(keycode, flags) {
            Some(down) => KeyEvent { keycode, down, repeat: false, modifier: true, flags },
            None => return event,
        },
        _ => return event,
    };
    let swallow = (state.swallow)(&ev);
    if let Ok(tx) = state.tx.lock() {
        let _ = tx.send(ev);
    }
    if swallow && !ev.modifier && TAP_ACTIVE.load(Ordering::Relaxed) {
        return std::ptr::null_mut();
    }
    event
}

/// Starts the global key tap on its own thread. Returns immediately; use
/// [`tap_running`] to know whether macOS allowed it.
pub fn start_key_tap(tx: Sender<KeyEvent>, swallow: Box<SwallowFn>) {
    if TAP_STATE.set(TapState { tx: Mutex::new(tx), swallow }).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("key-tap".into())
        .spawn(|| loop {
            if try_run_tap() {
                // the run loop only returns if the tap dies
            }
            TAP_RUNNING.store(false, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(2));
        })
        .ok();
}

fn try_run_tap() -> bool {
    unsafe {
        let mask: u64 = (1 << EVENT_KEY_DOWN) | (1 << EVENT_KEY_UP) | (1 << EVENT_FLAGS_CHANGED);
        // An active tap can hide the shortcut keys from other apps but needs
        // Accessibility; a listen-only tap needs Input Monitoring.
        let mut active = false;
        let mut port = std::ptr::null_mut();
        if AXIsProcessTrusted() {
            port = CGEventTapCreate(1, 0, 0, mask, tap_callback, std::ptr::null_mut());
            active = !port.is_null();
        }
        if port.is_null() && CGPreflightListenEventAccess() {
            port = CGEventTapCreate(1, 0, 1, mask, tap_callback, std::ptr::null_mut());
        }
        if port.is_null() {
            return false;
        }
        TAP_ACTIVE.store(active, Ordering::SeqCst);
        TAP_PORT.store(port, Ordering::SeqCst);
        let source = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
        if source.is_null() {
            return false;
        }
        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
        CGEventTapEnable(port, true);
        TAP_RUNNING.store(true, Ordering::SeqCst);
        CFRunLoopRun();
        true
    }
}

pub fn tap_running() -> bool {
    TAP_RUNNING.load(Ordering::SeqCst)
}

pub fn tap_can_swallow() -> bool {
    TAP_ACTIVE.load(Ordering::SeqCst)
}

pub fn accessibility_granted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn input_monitoring_granted() -> bool {
    unsafe { CGPreflightListenEventAccess() }
}

pub fn can_post_events() -> bool {
    unsafe { CGPreflightPostEventAccess() }
}

/// Asks macOS to show its own permission prompts (once per kind).
pub fn request_key_permissions() {
    unsafe {
        if !CGPreflightListenEventAccess() {
            CGRequestListenEventAccess();
        }
        if !CGPreflightPostEventAccess() {
            CGRequestPostEventAccess();
        }
    }
}

pub fn open_privacy_pane(pane: &str) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    let _ = std::process::Command::new("open").arg(url).spawn();
}

/// Presses and releases one key with the given modifier flags.
pub fn post_key(keycode: u16, flags: u64, hold_ms: u64) {
    unsafe {
        let source = CGEventSourceCreate(0);
        let down = CGEventCreateKeyboardEvent(source, keycode, true);
        let up = CGEventCreateKeyboardEvent(source, keycode, false);
        if !down.is_null() && !up.is_null() {
            CGEventSetFlags(down, flags);
            CGEventSetFlags(up, flags);
            CGEventPost(1, down);
            std::thread::sleep(std::time::Duration::from_millis(hold_ms));
            CGEventPost(1, up);
        }
        if !down.is_null() {
            CFRelease(down as CFTypeRef);
        }
        if !up.is_null() {
            CFRelease(up as CFTypeRef);
        }
        if !source.is_null() {
            CFRelease(source as CFTypeRef);
        }
    }
}

/// Shortcuts a new installation starts with (macOS key codes).
pub const DEFAULT_PTT: &[u16] = &[63];
pub const DEFAULT_HANDS_FREE: &[u16] = &[63, 49];
pub const DEFAULT_PASTE_LAST: &[u16] = &[59, 55, 9];
pub const DEFAULT_CANCEL: &[u16] = &[53];
/// How the paste shortcut is written for the person.
pub const PASTE_HINT: &str = "⌘V";
/// The modifier keys, as named in messages.
pub const MODIFIER_NAMES: &str = "fn, ⌃, ⌥, ⌘ ou ⇧";

/// Combinations macOS and most apps already use (sorted key codes).
pub const BLOCKED_SHORTCUTS: &[&[u16]] = &[
    &[8, 55], &[9, 55], &[7, 55], &[6, 55], &[0, 55], &[12, 55], &[13, 55], &[48, 55], &[49, 55],
    &[20, 55, 56], &[21, 55, 56], &[23, 55, 56],
];

/// Order in which a shortcut's keys are written: fn, ctrl, cmd, opt, shift,
/// then the rest.
pub fn key_rank(keycode: u16) -> u8 {
    match normalize_key(keycode) {
        63 => 0,
        59 => 1,
        55 => 2,
        58 => 3,
        56 => 4,
        _ => 5,
    }
}

/// Keys that may be a shortcut on their own (Esc and the F keys).
pub fn standalone_key(keycode: u16) -> bool {
    matches!(keycode, 53 | 96..=122)
}

/// Presses the paste shortcut in the focused app.
pub fn paste_keystroke(hold_ms: u64) {
    post_key(KEY_V, FLAG_COMMAND, hold_ms);
}

/// Called when a dictation starts from the shortcut (nothing to do here).
pub fn shortcut_started(_keys: &[u16]) {}

/// A note for the person when this system limits the global shortcut.
pub fn shortcut_note() -> Option<&'static str> {
    None
}

/// Human name of a key code for showing shortcuts.
pub fn key_name(keycode: u16) -> String {
    let s = match keycode {
        63 | 179 => "fn",
        54 | 55 => "⌘",
        56 | 60 => "⇧",
        58 | 61 => "⌥",
        59 | 62 => "⌃",
        49 => "Espaço",
        53 => "Esc",
        36 => "Return",
        48 => "Tab",
        51 => "Delete",
        0 => "A", 11 => "B", 8 => "C", 2 => "D", 14 => "E", 3 => "F", 5 => "G", 4 => "H",
        34 => "I", 38 => "J", 40 => "K", 37 => "L", 46 => "M", 45 => "N", 31 => "O", 35 => "P",
        12 => "Q", 15 => "R", 1 => "S", 17 => "T", 32 => "U", 9 => "V", 13 => "W", 7 => "X",
        16 => "Y", 6 => "Z",
        18 => "1", 19 => "2", 20 => "3", 21 => "4", 23 => "5", 22 => "6", 26 => "7", 28 => "8",
        25 => "9", 29 => "0",
        122 => "F1", 120 => "F2", 99 => "F3", 118 => "F4", 96 => "F5", 97 => "F6", 98 => "F7",
        100 => "F8", 101 => "F9", 109 => "F10", 103 => "F11", 111 => "F12",
        123 => "←", 124 => "→", 125 => "↓", 126 => "↑",
        50 => "`", 27 => "-", 24 => "=", 33 => "[", 30 => "]", 41 => ";", 39 => "'", 43 => ",",
        47 => ".", 44 => "/", 42 => "\\",
        _ => return format!("Tecla {keycode}"),
    };
    s.to_string()
}

/// Left/right variants of a modifier collapse into one identity.
pub fn normalize_key(keycode: u16) -> u16 {
    match keycode {
        54 => 55,
        60 => 56,
        61 => 58,
        62 => 59,
        179 => 63,
        k => k,
    }
}

unsafe extern "C" {
    fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
}

/// Whether the keyboard itself reports this key as held right now.
pub fn key_is_down(keycode: u16) -> bool {
    unsafe { CGEventSourceKeyState(1, keycode) }
}

pub fn is_modifier(keycode: u16) -> bool {
    matches!(normalize_key(keycode), 55 | 56 | 58 | 59 | 63)
}

// ---------------------------------------------------------------------------
// Reading the text around the cursor of the focused field (Accessibility).

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CFRange {
    location: isize,
    length: isize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFTypeRef, cstr: *const std::ffi::c_char, encoding: u32) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> isize;
    fn CFStringGetCharacters(s: CFStringRef, range: CFRange, buffer: *mut u16);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(element: CFTypeRef, attribute: CFStringRef, value: *mut CFTypeRef) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

const ENCODING_UTF8: u32 = 0x0800_0100;
const AX_VALUE_CFRANGE: u32 = 4;
/// Fields larger than this are not read (keeps the lookup instant).
const MAX_FIELD_UNITS: isize = 200_000;

unsafe fn cfstr(text: &str) -> CFStringRef {
    let c = std::ffi::CString::new(text).unwrap_or_default();
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), ENCODING_UTF8) }
}

unsafe fn copy_attr(element: CFTypeRef, name: &str) -> Option<CFTypeRef> {
    unsafe {
        let key = cfstr(name);
        if key.is_null() {
            return None;
        }
        let mut value: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(element, key, &mut value);
        CFRelease(key);
        if err == 0 && !value.is_null() { Some(value) } else { None }
    }
}

/// (text before the cursor, selected text, text after) of the focused field,
/// or None when it cannot be read.
pub fn focused_text_context() -> Option<(String, String, String)> {
    if !accessibility_granted() {
        return None;
    }
    unsafe {
        let system = AXUIElementCreateSystemWide();
        if system.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(system, 0.25);
        let focused = copy_attr(system, "AXFocusedUIElement");
        CFRelease(system);
        let focused = focused?;
        AXUIElementSetMessagingTimeout(focused, 0.25);
        let value = copy_attr(focused, "AXValue");
        let range = copy_attr(focused, "AXSelectedTextRange");
        CFRelease(focused);
        let (Some(value), Some(range)) = (value, range) else {
            if let Some(v) = value {
                CFRelease(v);
            }
            if let Some(r) = range {
                CFRelease(r);
            }
            return None;
        };
        let mut result = None;
        if CFGetTypeID(value) == CFStringGetTypeID() {
            let len = CFStringGetLength(value);
            let mut sel = CFRange::default();
            if len <= MAX_FIELD_UNITS && AXValueGetValue(range, AX_VALUE_CFRANGE, &mut sel as *mut CFRange as *mut c_void) {
                let mut units = vec![0u16; len.max(0) as usize];
                if len > 0 {
                    CFStringGetCharacters(value, CFRange { location: 0, length: len }, units.as_mut_ptr());
                }
                let start = sel.location.clamp(0, len) as usize;
                let end = (sel.location + sel.length).clamp(start as isize, len) as usize;
                result = Some((
                    String::from_utf16_lossy(&units[..start]),
                    String::from_utf16_lossy(&units[start..end]),
                    String::from_utf16_lossy(&units[end..]),
                ));
            }
        }
        CFRelease(value);
        CFRelease(range);
        result
    }
}

/// Name of the app in front (e.g. "Slack"), empty when unknown.
pub fn frontmost_app_name() -> String {
    let front = std::process::Command::new("lsappinfo").arg("front").output();
    let Ok(front) = front else { return String::new() };
    let asn = String::from_utf8_lossy(&front.stdout).trim().to_string();
    if asn.is_empty() {
        return String::new();
    }
    let info = std::process::Command::new("lsappinfo").args(["info", "-only", "name", &asn]).output();
    let Ok(info) = info else { return String::new() };
    let text = String::from_utf8_lossy(&info.stdout);
    text.split('=').nth(1).map(|s| s.trim().trim_matches('"').to_string()).unwrap_or_default()
}

/// True when a paste right now would land on the Finder (the Desktop or a
/// folder) and not in a text field: the Finder turns pasted text into a file.
pub fn paste_would_make_file() -> bool {
    frontmost_app_name() == "Finder" && focused_text_context().is_none()
}

/// Flag bit that must be set while the given (normalised) modifier is held.
pub fn modifier_flag(keycode: u16) -> Option<u64> {
    match normalize_key(keycode) {
        55 => Some(FLAG_COMMAND),
        56 => Some(FLAG_SHIFT),
        58 => Some(FLAG_OPTION),
        59 => Some(FLAG_CONTROL),
        63 => Some(FLAG_FN),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Permission prompts and status.

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const std::ffi::c_char) -> *mut c_void;
    fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
    fn objc_msgSend();
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
}

/// What macOS currently allows this app to do with the microphone.
pub fn microphone_permission() -> MicPermission {
    unsafe {
        let class = objc_getClass(c"AVCaptureDevice".as_ptr());
        if class.is_null() {
            return MicPermission::NotAsked;
        }
        let selector = sel_registerName(c"authorizationStatusForMediaType:".as_ptr());
        let media = cfstr("soun");
        let send: extern "C" fn(*mut c_void, *mut c_void, CFStringRef) -> isize =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let status = send(class, selector, media);
        if !media.is_null() {
            CFRelease(media);
        }
        match status {
            3 => MicPermission::Granted,
            1 | 2 => MicPermission::Denied,
            _ => MicPermission::NotAsked,
        }
    }
}

/// Shows the system's Accessibility prompt, which also adds the app to the
/// list in System Settings.
pub fn prompt_accessibility() -> bool {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt as CFTypeRef];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        let trusted = AXIsProcessTrustedWithOptions(options);
        if !options.is_null() {
            CFRelease(options);
        }
        trusted
    }
}

unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

pub fn process_alive(pid: i32) -> bool {
    unsafe { kill(pid, 0) == 0 }
}

// ---------------------------------------------------------------------------
// Whether the microphone is switched on right now (by any program).

#[repr(C)]
struct AudioAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const AudioAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

const fn four(code: &[u8; 4]) -> u32 {
    ((code[0] as u32) << 24) | ((code[1] as u32) << 16) | ((code[2] as u32) << 8) | code[3] as u32
}

fn audio_u32(object: u32, selector: &[u8; 4]) -> Option<u32> {
    let address = AudioAddress { selector: four(selector), scope: four(b"glob"), element: 0 };
    let mut value: u32 = 0;
    let mut size = 4u32;
    let status = unsafe {
        AudioObjectGetPropertyData(object, &address, 0, std::ptr::null(), &mut size, &mut value as *mut u32 as *mut c_void)
    };
    (status == 0).then_some(value)
}

/// True while some program keeps the default microphone switched on.
pub fn microphone_in_use() -> Option<bool> {
    let device = audio_u32(1, b"dIn ")?;
    audio_u32(device, b"gone").map(|v| v != 0)
}

// ---------------------------------------------------------------------------
// Where the pointer is and whether its main button is held (for dragging the
// status bar).

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

/// Pointer position on the screen, in the same units the windows use.
pub fn cursor_position(_pixels_per_point: f32) -> Option<(f32, f32)> {
    if let Some((x, y, _)) = scripted_pointer() {
        return Some((x, y));
    }
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let point = CGEventGetLocation(event);
        CFRelease(event as CFTypeRef);
        Some((point.x as f32, point.y as f32))
    }
}

pub fn mouse_button_down() -> bool {
    if let Some((_, _, down)) = scripted_pointer() {
        return down;
    }
    unsafe { CGEventSourceButtonState(0, 0) }
}

//! Windows glue: global key listening (low-level keyboard hook), synthetic
//! paste keystroke and foreground-app lookup. Written against the public
//! Win32 C API (user32 / kernel32).
#![allow(non_snake_case, dead_code, clippy::upper_case_acronyms)]

pub use crate::keys::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};

type Handle = *mut c_void;

#[repr(C)]
struct KeyboardHookInfo {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Message {
    hwnd: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: Point,
    private: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeyboardInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputPayload {
    mouse: MouseInput,
    keyboard: KeyboardInput,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    kind: u32,
    payload: InputPayload,
}

#[repr(C)]
struct RawInputDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: Handle,
}

#[repr(C)]
struct Area {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct StyleChange {
    old: u32,
    new: u32,
}

type WindowProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;
type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowsHookExW(id: i32, callback: HookProc, module: Handle, thread: u32) -> Handle;
    fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
    fn GetMessageW(message: *mut Message, hwnd: Handle, min: u32, max: u32) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    fn GetForegroundWindow() -> Handle;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetWindowThreadProcessId(hwnd: Handle, pid: *mut u32) -> u32;
    fn RegisterRawInputDevices(devices: *const RawInputDevice, count: u32, size: u32) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> Handle;
    fn ShowWindow(hwnd: Handle, command: i32) -> i32;
    fn SetForegroundWindow(hwnd: Handle) -> i32;
    fn GetWindowLongPtrW(hwnd: Handle, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: Handle, index: i32, value: isize) -> isize;
    fn CallWindowProcW(previous: isize, hwnd: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    fn GetClientRect(hwnd: Handle, area: *mut Area) -> i32;
    fn GetDC(hwnd: Handle) -> Handle;
    fn ReleaseDC(hwnd: Handle, dc: Handle) -> i32;
    fn FillRect(dc: Handle, area: *const Area, brush: Handle) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetStockObject(index: i32) -> Handle;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn CreateMutexW(attributes: *const c_void, owner: i32, name: *const u16) -> Handle;
    fn GetLastError() -> u32;
    fn QueryFullProcessImageNameW(process: Handle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
}

// The speech library reads the processor description from the registry.
#[link(name = "advapi32")]
unsafe extern "system" {}

const WH_KEYBOARD_LL: i32 = 13;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSKEYDOWN: u32 = 0x0104;
const HOOK_FLAG_INJECTED: u32 = 0x10;
const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const RIDEV_REMOVE: u32 = 0x1;
const ERROR_ALREADY_EXISTS: u32 = 183;
const SW_RESTORE: i32 = 9;
const GWL_STYLE: i32 = -16;
const GWLP_WNDPROC: i32 = -4;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_PAINT: u32 = 0x000F;
const WM_WINDOWPOSCHANGED: u32 = 0x0047;
const WM_STYLECHANGING: u32 = 0x007C;
const WM_NCCALCSIZE: u32 = 0x0083;
const BLACK_BRUSH: i32 = 4;
/// Title bar, border, system menu, resizing edge and the two size buttons.
const FRAME_STYLES: u32 = 0x00CF_0000;
/// Keep size, position, order and activation; only apply the new frame.
const SWP_FRAME_ONLY: u32 = 0x0037;
/// Marks the key presses this app sends itself.
const OWN_INPUT: usize = 0x5743_5246;

pub const KEY_V: u16 = 0x56;
pub const KEY_SPACE: u16 = 0x20;
pub const KEY_ESCAPE: u16 = 0x1B;
pub const KEY_RETURN: u16 = 0x0D;
const KEY_SHIFT: u16 = 0xA0;
const KEY_SHIFT_RIGHT: u16 = 0xA1;
const KEY_CONTROL: u16 = 0xA2;
const KEY_CONTROL_RIGHT: u16 = 0xA3;
const KEY_ALT: u16 = 0xA4;
const KEY_ALT_RIGHT: u16 = 0xA5;
const KEY_WIN: u16 = 0x5B;
const KEY_WIN_RIGHT: u16 = 0x5C;
/// A key code no keyboard has; pressing it stops Windows from opening the
/// Start menu (or an app's menu bar) when Win or Alt is released alone.
const KEY_MASK: u16 = 0xE8;

/// Shortcuts a new installation starts with (Windows virtual-key codes).
pub const DEFAULT_PTT: &[u16] = &[KEY_WIN, KEY_CONTROL];
pub const DEFAULT_HANDS_FREE: &[u16] = &[KEY_SPACE, KEY_WIN, KEY_CONTROL];
pub const DEFAULT_PASTE_LAST: &[u16] = &[KEY_V, KEY_CONTROL, KEY_ALT];
pub const DEFAULT_CANCEL: &[u16] = &[KEY_ESCAPE];
/// How the paste shortcut is written for the person.
pub const PASTE_HINT: &str = "Ctrl+V";
/// The modifier keys, as named in messages.
pub const MODIFIER_NAMES: &str = "Ctrl, Alt, Win ou Shift";

/// Combinations Windows and most apps already use (sorted key codes).
pub const BLOCKED_SHORTCUTS: &[&[u16]] = &[
    &[0x43, KEY_CONTROL],
    &[0x56, KEY_CONTROL],
    &[0x58, KEY_CONTROL],
    &[0x5A, KEY_CONTROL],
    &[0x41, KEY_CONTROL],
    &[0x53, KEY_CONTROL],
    &[0x09, KEY_ALT],
    &[0x73, KEY_ALT],
    &[0x4C, KEY_WIN],
    &[0x44, KEY_WIN],
    &[0x2E, KEY_CONTROL, KEY_ALT],
];

struct TapState {
    tx: Mutex<Sender<KeyEvent>>,
    swallow: Box<SwallowFn>,
    held: Mutex<[bool; 256]>,
}

static TAP_STATE: OnceLock<TapState> = OnceLock::new();
static TAP_RUNNING: AtomicBool = AtomicBool::new(false);

fn async_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16) & 0x8000 != 0 }
}

/// Modifier flags with the key of the current event already applied (the
/// system's own picture only changes after the hook returns).
fn flags_with(key: u16, down: bool) -> u64 {
    let held = |vk: u16| if vk == key { down } else { async_down(vk) };
    let mut flags = 0;
    for (left, right, bit) in [
        (KEY_SHIFT, KEY_SHIFT_RIGHT, FLAG_SHIFT),
        (KEY_CONTROL, KEY_CONTROL_RIGHT, FLAG_CONTROL),
        (KEY_ALT, KEY_ALT_RIGHT, FLAG_OPTION),
        (KEY_WIN, KEY_WIN_RIGHT, FLAG_COMMAND),
    ] {
        if held(left) || held(right) {
            flags |= bit;
        }
    }
    flags
}

unsafe extern "system" fn hook_callback(code: i32, wparam: usize, lparam: isize) -> isize {
    if code == 0 {
        let info = unsafe { &*(lparam as *const KeyboardHookInfo) };
        let own = info.flags & HOOK_FLAG_INJECTED != 0 && info.extra_info == OWN_INPUT;
        if !own && info.vk_code < 256 && info.vk_code as u16 != KEY_MASK {
            if let Some(state) = TAP_STATE.get() {
                let key = info.vk_code as u16;
                let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let repeat = match state.held.lock() {
                    Ok(mut held) => {
                        let was = held[key as usize];
                        held[key as usize] = down;
                        down && was
                    }
                    Err(_) => false,
                };
                let ev = KeyEvent { keycode: key, down, repeat, modifier: is_modifier(key), flags: flags_with(key, down) };
                let swallow = (state.swallow)(&ev);
                if let Ok(tx) = state.tx.lock() {
                    let _ = tx.send(ev);
                }
                if swallow && !ev.modifier {
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The window library subscribes to raw keyboard input, and Windows then stops
/// calling this program's keyboard hook while one of its own windows is in
/// front. The app does not use raw input, so the subscription is dropped.
fn release_raw_keyboard() {
    let keyboard = RawInputDevice { usage_page: 1, usage: 6, flags: RIDEV_REMOVE, target: std::ptr::null_mut() };
    unsafe {
        RegisterRawInputDevices(&keyboard, 1, std::mem::size_of::<RawInputDevice>() as u32);
    }
}

/// The bar window's own message handler, before `frameless_proc`.
static BAR_PROC: AtomicIsize = AtomicIsize::new(0);

/// Fills the window's old-style surface, which sits behind the drawing. Black
/// painted this way counts as see-through; left alone, it shows up white.
unsafe fn clear_surface(hwnd: Handle) {
    let mut area = Area { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return;
        }
        GetClientRect(hwnd, &mut area);
        FillRect(dc, &area, GetStockObject(BLACK_BRUSH));
        ReleaseDC(hwnd, dc);
    }
}

unsafe extern "system" fn frameless_proc(hwnd: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    let previous = BAR_PROC.load(Ordering::Acquire);
    unsafe {
        match message {
            // The drawing covers the whole window: no room for a frame.
            WM_NCCALCSIZE if wparam != 0 => return 0,
            WM_ERASEBKGND => {
                clear_surface(hwnd);
                return 1;
            }
            // The window library puts the frame back when it changes the window.
            WM_STYLECHANGING if wparam as i32 == GWL_STYLE => {
                let change = lparam as *mut StyleChange;
                (*change).new &= !FRAME_STYLES;
            }
            _ => {}
        }
        let result = CallWindowProcW(previous, hwnd, message, wparam, lparam);
        if message == WM_WINDOWPOSCHANGED || message == WM_PAINT {
            clear_surface(hwnd);
        }
        result
    }
}

/// Removes the frame, shadow and white background Windows draws behind the
/// status bar's window. Call it on the thread that draws that window.
pub fn make_frameless(title: &str) {
    if BAR_PROC.load(Ordering::Acquire) != 0 {
        return;
    }
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), wide(title).as_ptr());
        let mut pid = 0u32;
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != std::process::id() {
            return;
        }
        BAR_PROC.store(GetWindowLongPtrW(hwnd, GWLP_WNDPROC), Ordering::Release);
        let handler: WindowProc = frameless_proc;
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, handler as usize as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE) & !(FRAME_STYLES as isize));
        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAME_ONLY);
        clear_surface(hwnd);
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Claims the single running copy for this person's session. When another copy
/// is already open, brings its window forward and returns false.
pub fn claim_single_instance() -> bool {
    unsafe {
        // The handle stays open on purpose: Windows frees it when the app ends.
        let mutex = CreateMutexW(std::ptr::null(), 0, wide("Local\\VoxFox.SingleInstance").as_ptr());
        if mutex.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let window = FindWindowW(std::ptr::null(), wide("VoxFox").as_ptr());
        if !window.is_null() {
            ShowWindow(window, SW_RESTORE);
            SetForegroundWindow(window);
        }
        false
    }
}

/// Starts the global key listener on its own thread. Returns immediately;
/// use [`tap_running`] to know whether Windows allowed it.
pub fn start_key_tap(tx: Sender<KeyEvent>, swallow: Box<SwallowFn>) {
    if TAP_STATE.set(TapState { tx: Mutex::new(tx), swallow, held: Mutex::new([false; 256]) }).is_err() {
        return;
    }
    release_raw_keyboard();
    std::thread::Builder::new()
        .name("key-tap".into())
        .spawn(|| loop {
            unsafe {
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, hook_callback, GetModuleHandleW(std::ptr::null()), 0);
                if !hook.is_null() {
                    TAP_RUNNING.store(true, Ordering::SeqCst);
                    let mut message: Message = std::mem::zeroed();
                    while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    UnhookWindowsHookEx(hook);
                }
            }
            TAP_RUNNING.store(false, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_secs(2));
        })
        .ok();
}

pub fn tap_running() -> bool {
    TAP_RUNNING.load(Ordering::SeqCst)
}

fn send_key(vk: u16, down: bool) {
    let input = Input {
        kind: INPUT_KEYBOARD,
        payload: InputPayload {
            keyboard: KeyboardInput { vk, scan: 0, flags: if down { 0 } else { KEYEVENTF_KEYUP }, time: 0, extra_info: OWN_INPUT },
        },
    };
    unsafe {
        SendInput(1, &input, std::mem::size_of::<Input>() as i32);
    }
}

/// Waits (briefly) for the person to let go of the keys that would turn the
/// paste shortcut into something else.
fn wait_for_free_modifiers() {
    let busy = || [KEY_WIN, KEY_WIN_RIGHT, KEY_ALT, KEY_ALT_RIGHT, KEY_SHIFT, KEY_SHIFT_RIGHT].iter().any(|k| async_down(*k));
    let started = std::time::Instant::now();
    while busy() && started.elapsed() < std::time::Duration::from_millis(1500) {
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

/// Presses the paste shortcut (Ctrl+V) in the focused app.
pub fn paste_keystroke(hold_ms: u64) {
    wait_for_free_modifiers();
    let control_held = async_down(KEY_CONTROL) || async_down(KEY_CONTROL_RIGHT);
    if !control_held {
        send_key(KEY_CONTROL, true);
    }
    send_key(KEY_V, true);
    std::thread::sleep(std::time::Duration::from_millis(hold_ms.max(5)));
    send_key(KEY_V, false);
    if !control_held {
        send_key(KEY_CONTROL, false);
    }
}

/// Whether a paste right now would create a file instead of typing text
/// (only the Mac's Finder does that).
pub fn paste_would_make_file() -> bool {
    false
}

/// Called when a dictation starts from the shortcut: keeps Windows from
/// opening the Start menu or a menu bar when Win or Alt is let go.
pub fn shortcut_started(keys: &[u16]) {
    if keys.iter().any(|k| matches!(normalize_key(*k), KEY_WIN | KEY_ALT)) {
        send_key(KEY_MASK, true);
        send_key(KEY_MASK, false);
    }
}

/// A note for the person when this system limits the global shortcut.
pub fn shortcut_note() -> Option<&'static str> {
    None
}

/// Whether the keyboard itself reports this key as held right now.
pub fn key_is_down(keycode: u16) -> bool {
    async_down(keycode)
}

/// Human name of a key code for showing shortcuts.
pub fn key_name(keycode: u16) -> String {
    let s = match keycode {
        0x10 | KEY_SHIFT | KEY_SHIFT_RIGHT => "Shift",
        0x11 | KEY_CONTROL | KEY_CONTROL_RIGHT => "Ctrl",
        0x12 | KEY_ALT | KEY_ALT_RIGHT => "Alt",
        KEY_WIN | KEY_WIN_RIGHT => "Win",
        KEY_SPACE => "Espaço",
        KEY_ESCAPE => "Esc",
        KEY_RETURN => "Enter",
        0x09 => "Tab",
        0x08 => "Backspace",
        0x2E => "Delete",
        0x2D => "Insert",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x14 => "Caps Lock",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x30..=0x39 | 0x41..=0x5A => return char::from(keycode as u8).to_string(),
        0x70..=0x87 => return format!("F{}", keycode - 0x6F),
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return format!("Tecla {keycode}"),
    };
    s.to_string()
}

/// Left/right variants of a modifier collapse into one identity.
pub fn normalize_key(keycode: u16) -> u16 {
    match keycode {
        0x10 | KEY_SHIFT_RIGHT => KEY_SHIFT,
        0x11 | KEY_CONTROL_RIGHT => KEY_CONTROL,
        0x12 | KEY_ALT_RIGHT => KEY_ALT,
        KEY_WIN_RIGHT => KEY_WIN,
        k => k,
    }
}

pub fn is_modifier(keycode: u16) -> bool {
    matches!(normalize_key(keycode), KEY_SHIFT | KEY_CONTROL | KEY_ALT | KEY_WIN)
}

/// Flag bit that must be set while the given (normalised) modifier is held.
pub fn modifier_flag(keycode: u16) -> Option<u64> {
    match normalize_key(keycode) {
        KEY_WIN => Some(FLAG_COMMAND),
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
        KEY_WIN => 1,
        KEY_ALT => 2,
        KEY_SHIFT => 3,
        _ => 5,
    }
}

/// Keys that may be a shortcut on their own (Esc and the F keys).
pub fn standalone_key(keycode: u16) -> bool {
    keycode == KEY_ESCAPE || (0x70..=0x87).contains(&keycode)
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

pub fn open_privacy_pane(_pane: &str) {
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", "ms-settings:privacy-microphone"]).spawn();
}

/// Text around the cursor of the focused field (not read on Windows).
pub fn focused_text_context() -> Option<(String, String, String)> {
    None
}

/// Name of the program whose window is in front ("chrome", "WINWORD"…).
pub fn frontmost_app_name() -> String {
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return String::new();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        if pid == 0 {
            return String::new();
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return String::new();
        }
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(process);
        if ok == 0 {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        let file = path.rsplit(['\\', '/']).next().unwrap_or("");
        file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string()
    }
}

/// Pointer position on the screen, in the same units the windows use.
pub fn cursor_position(pixels_per_point: f32) -> Option<(f32, f32)> {
    if let Some((x, y, _)) = scripted_pointer() {
        return Some((x, y));
    }
    let mut point = Point { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    let scale = pixels_per_point.max(0.1);
    Some((point.x as f32 / scale, point.y as f32 / scale))
}

pub fn mouse_button_down() -> bool {
    if let Some((_, _, down)) = scripted_pointer() {
        return down;
    }
    async_down(0x01)
}

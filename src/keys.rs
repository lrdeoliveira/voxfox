//! Key-event types shared by every system's keyboard glue.
#![allow(dead_code)]

/// A raw key transition seen by the global key listener.
#[derive(Clone, Copy, Debug)]
pub struct KeyEvent {
    pub keycode: u16,
    pub down: bool,
    pub repeat: bool,
    /// true when the event came from a modifier key.
    pub modifier: bool,
    /// Modifier flags at the time of the event (the FLAG_* bits below).
    pub flags: u64,
}

/// Decides, quickly and without blocking, whether a key event must be hidden
/// from the focused app (returning true swallows it). Only honoured where
/// the system lets the listener hold keys back.
pub type SwallowFn = dyn Fn(&KeyEvent) -> bool + Send + Sync + 'static;

pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CONTROL: u64 = 0x0004_0000;
/// Option on a Mac, Alt elsewhere.
pub const FLAG_OPTION: u64 = 0x0008_0000;
/// Command on a Mac, the Windows / Super key elsewhere.
pub const FLAG_COMMAND: u64 = 0x0010_0000;
pub const FLAG_FN: u64 = 0x0080_0000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MicPermission {
    /// The system has not asked the person yet.
    NotAsked,
    Denied,
    Granted,
}

/// A scripted pointer for checks: VOXFOX_POINTER_SCRIPT holds steps
/// "milliseconds:x:y:button" separated by commas (button 1 = held). While it
/// is set, the app reads the pointer from the script instead of the system.
pub fn scripted_pointer() -> Option<(f32, f32, bool)> {
    use std::sync::OnceLock;
    use std::time::Instant;
    static SCRIPT: OnceLock<Option<(Instant, Vec<(u128, f32, f32, bool)>)>> = OnceLock::new();
    let script = SCRIPT.get_or_init(|| {
        let text = std::env::var("VOXFOX_POINTER_SCRIPT").ok()?;
        let steps: Vec<(u128, f32, f32, bool)> = text
            .split(',')
            .filter_map(|step| {
                let mut parts = step.trim().split(':');
                Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()? == "1"))
            })
            .collect();
        if steps.is_empty() { None } else { Some((Instant::now(), steps)) }
    });
    let (start, steps) = script.as_ref()?;
    let now = start.elapsed().as_millis();
    let step = steps.iter().rev().find(|s| s.0 <= now).or(steps.first())?;
    Some((step.1, step.2, step.3))
}

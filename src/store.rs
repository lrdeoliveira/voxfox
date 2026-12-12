//! Everything the app remembers: settings, dictionary, snippets, history and
//! notes. Kept as plain JSON files in the app's data folder.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A shortcut is the set of keys that must be held together (normalised
/// the system's key codes, modifiers collapsed left/right).
pub type Shortcut = Vec<u16>;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub user_name: String,
    /// Dictation languages (ISO codes). Empty = detect automatically.
    pub languages: Vec<String>,
    pub auto_detect_language: bool,
    pub model_id: String,
    pub microphone: String,
    pub shortcut_ptt: Shortcut,
    pub shortcut_hands_free: Shortcut,
    pub shortcut_paste_last: Shortcut,
    pub shortcut_cancel: Shortcut,
    pub sound_effects: bool,
    pub show_pill: bool,
    /// Where the status pill sits: "bottom", "left" or "right".
    pub pill_position: String,
    /// Appearance: "system" (follow the computer), "light" or "dark".
    pub theme: String,
    pub smart_formatting: bool,
    pub remove_fillers: bool,
    pub voice_commands: bool,
    pub copy_to_clipboard: bool,
    pub style_personal: String,
    pub style_work: String,
    pub style_email: String,
    pub style_other: String,
    pub history_retention_days: u32,
    pub save_history: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            user_name: String::new(),
            languages: vec!["pt".into()],
            auto_detect_language: false,
            model_id: "precise".into(),
            microphone: String::new(),
            shortcut_ptt: crate::sys::DEFAULT_PTT.to_vec(),
            shortcut_hands_free: crate::sys::DEFAULT_HANDS_FREE.to_vec(),
            shortcut_paste_last: crate::sys::DEFAULT_PASTE_LAST.to_vec(),
            shortcut_cancel: crate::sys::DEFAULT_CANCEL.to_vec(),
            sound_effects: true,
            show_pill: true,
            pill_position: "bottom".into(),
            theme: "system".into(),
            smart_formatting: true,
            remove_fillers: true,
            voice_commands: true,
            copy_to_clipboard: false,
            style_personal: "formal".into(),
            style_work: "formal".into(),
            style_email: "formal".into(),
            style_other: "formal".into(),
            history_retention_days: 0,
            save_history: true,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DictionaryEntry {
    pub id: u64,
    /// The word or phrase as it must be written.
    pub word: String,
    /// Optional "heard as" text that should be replaced by `word`.
    pub heard_as: String,
    pub created_ms: i64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Snippet {
    pub id: u64,
    pub trigger: String,
    pub expansion: String,
    pub created_ms: i64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct HistoryItem {
    pub id: u64,
    pub created_ms: i64,
    pub text: String,
    pub raw_text: String,
    pub duration_secs: f32,
    pub words: u32,
    pub language: String,
    pub pasted: bool,
    pub error: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Note {
    pub id: u64,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Stats {
    pub total_words: u64,
    pub total_secs: f64,
    pub day_streak: u32,
    /// Local day number of the last dictation (days since 1970).
    pub last_day: i64,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Data {
    pub stats: Stats,
    pub settings: Settings,
    pub dictionary: Vec<DictionaryEntry>,
    pub snippets: Vec<Snippet>,
    pub history: Vec<HistoryItem>,
    pub notes: Vec<Note>,
    pub next_id: u64,
}

pub struct Store {
    pub data: Data,
    pub dir: PathBuf,
    read_only: bool,
}

pub fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

const DATA_FOLDER: &str = "VoxFox";
const DATA_FILE: &str = "voxfox.json";

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("VOXFOX_DATA_DIR") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(DATA_FOLDER)
}

impl Store {
    pub fn load() -> Self {
        let dir = data_dir();
        let data = std::fs::read_to_string(dir.join(DATA_FILE))
            .ok()
            .and_then(|s| serde_json::from_str::<Data>(&s).ok())
            .unwrap_or_default();
        let mut store = Self { data, dir, read_only: false };
        store.prune_history();
        store
    }

    /// An in-memory store that never touches the disk (used for checks).
    pub fn ephemeral(data: Data) -> Self {
        Self { data, dir: data_dir(), read_only: true }
    }

    pub fn models_dir(&self) -> PathBuf {
        self.dir.join("models")
    }

    pub fn save(&self) {
        if self.read_only {
            return;
        }
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let path = self.dir.join(DATA_FILE);
        let tmp = self.dir.join(format!("{DATA_FILE}.tmp"));
        if let Ok(json) = serde_json::to_string_pretty(&self.data) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn next_id(&mut self) -> u64 {
        self.data.next_id += 1;
        self.data.next_id
    }

    pub fn prune_history(&mut self) {
        let days = self.data.settings.history_retention_days;
        if days == 0 {
            return;
        }
        let cutoff = now_ms() - days as i64 * 86_400_000;
        self.data.history.retain(|h| h.created_ms >= cutoff);
    }

    pub fn add_history(&mut self, mut item: HistoryItem) -> u64 {
        item.id = self.next_id();
        let id = item.id;
        if self.data.settings.save_history {
            self.data.history.insert(0, item);
            self.prune_history();
        }
        self.save();
        id
    }
}

pub fn count_words(text: &str) -> u32 {
    text.split_whitespace().filter(|w| w.chars().any(|c| c.is_alphanumeric())).count() as u32
}

/// Local calendar day number for a timestamp (days since 1970, local time).
pub fn local_day(ms: i64) -> i64 {
    let offset_ms = chrono::Local::now().offset().local_minus_utc() as i64 * 1000;
    (ms + offset_ms).div_euclid(86_400_000)
}

/// Most recent dictations counted for the speed figure.
pub const WPM_SAMPLE_ROWS: usize = 100;
/// Dictations at or above this length (seconds) are left out of the speed figure.
pub const WPM_BAD_DURATION_SECS: f32 = 400.0;
/// Minutes saved per dictated word: typing at 40 wpm versus speaking at 150 wpm.
pub const MINUTES_SAVED_PER_WORD: f64 = 1.0 / 40.0 - 1.0 / 150.0;

impl Store {
    /// Counts a finished dictation in the totals and the day streak.
    pub fn record_stats(&mut self, words: u32, secs: f32, at_ms: i64) {
        if words == 0 {
            return;
        }
        let stats = &mut self.data.stats;
        stats.total_words += words as u64;
        stats.total_secs += secs as f64;
        let day = local_day(at_ms);
        let diff = day - stats.last_day;
        if stats.day_streak == 0 || diff > 1 {
            stats.day_streak = 1;
        } else if diff == 1 {
            stats.day_streak += 1;
        }
        if day > stats.last_day {
            stats.last_day = day;
        }
    }

    /// Streak to show: it only counts if the last dictation was today or yesterday.
    pub fn visible_streak(&self) -> u32 {
        let today = local_day(now_ms());
        if self.data.stats.last_day >= today - 1 { self.data.stats.day_streak } else { 0 }
    }

    /// Words per minute over the most recent dictations.
    pub fn wpm(&self) -> u32 {
        let (mut words, mut secs) = (0u64, 0f64);
        for h in self
            .data
            .history
            .iter()
            .filter(|h| h.words > 0 && h.duration_secs < WPM_BAD_DURATION_SECS)
            .take(WPM_SAMPLE_ROWS)
        {
            words += h.words as u64;
            secs += h.duration_secs as f64;
        }
        if secs <= 0.0 { 0 } else { (words as f64 / (secs / 60.0)).round() as u32 }
    }

    pub fn minutes_saved(&self) -> f64 {
        let words = self.data.stats.total_words as f64;
        if words > 0.0 { (words * MINUTES_SAVED_PER_WORD).max(1.0) } else { 0.0 }
    }
}

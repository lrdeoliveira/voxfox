//! The main window ("hub") and the floating status pill.

use crate::engine::{self, Cmd, Handle, ModelState, NoticeKind, Phase};
use crate::sys;
use crate::store::{self, DictionaryEntry, Note, Snippet};
use crate::stt;
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---- look (values in app/MECHANICS.md) ------------------------------------
pub const HUB_SIZE: [f32; 2] = [1350.0, 850.0];
pub const HUB_MIN_SIZE: [f32; 2] = [1140.0, 750.0];
const SIDEBAR_WIDTH: f32 = 216.0;
const SIDEBAR_PADDING: f32 = 12.0;
/// Room at the top: on a Mac the window buttons sit over the content.
const TOP_STRIP: f32 = if cfg!(target_os = "macos") { 52.0 } else { 20.0 };
const CONTENT_PADDING: f32 = 24.0;

const SUCCESS: Color32 = Color32::from_rgb(0x4f, 0xbf, 0x78);
const WARNING: Color32 = Color32::from_rgb(0xff, 0xd4, 0x67);
const DANGER: Color32 = Color32::from_rgb(0xee, 0x6a, 0x6a);

/// Appearance choices offered in Ajustes: (saved value, name shown).
const THEMES: &[(&str, &str)] = &[("system", "Automático"), ("light", "Claro"), ("dark", "Escuro")];

/// The window's colors, in a light and a dark set (own choices for dark).
mod th {
    use eframe::egui::Color32;
    use std::sync::atomic::{AtomicBool, Ordering};

    static DARK: AtomicBool = AtomicBool::new(false);

    pub fn is_dark() -> bool {
        DARK.load(Ordering::Relaxed)
    }

    pub fn set_dark(dark: bool) {
        DARK.store(dark, Ordering::Relaxed);
    }

    fn pick(light: (u8, u8, u8), dark: (u8, u8, u8)) -> Color32 {
        let (r, g, b) = if is_dark() { dark } else { light };
        Color32::from_rgb(r, g, b)
    }

    pub fn bg() -> Color32 {
        pick((0xfc, 0xfc, 0xfb), (0x1e, 0x1d, 0x1b))
    }
    pub fn bg_secondary() -> Color32 {
        pick((0xee, 0xeb, 0xe3), (0x3a, 0x37, 0x32))
    }
    pub fn bg_tertiary() -> Color32 {
        pick((0xf5, 0xf4, 0xf0), (0x2b, 0x29, 0x26))
    }
    pub fn card() -> Color32 {
        pick((0xff, 0xff, 0xff), (0x26, 0x24, 0x22))
    }
    pub fn fg() -> Color32 {
        pick((0x1a, 0x1a, 0x1a), (0xf2, 0xf0, 0xec))
    }
    pub fn fg_muted() -> Color32 {
        pick((0x71, 0x71, 0x6e), (0xa3, 0xa0, 0x9a))
    }
    /// Text of the sidebar entries that are not selected.
    pub fn fg_soft() -> Color32 {
        pick((0x4d, 0x4a, 0x42), (0xc6, 0xc2, 0xba))
    }
    pub fn border() -> Color32 {
        pick((0xee, 0xeb, 0xe3), (0x39, 0x36, 0x31))
    }
    pub fn hover() -> Color32 {
        pick((0xf1, 0xeb, 0xe1), (0x34, 0x31, 0x2c))
    }
    pub fn accent_soft() -> Color32 {
        pick((0xf0, 0xd7, 0xff), (0x4d, 0x36, 0x63))
    }
    pub fn accent_deep() -> Color32 {
        pick((0x6c, 0x35, 0x8c), (0xdc, 0xb8, 0xf7))
    }
    /// Background of the "getting started" card.
    pub fn accent_bg() -> Color32 {
        pick((0xfb, 0xf3, 0xff), (0x2c, 0x23, 0x35))
    }
    pub fn toggle_off() -> Color32 {
        pick((0xd9, 0xd6, 0xcc), (0x4c, 0x48, 0x42))
    }
    pub fn toggle_knob_off() -> Color32 {
        pick((0xff, 0xff, 0xff), (0xe8, 0xe6, 0xe1))
    }
    pub fn toggle_knob_on() -> Color32 {
        pick((0xff, 0xff, 0xff), (0x1e, 0x1d, 0x1b))
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let part = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(part(a.r(), b.r()), part(a.g(), b.g()), part(a.b(), b.b()))
}

// Status pill (points).
const PILL_REST: Vec2 = Vec2::new(40.0, 8.0);
const PILL_PTT: Vec2 = Vec2::new(73.0, 30.0);
const PILL_LOCKED: Vec2 = Vec2::new(102.5, 30.0);
const PILL_PROCESSING: Vec2 = Vec2::new(158.0, 30.0);
const PILL_BARS: usize = 10;
const PILL_BAR_WIDTH: f32 = 2.0;
const PILL_TRANSITION_SECS: f32 = 0.1;
const LEVEL_KEEP: f32 = 0.85;
/// The pill's window: just big enough for the pill, larger only while a notice shows.
const PILL_WINDOW: Vec2 = Vec2::new(380.0, 150.0);
const PILL_WINDOW_SIDE: Vec2 = Vec2::new(396.0, 180.0);
const PILL_WINDOW_COMPACT: Vec2 = Vec2::new(170.0, 42.0);
const PILL_WINDOW_SIDE_COMPACT: Vec2 = Vec2::new(42.0, 116.0);
/// Distance from the bottom of the screen to the pill window (estimated).
const PILL_BOTTOM_GAP: f32 = 84.0;
/// Processing length when the pill stands on a side (no room for the word).
const PILL_PROCESSING_SIDE: f32 = 73.0;

const PILL_POSITIONS: &[(&str, &str)] = &[("left", "Lateral esquerda"), ("bottom", "Embaixo"), ("right", "Lateral direita")];

const MAX_WORD_CHARS: usize = 60;
const MAX_EXPANSION_CHARS: usize = 4000;
const MAX_SHORTCUT_KEYS: usize = 3;

const LANGUAGES: &[(&str, &str)] = &[
    ("pt", "Português"),
    ("en", "Inglês"),
    ("es", "Espanhol"),
    ("fr", "Francês"),
    ("de", "Alemão"),
    ("it", "Italiano"),
    ("nl", "Holandês"),
    ("ja", "Japonês"),
    ("ko", "Coreano"),
    ("zh", "Chinês"),
    ("ru", "Russo"),
    ("ar", "Árabe"),
    ("hi", "Hindi"),
    ("tr", "Turco"),
    ("pl", "Polonês"),
];

const STYLES: &[(&str, &str, &str)] = &[
    ("formal", "Formal", "Maiúsculas + pontuação"),
    ("casual", "Casual", "Maiúsculas + menos pontuação"),
    ("very_casual", "Muito casual", "Sem maiúsculas + menos pontuação"),
    ("excited", "Animado", "Mais exclamações"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Dictionary,
    Snippets,
    Style,
    Notes,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Ptt,
    HandsFree,
    PasteLast,
    Cancel,
}

#[derive(Default)]
struct PillAnim {
    level: f32,
    last: Option<Instant>,
    window: Option<(Vec2, Pos2)>,
    /// While the bar is being dragged: pointer minus the window's corner.
    drag_grab: Option<Vec2>,
    /// Whether the bar's window currently takes clicks (only while the
    /// pointer is on the bar; otherwise clicks go through to what is behind).
    takes_clicks: bool,
    /// The pointer's button on the previous look, to catch the press itself.
    button_was_down: bool,
}

pub struct App {
    handle: Handle,
    page: Page,
    shot: Option<PathBuf>,
    frames: u32,
    shot_requested: bool,
    search: String,
    dict_word: String,
    dict_heard: String,
    dict_correction: bool,
    dict_error: String,
    dict_search: String,
    snip_trigger: String,
    snip_expansion: String,
    snip_error: String,
    note_selected: Option<u64>,
    capture_slot: Option<Slot>,
    shortcut_error: String,
    mics: Vec<String>,
    toast: Option<(String, Instant)>,
    pill_anim: Arc<Mutex<PillAnim>>,
    meter: f32,
    confirm_clear: bool,
    mark: Option<egui::TextureHandle>,
}

pub fn setup_look(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // (regular file, face index, bold file, bold face index) — the first
    // pair found on this system is used.
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, u32, &str, u32)] = &[
        ("/System/Library/Fonts/Avenir Next.ttc", 7, "/System/Library/Fonts/Avenir Next.ttc", 2),
        ("/System/Library/Fonts/SFNS.ttf", 0, "", 0),
    ];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, u32, &str, u32)] = &[
        ("C:\\Windows\\Fonts\\segoeui.ttf", 0, "C:\\Windows\\Fonts\\segoeuib.ttf", 0),
        ("C:\\Windows\\Fonts\\arial.ttf", 0, "C:\\Windows\\Fonts\\arialbd.ttf", 0),
    ];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let candidates: &[(&str, u32, &str, u32)] = &[
        ("/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf", 0, "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf", 0),
        ("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf", 0, "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf", 0),
        ("/usr/share/fonts/noto/NotoSans-Regular.ttf", 0, "/usr/share/fonts/noto/NotoSans-Bold.ttf", 0),
        ("/usr/share/fonts/google-noto/NotoSans-Regular.ttf", 0, "/usr/share/fonts/google-noto/NotoSans-Bold.ttf", 0),
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0, "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 0),
        ("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", 0, "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf", 0),
        ("/usr/share/fonts/TTF/DejaVuSans.ttf", 0, "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf", 0),
        ("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", 0, "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf", 0),
        ("/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf", 0, "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf", 0),
    ];
    for (path, index, bold_path, bold_index) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut data = egui::FontData::from_owned(bytes);
            data.index = *index;
            fonts.font_data.insert("ui".into(), Arc::new(data));
            fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "ui".into());
            if let Ok(bytes) = std::fs::read(bold_path) {
                let mut bold = egui::FontData::from_owned(bytes);
                bold.index = *bold_index;
                fonts.font_data.insert("ui-bold".into(), Arc::new(bold));
                let mut family = vec!["ui-bold".to_string()];
                family.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
                fonts.families.insert(egui::FontFamily::Name("bold".into()), family);
            }
            break;
        }
    }
    if !fonts.families.contains_key(&egui::FontFamily::Name("bold".into())) {
        let base = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
        fonts.families.insert(egui::FontFamily::Name("bold".into()), base);
    }
    ctx.set_fonts(fonts);
    apply_theme(ctx, false);
}

/// Paints the whole window with the light or the dark set of colors.
fn apply_theme(ctx: &egui::Context, dark: bool) {
    th::set_dark(dark);
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        style.visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        style.visuals.panel_fill = th::bg_tertiary();
        style.visuals.window_fill = th::bg();
        style.visuals.extreme_bg_color = th::card();
        style.visuals.override_text_color = Some(th::fg());
        style.visuals.selection.bg_fill = th::accent_soft();
        style.visuals.selection.stroke = Stroke::new(1.0, th::fg());
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, th::border());
        style.visuals.widgets.inactive.bg_fill = th::bg_tertiary();
        style.visuals.widgets.inactive.weak_bg_fill = th::bg_tertiary();
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, th::border());
        style.visuals.widgets.hovered.bg_fill = th::hover();
        style.visuals.widgets.hovered.weak_bg_fill = th::hover();
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, th::bg_secondary());
        style.visuals.widgets.active.bg_fill = th::bg_secondary();
        style.visuals.widgets.active.weak_bg_fill = th::bg_secondary();
        for w in [
            &mut style.visuals.widgets.noninteractive,
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
            &mut style.visuals.widgets.open,
        ] {
            w.corner_radius = egui::CornerRadius::same(8);
            w.fg_stroke.color = th::fg();
        }
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(egui::TextStyle::Heading, FontId::new(28.0, egui::FontFamily::Name("bold".into())));
    });
}

fn bold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("bold".into()))
}

fn shortcut_text(keys: &[u16]) -> String {
    if keys.is_empty() {
        return "—".into();
    }
    let mut sorted: Vec<u16> = keys.to_vec();
    let rank = |k: &u16| sys::key_rank(*k);
    sorted.sort_by_key(rank);
    sorted.iter().map(|k| sys::key_name(*k)).collect::<Vec<_>>().join(" + ")
}

/// Rules a custom shortcut must pass; returns the reason when it fails.
fn validate_shortcut(keys: &[u16], slot: Slot, s: &store::Settings) -> Result<(), String> {
    if keys.is_empty() {
        return Err("Pressione ao menos uma tecla.".into());
    }
    if keys.len() > MAX_SHORTCUT_KEYS {
        return Err("O atalho deve ter 3 teclas ou menos.".into());
    }
    let has_modifier = keys.iter().any(|k| sys::is_modifier(*k));
    let standalone_ok = slot == Slot::Cancel || keys.iter().all(|k| sys::standalone_key(*k));
    if !has_modifier && !standalone_ok {
        return Err(format!("O atalho precisa incluir uma tecla modificadora ({}).", sys::MODIFIER_NAMES));
    }
    let mut sorted = keys.to_vec();
    sorted.sort();
    if sys::BLOCKED_SHORTCUTS.iter().any(|b| *b == sorted.as_slice()) {
        return Err("Este atalho não é permitido.".into());
    }
    let others: [(Slot, &Vec<u16>); 4] = [
        (Slot::Ptt, &s.shortcut_ptt),
        (Slot::HandsFree, &s.shortcut_hands_free),
        (Slot::PasteLast, &s.shortcut_paste_last),
        (Slot::Cancel, &s.shortcut_cancel),
    ];
    for (other, combo) in others {
        let mut c = combo.clone();
        c.sort();
        if other != slot && c == sorted {
            return Err("Este atalho já está em uso.".into());
        }
    }
    Ok(())
}

fn has_letter_or_digit(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}

fn format_time(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

fn day_heading(ms: i64) -> String {
    use chrono::TimeZone;
    let today = store::local_day(store::now_ms());
    let day = store::local_day(ms);
    if day == today {
        "Hoje".into()
    } else if day == today - 1 {
        "Ontem".into()
    } else {
        const MONTHS: [&str; 12] = [
            "janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro",
            "novembro", "dezembro",
        ];
        use chrono::Datelike;
        chrono::Local
            .timestamp_millis_opt(ms)
            .single()
            .map(|d| format!("{} de {} de {}", d.day(), MONTHS[d.month0() as usize], d.year()))
            .unwrap_or_default()
    }
}

fn compact_number(n: u64) -> String {
    if n < 10_000 {
        let s = n.to_string();
        if s.len() > 3 { format!("{}.{}", &s[..s.len() - 3], &s[s.len() - 3..]) } else { s }
    } else if n < 1_000_000 {
        format!("{:.1} mil", n as f64 / 1000.0).replace('.', ",")
    } else {
        format!("{:.1} mi", n as f64 / 1_000_000.0).replace('.', ",")
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(th::card())
        .stroke(Stroke::new(1.0, th::border()))
        .corner_radius(12.0)
        .inner_margin(egui::Margin::same(16))
}

fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).color(th::bg()).size(14.0)).fill(th::fg()).corner_radius(8.0))
}

fn quiet_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(13.0)).fill(th::bg_tertiary()).corner_radius(8.0))
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).color(th::fg_muted()).size(13.0)
}

fn text_field(ui: &mut egui::Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(width)
            .margin(egui::Margin::symmetric(10, 7)),
    )
}

fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(Vec2::new(36.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(response.id, *on, 0.12);
    let fill = mix(th::toggle_off(), th::fg(), t);
    ui.painter().rect_filled(rect, 10.0, fill);
    let x = rect.left() + 10.0 + t * 16.0;
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), 7.5, mix(th::toggle_knob_off(), th::toggle_knob_on(), t));
    response
}

fn setting_row(ui: &mut egui::Ui, title: &str, hint: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(14.0));
            if !hint.is_empty() {
                ui.label(muted(hint));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
    ui.add_space(6.0);
}

impl App {
    pub fn new(handle: Handle, shot: Option<PathBuf>) -> Self {
        Self {
            handle,
            // A check can ask for a picture of another page.
            page: match std::env::var("VOXFOX_PAGE").unwrap_or_default().as_str() {
                "settings" => Page::Settings,
                "dictionary" => Page::Dictionary,
                "notes" => Page::Notes,
                _ => Page::Home,
            },
            shot,
            frames: 0,
            shot_requested: false,
            search: String::new(),
            dict_word: String::new(),
            dict_heard: String::new(),
            dict_correction: false,
            dict_error: String::new(),
            dict_search: String::new(),
            snip_trigger: String::new(),
            snip_expansion: String::new(),
            snip_error: String::new(),
            note_selected: None,
            capture_slot: None,
            shortcut_error: String::new(),
            mics: Vec::new(),
            toast: None,
            pill_anim: Arc::new(Mutex::new(PillAnim::default())),
            meter: 0.0,
            confirm_clear: false,
            mark: None,
        }
    }

    fn settings(&self) -> store::Settings {
        self.handle.store.lock().unwrap().data.settings.clone()
    }

    fn update_settings(&self, change: impl FnOnce(&mut store::Settings)) {
        {
            let mut st = self.handle.store.lock().unwrap();
            change(&mut st.data.settings);
            st.prune_history();
            st.save();
        }
        self.handle.send(Cmd::SettingsChanged);
    }

    fn toast(&mut self, text: &str) {
        self.toast = Some((text.to_string(), Instant::now()));
    }

    // ---- sidebar ------------------------------------------------------

    fn sidebar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter().clone();
        let mut y = rect.top() + TOP_STRIP;
        let left = rect.left() + SIDEBAR_PADDING;
        let width = rect.width() - 2.0 * SIDEBAR_PADDING;

        // App mark: the red fox from the icon (own artwork).
        let mark = Rect::from_min_size(Pos2::new(left + 6.0, y), Vec2::splat(24.0));
        let fox = self.mark.get_or_insert_with(|| {
            let size = 96;
            let image = egui::ColorImage::from_rgba_unmultiplied([size, size], &crate::icon::fox_rgba(size as u32));
            ui.ctx().load_texture("fox-mark", image, egui::TextureOptions::LINEAR)
        });
        painter.image(fox.id(), mark.expand(1.0), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        painter.text(Pos2::new(mark.right() + 10.0, mark.center().y), Align2::LEFT_CENTER, "VoxFox", bold(17.0), th::fg());
        y += 24.0 + 22.0;

        let items = [
            (Page::Home, "Início"),
            (Page::Dictionary, "Dicionário"),
            (Page::Snippets, "Atalhos de texto"),
            (Page::Style, "Estilo"),
            (Page::Notes, "Notas"),
        ];
        for (page, label) in items {
            let r = Rect::from_min_size(Pos2::new(left, y), Vec2::new(width, 36.0));
            self.nav_item(ui, r, page, label);
            y += 36.0 + 4.0;
        }

        // Bottom: divider, settings, quit.
        let bottom = rect.bottom() - SIDEBAR_PADDING;
        let quit = Rect::from_min_size(Pos2::new(left, bottom - 36.0), Vec2::new(width, 36.0));
        let settings = Rect::from_min_size(Pos2::new(left, bottom - 76.0), Vec2::new(width, 36.0));
        painter.hline(left..=left + width, settings.top() - 8.0, Stroke::new(1.0, th::bg_secondary()));
        self.nav_item(ui, settings, Page::Settings, "Ajustes");
        let resp = ui.interact(quit, ui.scope_id().with("quit"), Sense::click());
        if resp.hovered() {
            painter.rect_filled(quit, 8.0, th::hover());
        }
        painter.text(Pos2::new(quit.left() + 40.0, quit.center().y), Align2::LEFT_CENTER, "Sair", FontId::proportional(14.0), th::fg_muted());
        let c = Pos2::new(quit.left() + 20.0, quit.center().y);
        painter.circle_stroke(c, 6.0, Stroke::new(1.4, th::fg_muted()));
        painter.line_segment([Pos2::new(c.x, c.y - 8.0), Pos2::new(c.x, c.y - 2.0)], Stroke::new(1.4, th::fg_muted()));
        if resp.clicked() {
            crate::quit(0);
        }
    }

    fn nav_item(&mut self, ui: &mut egui::Ui, rect: Rect, page: Page, label: &str) {
        let resp = ui.interact(rect, ui.scope_id().with(("nav", label)), Sense::click());
        let active = self.page == page;
        let painter = ui.painter();
        if active {
            painter.rect_filled(rect, 8.0, th::bg_secondary());
        } else if resp.hovered() {
            painter.rect_filled(rect, 8.0, th::hover());
        }
        let color = if active { th::fg() } else { th::fg_soft() };
        let c = Pos2::new(rect.left() + 20.0, rect.center().y);
        let s = Stroke::new(1.5, color);
        match page {
            Page::Home => {
                painter.line(vec![c + Vec2::new(-7.0, 0.0), c + Vec2::new(0.0, -7.0), c + Vec2::new(7.0, 0.0)], s);
                painter.rect_stroke(Rect::from_center_size(c + Vec2::new(0.0, 3.5), Vec2::new(10.0, 7.0)), 1.0, s, StrokeKind::Middle);
            }
            Page::Dictionary => {
                painter.rect_stroke(Rect::from_center_size(c, Vec2::new(12.0, 14.0)), 2.0, s, StrokeKind::Middle);
                painter.line_segment([c + Vec2::new(-3.0, -3.0), c + Vec2::new(3.0, -3.0)], s);
                painter.line_segment([c + Vec2::new(-3.0, 1.0), c + Vec2::new(3.0, 1.0)], s);
            }
            Page::Snippets => {
                painter.line(vec![c + Vec2::new(-2.0, -6.0), c + Vec2::new(-7.0, 0.0), c + Vec2::new(-2.0, 6.0)], s);
                painter.line(vec![c + Vec2::new(2.0, -6.0), c + Vec2::new(7.0, 0.0), c + Vec2::new(2.0, 6.0)], s);
            }
            Page::Style => {
                painter.text(c, Align2::CENTER_CENTER, "Aa", bold(13.0), color);
            }
            Page::Notes => {
                painter.rect_stroke(Rect::from_center_size(c, Vec2::new(13.0, 13.0)), 2.0, s, StrokeKind::Middle);
                painter.line_segment([c + Vec2::new(-3.0, 3.0), c + Vec2::new(3.0, -3.0)], s);
            }
            Page::Settings => {
                painter.circle_stroke(c, 6.0, s);
                painter.circle_filled(c, 2.0, color);
            }
        }
        painter.text(
            Pos2::new(rect.left() + 40.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active { bold(14.0) } else { FontId::proportional(14.0) },
            color,
        );
        if resp.clicked() {
            self.page = page;
            self.capture_slot = None;
        }
    }

    // ---- home ---------------------------------------------------------

    fn home(&mut self, ui: &mut egui::Ui) {
        let settings = self.settings();
        let (stats, wpm, streak, saved) = {
            let st = self.handle.store.lock().unwrap();
            (st.data.stats.clone(), st.wpm(), st.visible_streak(), st.minutes_saved())
        };
        let ptt = shortcut_text(&settings.shortcut_ptt);
        let name = settings.user_name.trim().split_whitespace().next().unwrap_or("").to_string();
        let greeting = if stats.total_words >= 2000 || !name.is_empty() {
            if name.is_empty() { "Bem-vindo de volta!".to_string() } else { format!("Bem-vindo de volta, {name}") }
        } else {
            "Fale em vez de digitar".to_string()
        };
        ui.label(RichText::new(greeting).font(bold(28.0)));
        ui.label(muted(format!("Segure {ptt} em qualquer app, fale e solte: o texto aparece onde o cursor estiver.")));
        ui.add_space(12.0);

        // Stats row.
        ui.horizontal(|ui| {
            let w = ((ui.available_width() - 24.0) / 3.0).min(260.0);
            let saved_text = if saved >= 60.0 {
                format!("{}h {}min economizados", (saved / 60.0) as u64, (saved % 60.0) as u64)
            } else {
                format!("{} min economizados", saved.round() as u64)
            };
            let cards = [
                (compact_number(stats.total_words), "palavras ditadas".to_string(), saved_text),
                (wpm.to_string(), "palavras por minuto".to_string(), "nos ditados recentes".to_string()),
                (streak.to_string(), if streak == 1 { "dia seguido".to_string() } else { "dias seguidos".to_string() }, "de uso".to_string()),
            ];
            for (value, label, hint) in cards {
                card_frame().show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(w - 34.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new(value).font(bold(28.0)));
                        ui.label(RichText::new(label).size(14.0));
                        ui.label(muted(hint));
                    });
                });
            }
        });
        ui.add_space(8.0);
        self.setup_card(ui);
        self.dictate_card(ui);
        ui.add_space(8.0);
        self.position_card(ui);
        ui.add_space(12.0);

        // History.
        ui.horizontal(|ui| {
            ui.label(RichText::new("Histórico").font(bold(18.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                text_field(ui, &mut self.search, "Buscar nos ditados", 240.0);
            });
        });
        let history = self.handle.store.lock().unwrap().data.history.clone();
        let needle = self.search.to_lowercase();
        let rows: Vec<_> = history.iter().filter(|h| needle.is_empty() || h.text.to_lowercase().contains(&needle)).collect();
        if rows.is_empty() {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(if history.is_empty() { "Nenhum ditado ainda" } else { "Nada encontrado" }).font(bold(15.0)));
                    ui.label(muted(if history.is_empty() {
                        "Seus ditados aparecem aqui, guardados só neste computador."
                    } else {
                        "Tente outra palavra."
                    }));
                });
                ui.add_space(18.0);
            });
            return;
        }
        let mut last_day = i64::MIN;
        let mut delete: Option<u64> = None;
        let mut copied = false;
        for h in rows.iter().take(300) {
            let day = store::local_day(h.created_ms);
            if day != last_day {
                last_day = day;
                ui.add_space(6.0);
                ui.label(muted(day_heading(h.created_ms).to_uppercase()).size(12.0));
            }
            card_frame().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(muted(format_time(h.created_ms)));
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if quiet_button(ui, "Excluir").clicked() {
                            delete = Some(h.id);
                        }
                        if quiet_button(ui, "Copiar").clicked() {
                            ui.ctx().copy_text(h.text.clone());
                            copied = true;
                        }
                        ui.with_layout(Layout::left_to_right(Align::Min).with_main_wrap(true), |ui| {
                            ui.add(egui::Label::new(RichText::new(&h.text).size(14.0)).wrap());
                        });
                    });
                });
            });
        }
        if copied {
            self.toast("Texto copiado");
        }
        if let Some(id) = delete {
            let mut st = self.handle.store.lock().unwrap();
            st.data.history.retain(|h| h.id != id);
            st.save();
        }
    }

    fn setup_card(&mut self, ui: &mut egui::Ui) {
        let (model, tap_ok, ax_ok, downloading, download_error, mic) = {
            let sh = self.handle.shared.lock().unwrap();
            (sh.model.clone(), sh.tap_ok, sh.accessibility_ok, sh.download.is_some(), sh.download_error.clone(), sh.mic)
        };
        let model_ready = matches!(model, ModelState::Ready(_) | ModelState::Loading);
        let mic_ok = mic == sys::MicPermission::Granted;
        if model_ready && tap_ok && ax_ok && mic_ok {
            return;
        }
        egui::Frame::new()
            .fill(th::accent_bg())
            .stroke(Stroke::new(1.0, th::accent_soft()))
            .corner_radius(12.0)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Para começar").font(bold(16.0)).color(th::accent_deep()));
                ui.add_space(2.0);
                if !model_ready {
                    ui.horizontal(|ui| {
                        ui.label("Baixe o modelo de voz (gratuito, roda neste computador, sem internet depois).");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if downloading {
                                ui.label(muted("Baixando…"));
                            } else if primary_button(ui, "Escolher modelo").clicked() {
                                self.page = Page::Settings;
                            }
                        });
                    });
                    if let ModelState::Failed(e) = &model {
                        ui.label(RichText::new(e).color(DANGER).size(13.0));
                    }
                    if let Some(e) = download_error {
                        ui.label(RichText::new(e).color(DANGER).size(13.0));
                    }
                }
                if !mic_ok {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Permita o microfone para o app ouvir a sua voz.");
                            if mic == sys::MicPermission::Denied {
                                ui.label(muted("O microfone está bloqueado: ligue o VoxFox em Ajustes do Sistema → Privacidade e Segurança → Microfone."));
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if primary_button(ui, "Permitir microfone").clicked() {
                                if mic == sys::MicPermission::Denied {
                                    sys::open_privacy_pane("Privacy_Microphone");
                                } else {
                                    self.handle.send(Cmd::MicPrompt);
                                }
                            }
                        });
                    });
                }
                if !tap_ok || !ax_ok {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Permita Acessibilidade para o atalho funcionar em qualquer app e o texto ser colado sozinho.");
                            ui.label(muted("Ajustes do Sistema → Privacidade e Segurança → Acessibilidade. Sem isso, use o botão Ditar agora: o texto é copiado."));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if primary_button(ui, "Abrir Ajustes").clicked() {
                                sys::prompt_accessibility();
                                sys::open_privacy_pane("Privacy_Accessibility");
                            }
                        });
                    });
                }
            });
        ui.add_space(8.0);
    }

    /// Three buttons that put the status bar on the left, at the bottom or
    /// on the right of the screen (laid out right-to-left by the caller).
    fn position_buttons(&self, ui: &mut egui::Ui, current: &str) {
        for (id, name) in PILL_POSITIONS.iter().rev() {
            let chosen = current == *id;
            let text = RichText::new(*name).size(13.0).color(if chosen { th::bg() } else { th::fg() });
            let button = egui::Button::new(text).fill(if chosen { th::fg() } else { th::bg_tertiary() }).corner_radius(8.0).min_size(Vec2::new(0.0, 28.0));
            if ui.add(button).clicked() && !chosen {
                let id = id.to_string();
                self.update_settings(|s| s.pill_position = id);
            }
        }
    }

    fn theme_buttons(&self, ui: &mut egui::Ui, current: &str) {
        for (id, name) in THEMES.iter().rev() {
            let chosen = current == *id;
            let text = RichText::new(*name).size(13.0).color(if chosen { th::bg() } else { th::fg() });
            let button = egui::Button::new(text).fill(if chosen { th::fg() } else { th::bg_tertiary() }).corner_radius(8.0).min_size(Vec2::new(0.0, 28.0));
            if ui.add(button).clicked() && !chosen {
                let id = id.to_string();
                self.update_settings(|s| s.theme = id);
            }
        }
    }

    /// Whether the window should be dark now: the person's choice, or the
    /// computer's own appearance when the choice is "Automático".
    fn wants_dark(&self, ctx: &egui::Context) -> bool {
        // Checks can ask for one appearance; a picture taken for a check is
        // light unless asked otherwise, so pictures stay comparable.
        let asked = std::env::var("VOXFOX_THEME").unwrap_or_default();
        let choice = if !asked.is_empty() {
            asked
        } else if self.shot.is_some() {
            "light".to_string()
        } else {
            self.settings().theme
        };
        match choice.as_str() {
            "dark" => true,
            "light" => false,
            _ => ctx.system_theme() == Some(egui::Theme::Dark),
        }
    }

    /// The same choice on the first page, where it is easy to find.
    fn position_card(&mut self, ui: &mut egui::Ui) {
        let current = self.settings().pill_position;
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            setting_row(ui, "Onde fica a barra de status", "Clique em um lado, ou arraste a própria barra com o mouse até a lateral da tela.", |ui| {
                self.position_buttons(ui, &current);
            });
        });
    }

    fn dictate_card(&mut self, ui: &mut egui::Ui) {
        let (phase, level, notice) = {
            let sh = self.handle.shared.lock().unwrap();
            (sh.phase, sh.level, sh.notice.clone())
        };
        self.meter = LEVEL_KEEP * self.meter + (1.0 - LEVEL_KEEP) * if phase == Phase::Listening { level } else { 0.0 };
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let label = match phase {
                    Phase::Idle => "Ditar agora",
                    Phase::Listening => "Parar e transcrever",
                    Phase::Processing => "Transcrevendo…",
                };
                let button = egui::Button::new(RichText::new(label).color(th::bg()).size(14.0))
                    .fill(if phase == Phase::Listening { DANGER } else { th::fg() })
                    .corner_radius(8.0)
                    .min_size(Vec2::new(170.0, 36.0));
                if ui.add_enabled(phase != Phase::Processing, button).clicked() {
                    self.handle.send(Cmd::UiToggle);
                }
                if phase == Phase::Listening {
                    if quiet_button(ui, "Cancelar").clicked() {
                        self.handle.send(Cmd::UiCancel);
                    }
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(120.0, 30.0), Sense::hover());
                    draw_bars(ui.painter(), rect.center(), self.meter, ui.input(|i| i.time), th::fg(), 22.0, 6.0, false);
                    ui.ctx().request_repaint_after_secs(ANIMATION_SECS);
                }
                ui.vertical(|ui| match &notice {
                    Some(n) => {
                        let color = match n.kind {
                            NoticeKind::Error => DANGER,
                            NoticeKind::Success => SUCCESS,
                            _ => th::fg(),
                        };
                        ui.label(RichText::new(&n.title).color(color).font(bold(14.0)));
                        ui.label(muted(&n.body));
                    }
                    None => {
                        ui.label(RichText::new("Teste aqui, sem atalho").size(14.0));
                        ui.label(muted("Clique, fale e clique de novo. O texto vai para o histórico e para a área de transferência."));
                    }
                });
            });
        });
    }

    // ---- dictionary ---------------------------------------------------

    fn dictionary(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Dicionário").font(bold(28.0)));
        ui.label(muted("Ensine nomes, siglas e termos seus. Eles são escritos do jeito certo em todo ditado."));
        ui.add_space(10.0);
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if self.dict_correction {
                    text_field(ui, &mut self.dict_heard, "Como costuma sair errado", 220.0);
                    ui.label("→");
                }
                let hint = if self.dict_correction { "Escrita correta" } else { "Nova palavra ou expressão" };
                let resp = text_field(ui, &mut self.dict_word, hint, 260.0);
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if primary_button(ui, "Adicionar").clicked() || enter {
                    self.add_dictionary_entry();
                }
                ui.add_space(10.0);
                toggle(ui, &mut self.dict_correction);
                ui.label(muted("Corrigir um erro de escrita"));
            });
            ui.label(muted(format!("{}/{MAX_WORD_CHARS}", self.dict_word.chars().count())).size(12.0));
            if !self.dict_error.is_empty() {
                ui.label(RichText::new(&self.dict_error).color(DANGER).size(13.0));
            }
        });
        ui.add_space(8.0);
        let entries = self.handle.store.lock().unwrap().data.dictionary.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} {}", entries.len(), if entries.len() == 1 { "palavra" } else { "palavras" })).font(bold(16.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                text_field(ui, &mut self.dict_search, "Buscar", 200.0);
            });
        });
        let needle = self.dict_search.to_lowercase();
        let mut sorted: Vec<&DictionaryEntry> = entries
            .iter()
            .filter(|e| needle.is_empty() || e.word.to_lowercase().contains(&needle) || e.heard_as.to_lowercase().contains(&needle))
            .collect();
        sorted.sort_by_key(|e| e.word.to_lowercase());
        if sorted.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(muted("Nenhuma palavra ainda. Adicione a primeira acima.")));
            return;
        }
        let mut delete = None;
        for e in sorted {
            card_frame().inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if e.heard_as.is_empty() {
                        ui.label(RichText::new(&e.word).size(14.0));
                    } else {
                        ui.label(muted(&e.heard_as).size(14.0));
                        ui.label("→");
                        ui.label(RichText::new(&e.word).size(14.0));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if quiet_button(ui, "Excluir").clicked() {
                            delete = Some(e.id);
                        }
                    });
                });
            });
        }
        if let Some(id) = delete {
            let mut st = self.handle.store.lock().unwrap();
            st.data.dictionary.retain(|d| d.id != id);
            st.save();
        }
    }

    fn add_dictionary_entry(&mut self) {
        let word = self.dict_word.trim().to_string();
        let heard = if self.dict_correction { self.dict_heard.trim().to_string() } else { String::new() };
        self.dict_error.clear();
        if word.is_empty() || !has_letter_or_digit(&word) {
            self.dict_error = "A palavra não pode ficar vazia.".into();
            return;
        }
        if word.chars().count() > MAX_WORD_CHARS || heard.chars().count() > MAX_WORD_CHARS {
            self.dict_error = format!("Use até {MAX_WORD_CHARS} caracteres.");
            return;
        }
        if self.dict_correction && (heard.is_empty() || !has_letter_or_digit(&heard)) {
            self.dict_error = "Diga como a palavra costuma sair errado.".into();
            return;
        }
        let mut st = self.handle.store.lock().unwrap();
        let key = if heard.is_empty() { word.to_lowercase() } else { heard.to_lowercase() };
        let duplicate = st.data.dictionary.iter().any(|d| {
            let k = if d.heard_as.is_empty() { d.word.to_lowercase() } else { d.heard_as.to_lowercase() };
            k == key
        });
        if duplicate {
            self.dict_error = format!("“{}” já está no dicionário.", if heard.is_empty() { &word } else { &heard });
            return;
        }
        let id = st.next_id();
        st.data.dictionary.push(DictionaryEntry { id, word, heard_as: heard, created_ms: store::now_ms() });
        st.save();
        drop(st);
        self.dict_word.clear();
        self.dict_heard.clear();
    }

    // ---- snippets -----------------------------------------------------

    fn snippets(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Atalhos de texto").font(bold(28.0)));
        ui.label(muted("Diga uma frase curta e o app escreve o texto completo: e-mail, endereço, link, resposta pronta."));
        ui.add_space(10.0);
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(muted("Quando eu disser"));
                    text_field(ui, &mut self.snip_trigger, "ex.: meu e-mail", 240.0);
                    ui.label(muted(format!("{}/{MAX_WORD_CHARS}", self.snip_trigger.chars().count())).size(12.0));
                });
                ui.vertical(|ui| {
                    ui.label(muted("Escrever"));
                    ui.add(
                        egui::TextEdit::multiline(&mut self.snip_expansion)
                            .hint_text("ex.: voce@exemplo.com")
                            .desired_width(420.0)
                            .desired_rows(2)
                            .margin(egui::Margin::symmetric(10, 7)),
                    );
                    ui.label(muted(format!("{}/{MAX_EXPANSION_CHARS}", self.snip_expansion.chars().count())).size(12.0));
                });
                ui.vertical(|ui| {
                    ui.add_space(24.0);
                    if primary_button(ui, "Adicionar").clicked() {
                        self.add_snippet();
                    }
                });
            });
            if !self.snip_error.is_empty() {
                ui.label(RichText::new(&self.snip_error).color(DANGER).size(13.0));
            }
        });
        ui.add_space(8.0);
        let snippets = self.handle.store.lock().unwrap().data.snippets.clone();
        if snippets.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(muted("Nenhum atalho de texto ainda.")));
            return;
        }
        let mut delete = None;
        for s in &snippets {
            card_frame().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&s.trigger).font(bold(14.0)));
                    ui.label("→");
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if quiet_button(ui, "Excluir").clicked() {
                            delete = Some(s.id);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Min).with_main_wrap(true), |ui| {
                            ui.add(egui::Label::new(RichText::new(&s.expansion).size(14.0)).wrap());
                        });
                    });
                });
            });
        }
        if let Some(id) = delete {
            let mut st = self.handle.store.lock().unwrap();
            st.data.snippets.retain(|s| s.id != id);
            st.save();
        }
    }

    fn add_snippet(&mut self) {
        let trigger = self.snip_trigger.trim().to_string();
        let expansion = self.snip_expansion.trim().to_string();
        self.snip_error.clear();
        if trigger.is_empty() || !has_letter_or_digit(&trigger) {
            self.snip_error = "Escreva a frase que você vai dizer.".into();
            return;
        }
        if trigger.chars().count() > MAX_WORD_CHARS {
            self.snip_error = format!("A frase pode ter até {MAX_WORD_CHARS} caracteres.");
            return;
        }
        if expansion.is_empty() {
            self.snip_error = "Escreva o texto que deve aparecer.".into();
            return;
        }
        if expansion.chars().count() > MAX_EXPANSION_CHARS {
            self.snip_error = "Este texto é longo demais.".into();
            return;
        }
        let mut st = self.handle.store.lock().unwrap();
        if st.data.snippets.iter().any(|s| s.trigger.to_lowercase() == trigger.to_lowercase()) {
            self.snip_error = format!("O atalho “{trigger}” já existe.");
            return;
        }
        let similar = st
            .data
            .snippets
            .iter()
            .any(|s| crate::textproc::stripped(&s.trigger) == crate::textproc::stripped(&trigger));
        let id = st.next_id();
        st.data.snippets.push(Snippet { id, trigger: trigger.clone(), expansion, created_ms: store::now_ms() });
        st.save();
        drop(st);
        if similar {
            self.snip_error = format!("“{trigger}” foi adicionado, mas é parecido com outro atalho. Prefira frases bem diferentes.");
        }
        self.snip_trigger.clear();
        self.snip_expansion.clear();
    }

    // ---- style --------------------------------------------------------

    fn style(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Estilo").font(bold(28.0)));
        ui.label(muted("Escolha como o texto sai em cada tipo de app."));
        ui.add_space(10.0);
        let s = self.settings();
        let categories: [(&str, &str, &str, String); 4] = [
            ("personal", "Mensagens pessoais", "Mensagens, WhatsApp, Telegram, Messenger", s.style_personal.clone()),
            ("work", "Mensagens de trabalho", "Slack, Microsoft Teams", s.style_work.clone()),
            ("email", "E-mail", "Mail, Outlook, Superhuman", s.style_email.clone()),
            ("other", "Outros apps", "Todo o resto", s.style_other.clone()),
        ];
        for (id, title, apps, current) in categories {
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(250.0);
                        ui.label(RichText::new(title).font(bold(15.0)));
                        ui.label(muted(apps));
                    });
                    for (style_id, label, hint) in STYLES {
                        let selected = current == *style_id;
                        let text = RichText::new(*label).size(13.0).color(if selected { th::bg() } else { th::fg() });
                        let button = egui::Button::new(text)
                            .fill(if selected { th::fg() } else { th::bg_tertiary() })
                            .corner_radius(8.0)
                            .min_size(Vec2::new(110.0, 32.0));
                        if ui.add(button).on_hover_text(*hint).clicked() {
                            let value = style_id.to_string();
                            self.update_settings(|s| match id {
                                "personal" => s.style_personal = value,
                                "work" => s.style_work = value,
                                "email" => s.style_email = value,
                                _ => s.style_other = value,
                            });
                        }
                    }
                });
                let hint = STYLES.iter().find(|x| x.0 == current).map(|x| x.2).unwrap_or("");
                let sample = match current.as_str() {
                    "casual" => "Oi, tudo bem? Chego em dez minutos",
                    "very_casual" => "oi, tudo bem? chego em dez minutos",
                    "excited" => "Oi, tudo bem? Chego em dez minutos!",
                    _ => "Oi, tudo bem? Chego em dez minutos.",
                };
                ui.label(muted(format!("{hint} · “{sample}”")));
            });
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Limpeza automática").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut fillers = s.remove_fillers;
            setting_row(ui, "Tirar hesitações", "Remove “hum”, “ahn” e parecidos e ajusta a pontuação.", |ui| {
                if toggle(ui, &mut fillers).changed() {
                    self.update_settings(|s| s.remove_fillers = fillers);
                }
            });
            let mut commands = s.voice_commands;
            setting_row(ui, "Comandos de voz", "Diga “nova linha” ou “novo parágrafo” para quebrar o texto.", |ui| {
                if toggle(ui, &mut commands).changed() {
                    self.update_settings(|s| s.voice_commands = commands);
                }
            });
        });
    }

    // ---- notes --------------------------------------------------------

    fn notes(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Notas").font(bold(28.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, "Nova nota").clicked() {
                    let mut st = self.handle.store.lock().unwrap();
                    let id = st.next_id();
                    let now = store::now_ms();
                    st.data.notes.insert(0, Note { id, created_ms: now, updated_ms: now, text: String::new() });
                    st.save();
                    self.note_selected = Some(id);
                }
            });
        });
        ui.label(muted("Um bloco de rascunho. Clique no texto e dite com o atalho."));
        ui.add_space(10.0);
        let notes = self.handle.store.lock().unwrap().data.notes.clone();
        if notes.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(muted("Nenhuma nota ainda.")));
            return;
        }
        if self.note_selected.map(|id| !notes.iter().any(|n| n.id == id)).unwrap_or(true) {
            self.note_selected = notes.first().map(|n| n.id);
        }
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(250.0);
                for n in &notes {
                    let first = n.text.lines().next().unwrap_or("").trim();
                    let title: String = if first.is_empty() { "Nota sem título".into() } else { first.chars().take(30).collect() };
                    let selected = self.note_selected == Some(n.id);
                    let button = egui::Button::new(RichText::new(title).size(14.0))
                        .fill(if selected { th::bg_secondary() } else { th::card() })
                        .corner_radius(8.0)
                        .min_size(Vec2::new(250.0, 36.0));
                    if ui.add(button).clicked() {
                        self.note_selected = Some(n.id);
                    }
                }
            });
            ui.vertical(|ui| {
                let Some(id) = self.note_selected else { return };
                let Some(note) = notes.iter().find(|n| n.id == id) else { return };
                let mut text = note.text.clone();
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .hint_text("Escreva ou dite aqui…")
                            .frame(egui::Frame::NONE)
                            .desired_width(f32::INFINITY)
                            .desired_rows(((height - 140.0) / 20.0).max(6.0) as usize),
                    );
                    if resp.changed() {
                        let mut st = self.handle.store.lock().unwrap();
                        if let Some(n) = st.data.notes.iter_mut().find(|n| n.id == id) {
                            n.text = text.clone();
                            n.updated_ms = store::now_ms();
                        }
                        st.save();
                    }
                });
                ui.horizontal(|ui| {
                    if quiet_button(ui, "Copiar").clicked() {
                        ui.ctx().copy_text(text.clone());
                    }
                    if quiet_button(ui, "Excluir nota").clicked() {
                        let mut st = self.handle.store.lock().unwrap();
                        st.data.notes.retain(|n| n.id != id);
                        st.save();
                    }
                });
            });
        });
    }

    // ---- settings -----------------------------------------------------

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Ajustes").font(bold(28.0)));
        ui.add_space(10.0);
        let s = self.settings();
        let (model_state, download, download_error, tap_ok, ax_ok, mic, capturing, captured, live) = {
            let mut sh = self.handle.shared.lock().unwrap();
            let download = sh.download.as_ref().map(|d| {
                (d.model_id.clone(), d.progress.done.load(Ordering::Relaxed), d.progress.total.load(Ordering::Relaxed))
            });
            (
                sh.model.clone(),
                download,
                sh.download_error.clone(),
                sh.tap_ok,
                sh.accessibility_ok,
                sh.mic,
                sh.capturing,
                sh.captured.take(),
                sh.capture_live.clone(),
            )
        };

        // A finished shortcut capture.
        if let (Some(keys), Some(slot)) = (captured, self.capture_slot) {
            match validate_shortcut(&keys, slot, &s) {
                Ok(()) => {
                    self.shortcut_error.clear();
                    self.update_settings(|s| match slot {
                        Slot::Ptt => s.shortcut_ptt = keys,
                        Slot::HandsFree => s.shortcut_hands_free = keys,
                        Slot::PasteLast => s.shortcut_paste_last = keys,
                        Slot::Cancel => s.shortcut_cancel = keys,
                    });
                }
                Err(e) => self.shortcut_error = e,
            }
            self.capture_slot = None;
        }

        ui.label(RichText::new("Aparência").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            setting_row(ui, "Modo claro ou escuro", "Em Automático o app acompanha a aparência do computador.", |ui| {
                self.theme_buttons(ui, &s.theme);
            });
        });
        ui.add_space(14.0);

        ui.label(RichText::new("Atalhos").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let rows = [
                (Slot::Ptt, "Segurar para ditar", "Segure, fale e solte. Dois toques rápidos travam o modo mãos-livres.", s.shortcut_ptt.clone()),
                (Slot::HandsFree, "Modo mãos-livres", "Começa e trava o ditado; pressione de novo para terminar e colar.", s.shortcut_hands_free.clone()),
                (Slot::PasteLast, "Colar o último ditado", "", s.shortcut_paste_last.clone()),
                (Slot::Cancel, "Cancelar", "Descarta o ditado em andamento.", s.shortcut_cancel.clone()),
            ];
            for (slot, title, hint, keys) in rows {
                setting_row(ui, title, hint, |ui| {
                    let active = capturing && self.capture_slot == Some(slot);
                    if active {
                        if quiet_button(ui, "Cancelar").clicked() {
                            self.handle.send(Cmd::Capture(false));
                            self.capture_slot = None;
                        }
                        let text = if live.is_empty() { "Pressione as teclas…".to_string() } else { shortcut_text(&live) };
                        ui.label(RichText::new(text).color(th::accent_deep()).font(bold(14.0)));
                    } else {
                        if ui.add_enabled(tap_ok, egui::Button::new(RichText::new("Alterar").size(13.0)).fill(th::bg_tertiary()).corner_radius(8.0)).clicked() {
                            self.capture_slot = Some(slot);
                            self.shortcut_error.clear();
                            self.handle.send(Cmd::Capture(true));
                        }
                        egui::Frame::new()
                            .fill(th::bg_tertiary())
                            .stroke(Stroke::new(1.0, th::border()))
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| ui.label(RichText::new(shortcut_text(&keys)).font(bold(13.0))));
                    }
                });
            }
            if !self.shortcut_error.is_empty() {
                ui.label(RichText::new(&self.shortcut_error).color(DANGER).size(13.0));
            }
            if let Some(note) = sys::shortcut_note() {
                ui.label(muted(note));
            } else if !tap_ok && cfg!(target_os = "macos") {
                ui.label(muted("Os atalhos ficam ativos depois que você permitir Acessibilidade (veja Permissões abaixo)."));
            }
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Modelo de voz").font(bold(18.0)));
        ui.label(muted("A transcrição é gratuita e acontece neste computador. Você pode trocar de modelo quando quiser."));
        let models_dir = self.handle.store.lock().unwrap().models_dir();
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            for m in stt::MODELS {
                let installed = stt::model_installed(&models_dir, m);
                let current = s.model_id == m.id;
                setting_row(ui, &format!("{} · {} MB", m.label, m.size_mb), m.hint, |ui| {
                    if let Some((id, done, total)) = &download {
                        if id == m.id {
                            if quiet_button(ui, "Cancelar").clicked() {
                                self.handle.send(Cmd::CancelDownload);
                            }
                            let frac = if *total > 0 { *done as f32 / *total as f32 } else { 0.0 };
                            ui.add(egui::ProgressBar::new(frac).desired_width(160.0).text(format!("{:.0}%", frac * 100.0)));
                            ui.ctx().request_repaint_after_secs(0.2);
                            return;
                        }
                    }
                    if current && installed {
                        let text = match &model_state {
                            ModelState::Ready(_) => "Em uso",
                            ModelState::Loading => "Carregando…",
                            ModelState::Failed(_) => "Falhou ao carregar",
                            ModelState::Missing => "Em uso",
                        };
                        ui.label(RichText::new(text).color(SUCCESS).font(bold(13.0)));
                    } else if installed {
                        if quiet_button(ui, "Usar este").clicked() {
                            let id = m.id.to_string();
                            self.update_settings(|s| s.model_id = id);
                        }
                    } else if ui.add_enabled(download.is_none(), egui::Button::new(RichText::new("Baixar").color(th::bg()).size(13.0)).fill(th::fg()).corner_radius(8.0)).clicked() {
                        self.handle.send(Cmd::Download(m.id.to_string()));
                    }
                });
            }
            if let Some(e) = &download_error {
                ui.label(RichText::new(e).color(DANGER).size(13.0));
            }
            if let ModelState::Failed(e) = &model_state {
                ui.label(RichText::new(e).color(DANGER).size(13.0));
            }
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Idioma e microfone").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            setting_row(ui, "Idioma do ditado", "Com detecção automática o app reconhece o idioma de cada ditado.", |ui| {
                let current = if s.auto_detect_language { "auto".to_string() } else { s.languages.first().cloned().unwrap_or("pt".into()) };
                let label = if current == "auto" {
                    "Detectar automaticamente".to_string()
                } else {
                    LANGUAGES.iter().find(|l| l.0 == current).map(|l| l.1.to_string()).unwrap_or(current.clone())
                };
                egui::ComboBox::from_id_salt("language").selected_text(label).width(220.0).show_ui(ui, |ui| {
                    if ui.selectable_label(current == "auto", "Detectar automaticamente").clicked() {
                        self.update_settings(|s| s.auto_detect_language = true);
                    }
                    for (code, name) in LANGUAGES {
                        if ui.selectable_label(current == *code, *name).clicked() {
                            let code = code.to_string();
                            self.update_settings(|s| {
                                s.auto_detect_language = false;
                                s.languages = vec![code];
                            });
                        }
                    }
                });
            });
            setting_row(ui, "Microfone", "", |ui| {
                if self.mics.is_empty() {
                    self.mics = crate::audio::Recorder::input_device_names();
                }
                let label = if s.microphone.is_empty() { "Padrão do sistema".to_string() } else { s.microphone.clone() };
                egui::ComboBox::from_id_salt("mic").selected_text(label).width(220.0).show_ui(ui, |ui| {
                    if ui.selectable_label(s.microphone.is_empty(), "Padrão do sistema").clicked() {
                        self.update_settings(|s| s.microphone.clear());
                    }
                    for name in self.mics.clone() {
                        if ui.selectable_label(s.microphone == name, &name).clicked() {
                            self.update_settings(|s| s.microphone = name.clone());
                        }
                    }
                });
            });
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Sistema").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let mut sounds = s.sound_effects;
            setting_row(ui, "Sons do ditado", "Toca um som ao começar, travar, terminar e colar.", |ui| {
                if toggle(ui, &mut sounds).changed() {
                    self.update_settings(|s| s.sound_effects = sounds);
                    if sounds {
                        crate::audio::play_tone(crate::audio::Tone::Start, 1.0);
                    }
                }
            });
            let mut pill = s.show_pill;
            setting_row(ui, "Mostrar a barra de status sempre", "A pequena barra na parte de baixo da tela, mesmo sem ditar.", |ui| {
                if toggle(ui, &mut pill).changed() {
                    self.update_settings(|s| s.show_pill = pill);
                }
            });
            setting_row(ui, "Posição da barra de status", "Escolha um lado aqui, ou arraste a barra com o mouse até a lateral da tela.", |ui| {
                self.position_buttons(ui, &s.pill_position);
            });
            let mut keep = s.copy_to_clipboard;
            setting_row(ui, "Manter o texto na área de transferência", "Desligado, o que você tinha copiado antes volta depois de colar.", |ui| {
                if toggle(ui, &mut keep).changed() {
                    self.update_settings(|s| s.copy_to_clipboard = keep);
                }
            });
            setting_row(ui, "Seu nome", "Usado só na saudação da tela inicial.", |ui| {
                let mut name = s.user_name.clone();
                if text_field(ui, &mut name, "Nome", 200.0).changed() {
                    self.update_settings(|s| s.user_name = name);
                }
            });
        });

        ui.add_space(6.0);
        ui.label(RichText::new("Dados e privacidade").font(bold(18.0)));
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            setting_row(ui, "Histórico de ditados", "Tudo fica só neste computador. Nada é enviado para a internet.", |ui| {
                let current = if !s.save_history { 2 } else if s.history_retention_days == 1 { 1 } else { 0 };
                let labels = ["Guardar neste computador", "Apagar a cada 24 h", "Nunca guardar"];
                egui::ComboBox::from_id_salt("retention").selected_text(labels[current]).width(220.0).show_ui(ui, |ui| {
                    for (i, label) in labels.iter().enumerate() {
                        if ui.selectable_label(current == i, *label).clicked() {
                            self.update_settings(|s| match i {
                                0 => {
                                    s.save_history = true;
                                    s.history_retention_days = 0;
                                }
                                1 => {
                                    s.save_history = true;
                                    s.history_retention_days = 1;
                                }
                                _ => s.save_history = false,
                            });
                        }
                    }
                });
            });
            setting_row(ui, "Apagar todo o histórico", "Não dá para desfazer.", |ui| {
                if self.confirm_clear {
                    if quiet_button(ui, "Cancelar").clicked() {
                        self.confirm_clear = false;
                    }
                    if ui.add(egui::Button::new(RichText::new("Apagar mesmo").color(th::bg()).size(13.0)).fill(DANGER).corner_radius(8.0)).clicked() {
                        let mut st = self.handle.store.lock().unwrap();
                        st.data.history.clear();
                        st.save();
                        self.confirm_clear = false;
                    }
                } else if quiet_button(ui, "Apagar…").clicked() {
                    self.confirm_clear = true;
                }
            });
        });

        ui.add_space(6.0);
        if cfg!(target_os = "macos") {
            ui.label(RichText::new("Permissões").font(bold(18.0)));
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                let status = |ok: bool| if ok { RichText::new("Permitido").color(SUCCESS).font(bold(13.0)) } else { RichText::new("Pendente").color(DANGER).font(bold(13.0)) };
                setting_row(ui, "Acessibilidade", "Para o atalho funcionar em qualquer app e o texto ser colado onde está o cursor.", |ui| {
                    if !ax_ok && quiet_button(ui, "Abrir Ajustes").clicked() {
                        sys::prompt_accessibility();
                        sys::open_privacy_pane("Privacy_Accessibility");
                    }
                    ui.label(status(ax_ok && tap_ok));
                });
                setting_row(ui, "Microfone", "Para o app ouvir a sua voz. O áudio não sai deste computador.", |ui| {
                    let granted = mic == sys::MicPermission::Granted;
                    if !granted && quiet_button(ui, if mic == sys::MicPermission::Denied { "Abrir Ajustes" } else { "Permitir" }).clicked() {
                        if mic == sys::MicPermission::Denied {
                            sys::open_privacy_pane("Privacy_Microphone");
                        } else {
                            self.handle.send(Cmd::MicPrompt);
                        }
                    }
                    ui.label(status(granted));
                });
                ui.label(muted("Se a tecla fn abrir emojis ou trocar o teclado, vá em Ajustes do Sistema → Teclado e escolha “Pressione a tecla 🌐 para: Não fazer nada”."));
            });
        }
        ui.add_space(20.0);
    }

    // ---- frame --------------------------------------------------------

    fn draw(&mut self, ui: &mut egui::Ui) {
        let dark = self.wants_dark(ui.ctx());
        if dark != th::is_dark() {
            apply_theme(ui.ctx(), dark);
        }
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, th::bg_tertiary());
        let sidebar = Rect::from_min_max(full.min, Pos2::new(full.left() + SIDEBAR_WIDTH, full.bottom()));
        let content = Rect::from_min_max(Pos2::new(sidebar.right(), full.top() + 8.0), full.max - Vec2::new(8.0, 8.0));
        ui.painter().rect(content, 12.0, th::bg(), Stroke::new(1.0, th::border()), StrokeKind::Inside);
        self.sidebar(ui, sidebar);

        let inner = content.shrink2(Vec2::new(CONTENT_PADDING, 0.0));
        let inner = Rect::from_min_max(Pos2::new(inner.left(), inner.top() + 1.0), Pos2::new(inner.right(), inner.bottom() - 1.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), |ui| {
            ui.set_clip_rect(inner);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(TOP_STRIP - 16.0);
                let width = ui.available_width().min(980.0);
                ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(width);
                    match self.page {
                        Page::Home => self.home(ui),
                        Page::Dictionary => self.dictionary(ui),
                        Page::Snippets => self.snippets(ui),
                        Page::Style => self.style(ui),
                        Page::Notes => self.notes(ui),
                        Page::Settings => self.settings_page(ui),
                    }
                    ui.add_space(24.0);
                });
            });
        });

        if let Some((text, at)) = &self.toast {
            if at.elapsed().as_secs_f32() < 2.0 {
                let pos = Pos2::new(content.center().x, content.bottom() - 36.0);
                let galley = ui.painter().layout_no_wrap(text.clone(), FontId::proportional(13.0), th::bg());
                let rect = Rect::from_center_size(pos, galley.size() + Vec2::new(28.0, 16.0));
                ui.painter().rect_filled(rect, 16.0, th::fg());
                ui.painter().galley(rect.center() - galley.size() / 2.0, galley, th::bg());
                ui.ctx().request_repaint_after_secs(0.3);
            } else {
                self.toast = None;
            }
        }
    }

    fn show_pill(&self, ctx: &egui::Context) {
        let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) else { return };
        let dock = self.settings().pill_position;
        let expanded = self.handle.shared.lock().unwrap().notice.is_some();
        let (size, pos) = pill_window(&dock, expanded, monitor);
        let builder = egui::ViewportBuilder::default()
            .with_title(PILL_TITLE)
            .with_inner_size(size)
            .with_position(pos)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_resizable(false)
            .with_has_shadow(false)
            .with_taskbar(false)
            .with_active(false)
            .with_mouse_passthrough(true);
        let shared = self.handle.shared.clone();
        let store = self.handle.store.clone();
        let anim = self.pill_anim.clone();
        ctx.show_viewport_deferred(engine::pill_viewport_id(), builder, move |ui, _class| {
            draw_pill(ui, &shared, &store, &anim);
        });
    }
}

const PILL_TITLE: &str = "VoxFox — barra de status";

/// Pause between the pictures of a moving part. Without a pause, Windows keeps
/// serving the same window and the other one stands still until it stops.
const ANIMATION_SECS: f32 = if cfg!(target_os = "windows") { 0.025 } else { 0.0 };

/// Distance of the bar's docking point from the screen edge, as in the
/// original (18 at the sides, 23 at the bottom).
const DOCK_SIDE_INSET: f32 = 18.0;
const DOCK_BOTTOM_INSET: f32 = 23.0;

/// The edge whose docking point is nearest to where the bar was dropped.
fn nearest_dock(point: Pos2, monitor: Vec2) -> &'static str {
    let spots = [
        ("bottom", Pos2::new(monitor.x / 2.0, monitor.y - DOCK_BOTTOM_INSET)),
        ("left", Pos2::new(DOCK_SIDE_INSET, monitor.y / 2.0)),
        ("right", Pos2::new(monitor.x - DOCK_SIDE_INSET, monitor.y / 2.0)),
    ];
    let mut best = ("bottom", f32::INFINITY);
    for (name, spot) in spots {
        let d = spot.distance_sq(point);
        if d < best.1 {
            best = (name, d);
        }
    }
    best.0
}

/// Size and screen position of the pill's window.
fn pill_window(dock: &str, expanded: bool, monitor: Vec2) -> (Vec2, Pos2) {
    match dock {
        "left" | "right" => {
            let size = if expanded { PILL_WINDOW_SIDE } else { PILL_WINDOW_SIDE_COMPACT };
            let x = if dock == "left" { 0.0 } else { monitor.x - size.x };
            (size, Pos2::new(x, (monitor.y - size.y) / 2.0))
        }
        _ => {
            let size = if expanded { PILL_WINDOW } else { PILL_WINDOW_COMPACT };
            (size, Pos2::new((monitor.x - size.x) / 2.0, monitor.y - PILL_BOTTOM_GAP - size.y))
        }
    }
}

/// The dictation waveform: bars that bulge in the middle and follow the level.
/// `sideways` lays the bars along a vertical pill.
fn draw_bars(painter: &egui::Painter, center: Pos2, level: f32, time: f64, color: Color32, max_height: f32, gap: f32, sideways: bool) {
    let n = PILL_BARS as f32;
    for i in 0..PILL_BARS {
        let offset = i as f32 - (n - 1.0) / 2.0;
        // Height scale per bar: max(0, 1 - distance² / 48).
        let bulge = (1.0 - offset * offset / 48.0).max(0.0);
        // Idle wave: each bar is 0.1 s behind its neighbour on a 1 s loop.
        let phase = ((time as f32 - 0.1 * i as f32).rem_euclid(1.0)) * std::f32::consts::TAU;
        let wave = 1.0 + 0.25 * (0.5 + 0.5 * phase.sin());
        let h = (3.0 + level * max_height * bulge * wave).min(max_height + 3.0);
        let (a, b) = if sideways {
            let y = center.y + offset * gap;
            (Pos2::new(center.x - h / 2.0, y), Pos2::new(center.x + h / 2.0, y))
        } else {
            let x = center.x + offset * gap;
            (Pos2::new(x, center.y - h / 2.0), Pos2::new(x, center.y + h / 2.0))
        };
        painter.line_segment([a, b], Stroke::new(PILL_BAR_WIDTH, color));
    }
}

fn draw_pill(ui: &mut egui::Ui, shared: &Arc<Mutex<engine::Shared>>, store: &Arc<Mutex<store::Store>>, anim: &Arc<Mutex<PillAnim>>) {
    #[cfg(target_os = "windows")]
    sys::make_frameless(PILL_TITLE);
    let ctx = ui.ctx().clone();
    let (phase, locked, level, notice) = {
        let sh = shared.lock().unwrap();
        (sh.phase, sh.locked, sh.level, sh.notice.clone())
    };
    let (show_resting, dock) = {
        let st = store.lock().unwrap();
        (st.data.settings.show_pill, st.data.settings.pill_position.clone())
    };
    let side = dock == "left" || dock == "right";
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    let cursor = sys::cursor_position(ctx.pixels_per_point()).map(|(x, y)| Pos2::new(x, y));
    let dragging = anim.lock().unwrap().drag_grab.is_some();
    // The window follows the pill: it resizes itself, so this also works
    // while the main window is tucked away.
    if let (Some(monitor), false) = (monitor, dragging) {
        let want = pill_window(&dock, notice.is_some(), monitor);
        let mut a = anim.lock().unwrap();
        if a.window != Some(want) {
            a.window = Some(want);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(want.0));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(want.1));
        }
    }
    let rect = ui.max_rect();
    // Dragging: the bar follows the pointer and, when let go, docks at the
    // nearest of the three spots (bottom, left, right), like the original.
    if let (Some(monitor), Some(cursor)) = (monitor, cursor) {
        let mut a = anim.lock().unwrap();
        let corner = a.window.map(|w| w.1).unwrap_or(Pos2::ZERO);
        let button_down = sys::mouse_button_down();
        let pressed_now = button_down && !a.button_was_down;
        a.button_was_down = button_down;
        if let Some(grab) = a.drag_grab {
            if button_down {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(cursor - grab));
            } else {
                a.drag_grab = None;
                a.window = None;
                let edge = nearest_dock(cursor, monitor);
                let mut st = store.lock().unwrap();
                if st.data.settings.pill_position != edge {
                    st.data.settings.pill_position = edge.to_string();
                    st.save();
                }
            }
            ctx.request_repaint();
        } else {
            let can_drag = phase == Phase::Idle && notice.is_none() && show_resting;
            // Only the bar itself (plus a small margin) can be grabbed.
            let reach = 6.0 + PILL_PTT.y / 2.0;
            let resting = match dock.as_str() {
                "left" => Rect::from_center_size(Pos2::new(rect.left() + reach, rect.center().y), Vec2::new(PILL_REST.y, PILL_REST.x)),
                "right" => Rect::from_center_size(Pos2::new(rect.right() - reach, rect.center().y), Vec2::new(PILL_REST.y, PILL_REST.x)),
                _ => Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - reach), PILL_REST),
            };
            let on_bar = can_drag && resting.expand(10.0).translate(corner.to_vec2()).contains(cursor);
            if on_bar != a.takes_clicks {
                a.takes_clicks = on_bar;
                ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(!on_bar));
            }
            if on_bar {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
                if pressed_now {
                    a.drag_grab = Some(cursor - corner);
                }
                ctx.request_repaint_after_secs(0.03);
            } else if can_drag {
                // Look again soon: the pointer may come to the bar.
                ctx.request_repaint_after_secs(0.12);
            }
        }
    }
    let dragging = anim.lock().unwrap().drag_grab.is_some();
    let painter = ui.painter().clone();
    // (length along the screen edge, thickness away from it)
    let target = match (phase, locked) {
        (Phase::Idle, _) => PILL_REST,
        (Phase::Listening, false) => PILL_PTT,
        (Phase::Listening, true) => PILL_LOCKED,
        (Phase::Processing, _) => {
            if side { Vec2::new(PILL_PROCESSING_SIDE, PILL_PROCESSING.y) } else { PILL_PROCESSING }
        }
    };
    let length = ctx.animate_value_with_time(egui::Id::unique("pill-w"), target.x, PILL_TRANSITION_SECS);
    let thick = ctx.animate_value_with_time(egui::Id::unique("pill-h"), target.y, PILL_TRANSITION_SECS);
    let inset = 6.0 + PILL_PTT.y / 2.0;
    let (center, size) = match dock.as_str() {
        "left" => (Pos2::new(rect.left() + inset, rect.center().y), Vec2::new(thick, length)),
        "right" => (Pos2::new(rect.right() - inset, rect.center().y), Vec2::new(thick, length)),
        _ => (Pos2::new(rect.center().x, rect.bottom() - inset), Vec2::new(length, thick)),
    };
    let pill = Rect::from_center_size(center, size);
    let smooth = {
        let mut a = anim.lock().unwrap();
        a.level = LEVEL_KEEP * a.level + (1.0 - LEVEL_KEEP) * if phase == Phase::Listening { level } else { 0.0 };
        a.last = Some(Instant::now());
        a.level
    };
    let time = ctx.input(|i| i.time);
    let round = thick / 2.0;
    match phase {
        Phase::Idle => {
            if dragging {
                // Easier to see and hold while it is being moved.
                let held = pill.expand2(if side { Vec2::new(3.0, 8.0) } else { Vec2::new(8.0, 3.0) });
                painter.rect(held, 7.0, Color32::from_black_alpha(220), Stroke::new(1.0, Color32::from_white_alpha(200)), StrokeKind::Inside);
            } else if show_resting || notice.is_some() {
                painter.rect(pill, 6.0, Color32::from_black_alpha(128), Stroke::new(1.0, Color32::from_white_alpha(128)), StrokeKind::Inside);
            }
        }
        Phase::Listening => {
            painter.rect_filled(pill, round, Color32::BLACK);
            painter.rect_stroke(pill, round, Stroke::new(1.0, Color32::from_white_alpha(60)), StrokeKind::Inside);
            draw_bars(&painter, pill.center(), smooth, time, Color32::WHITE, 16.0, 4.5, side);
            if locked {
                // Cancel (x) at one end, stop (square) at the other.
                let (first, last) = if side {
                    (Pos2::new(pill.center().x, pill.top() + 14.0), Pos2::new(pill.center().x, pill.bottom() - 14.0))
                } else {
                    (Pos2::new(pill.left() + 14.0, pill.center().y), Pos2::new(pill.right() - 14.0, pill.center().y))
                };
                let s = Stroke::new(1.4, Color32::from_white_alpha(180));
                painter.line_segment([first + Vec2::new(-3.5, -3.5), first + Vec2::new(3.5, 3.5)], s);
                painter.line_segment([first + Vec2::new(-3.5, 3.5), first + Vec2::new(3.5, -3.5)], s);
                painter.circle_filled(last, 8.0, DANGER);
                painter.rect_filled(Rect::from_center_size(last, Vec2::splat(6.0)), 1.5, Color32::WHITE);
            }
        }
        Phase::Processing => {
            painter.rect_filled(pill, round, Color32::BLACK);
            painter.rect_stroke(pill, round, Stroke::new(1.0, Color32::from_white_alpha(60)), StrokeKind::Inside);
            for i in 0..3 {
                let t = ((time as f32 * 1.6 - i as f32 * 0.2).rem_euclid(1.0) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                let dot = if side {
                    Pos2::new(pill.center().x, pill.center().y + (i as f32 - 1.0) * 9.0)
                } else {
                    Pos2::new(pill.left() + 20.0 + i as f32 * 8.0, pill.center().y)
                };
                painter.circle_filled(dot, 2.2, Color32::from_white_alpha((90.0 + 165.0 * t) as u8));
            }
            if !side {
                painter.text(Pos2::new(pill.left() + 48.0, pill.center().y), Align2::LEFT_CENTER, "Transcrevendo", FontId::proportional(12.0), Color32::WHITE);
            }
        }
    }
    if let Some(n) = &notice {
        let width = 340.0;
        let title = painter.layout(n.title.clone(), bold(13.0), Color32::WHITE, width - 38.0);
        let body = painter.layout(n.body.clone(), FontId::proportional(12.0), Color32::from_white_alpha(200), width - 38.0);
        let height = title.size().y + body.size().y + 22.0;
        let origin = match dock.as_str() {
            "left" => Pos2::new(rect.left() + 2.0 * inset + 4.0, rect.center().y - height / 2.0),
            "right" => Pos2::new(rect.right() - 2.0 * inset - 4.0 - width, rect.center().y - height / 2.0),
            _ => Pos2::new(rect.center().x - width / 2.0, rect.bottom() - 2.0 * inset - 4.0 - height),
        };
        let card = Rect::from_min_size(origin, Vec2::new(width, height));
        painter.rect(card, 12.0, Color32::from_rgb(0x1a, 0x1a, 0x1a), Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside);
        let dot = match n.kind {
            NoticeKind::Error => DANGER,
            NoticeKind::Warning => WARNING,
            NoticeKind::Success => SUCCESS,
            NoticeKind::Info => Color32::WHITE,
        };
        painter.circle_filled(Pos2::new(card.left() + 14.0, card.top() + 18.0), 3.0, dot);
        let ty = title.size().y;
        painter.galley(Pos2::new(card.left() + 24.0, card.top() + 9.0), title, Color32::WHITE);
        painter.galley(Pos2::new(card.left() + 24.0, card.top() + 11.0 + ty), body, Color32::WHITE);
    }
    if phase != Phase::Idle {
        ctx.request_repaint_after_secs(ANIMATION_SECS);
    } else if notice.is_some() {
        ctx.request_repaint_after_secs(0.5);
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.draw(ui);
        self.frames += 1;
        if let Some(path) = self.shot.clone() {
            if self.frames >= 120 && !self.shot_requested {
                self.shot_requested = true;
                let ctx2 = ctx.clone();
                ctx.request_screenshot(move |image| {
                    crate::save_png(&path, &image);
                    let _ = &ctx2;
                    crate::quit(0);
                });
            }
            ctx.request_repaint();
            return;
        }
        self.show_pill(&ctx);
        // Closing the window only tucks it away: dictation keeps working.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if self.handle.shared.lock().unwrap().phase != Phase::Idle {
            ctx.request_repaint_after_secs(0.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_docks_at_the_nearest_spot() {
        let screen = Vec2::new(1512.0, 982.0);
        assert_eq!(nearest_dock(Pos2::new(756.0, 900.0), screen), "bottom");
        assert_eq!(nearest_dock(Pos2::new(40.0, 480.0), screen), "left");
        assert_eq!(nearest_dock(Pos2::new(1480.0, 500.0), screen), "right");
        assert_eq!(nearest_dock(Pos2::new(300.0, 200.0), screen), "left");
        assert_eq!(nearest_dock(Pos2::new(1200.0, 200.0), screen), "right");
    }
}

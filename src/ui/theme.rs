//! Colours, fonts, sizes, corners: every value the screens use.
use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin, RichText, Shadow, Stroke, TextStyle, Vec2, epaint::text::VariationCoords, vec2};

// Text sizes in 96-dpi pixels.
pub const TITLE: f32 = 17.0;
pub const BODY: f32 = 16.0;
pub const BUTTON: f32 = 15.0;
pub const NOTE: f32 = 14.5;
pub const SUB: f32 = 13.5;

pub const RADIUS: u8 = 10;
const RADIUS_SMALL: u8 = 6;

/// Buttons in the lists share one width, so they line up.
pub const ACT_W: f32 = 134.0;
pub const ACT_WIDE: f32 = 148.0;
pub const ACT_H: f32 = 32.0;
pub const TOP_H: f32 = 62.0;
/// Widest the lists get.
pub const LIST_W: f32 = 680.0;
/// In a wide window the lists take this share of it, up to `WIDEN` times their usual width.
pub const SHARE: f32 = 0.62;
pub const WIDEN: f32 = 1.3;
/// From this window size on everything grows with the window, up to `GROW` times.
pub const GROW_FROM: Vec2 = vec2(1100.0, 720.0);
pub const GROW: f32 = 1.8;
/// Limit gauges: ring radius and thickness, width of one with its text, and the share from
/// which one counts as nearly full.
pub const DIAL: f32 = 11.5;
pub const DIAL_LINE: f32 = 4.0;
pub const DIAL_W: f32 = 104.0;
pub use crate::core::usage::NEARLY_FULL;
/// Free space left and right of the content; a hovered row's background reaches into it.
pub const SIDE: f32 = 36.0;
pub const BLEED: f32 = 16.0;
/// Below this window width the lists use their tighter measures.
pub const NARROW: f32 = 760.0;
/// Seconds a hover colour takes to appear.
pub const FADE: f32 = 0.12;

pub struct Pal {
    pub bg: Color32,
    /// Menus, dialogs, messages.
    pub float: Color32,
    /// Background of the row under the pointer.
    pub hover: Color32,
    /// Account buttons, text fields.
    pub field: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub blue: Color32,
    pub green: Color32,
    pub red: Color32,
    /// Status dots.
    pub ok: Color32,
    pub late: Color32,
    /// How much of its own colour a button's background takes.
    pub tint: f32,
    shadow: u8,
    pub veil: u8,
}

const fn c(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

static LIGHT: Pal = Pal {
    bg: c(0xFAF9FA),
    float: c(0xFFFFFF),
    hover: c(0xF2F0F2),
    field: c(0xECEAED),
    line: c(0xDFDCE0),
    text: c(0x29262B),
    muted: c(0x6C6770),
    accent: c(0x0E5A41),
    blue: c(0x2459AD),
    green: c(0x1A6847),
    red: c(0xAE2B3B),
    ok: c(0x3FA67A),
    late: c(0xD6A02B),
    tint: 0.10,
    shadow: 22,
    veil: 24,
};
static DARK: Pal = Pal {
    bg: c(0x000000),
    float: c(0x151515),
    hover: c(0x111111),
    field: c(0x1C1C1C),
    line: c(0x2C2C2C),
    text: c(0xEDEDED),
    muted: c(0x9E9E9E),
    accent: c(0xC6F545),
    blue: c(0x9FC2FA),
    green: c(0x8AD3B0),
    red: c(0xF3A3AA),
    ok: c(0x5FBF95),
    late: c(0xDDB04E),
    tint: 0.17,
    shadow: 70,
    veil: 90,
};

/// The mark, in its 64 x 64 drawing.
pub const LOGO_TILE: Color32 = c(0xC6F545);
pub const LOGO_INK: [Color32; 2] = [c(0x12241B), c(0x0E5A41)];

pub fn pal(dark: bool) -> &'static Pal {
    if dark { &DARK } else { &LIGHT }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Weight {
    Regular,
    Medium,
    Bold,
}

const MEDIUM: &str = "medium";
const BOLD: &str = "bold";

pub fn font(size: f32, w: Weight) -> FontId {
    let family = match w {
        Weight::Regular => FontFamily::Proportional,
        Weight::Medium => FontFamily::Name(MEDIUM.into()),
        Weight::Bold => FontFamily::Name(BOLD.into()),
    };
    FontId::new(size, family)
}
pub fn title(s: impl Into<String>) -> RichText {
    RichText::new(s).font(font(TITLE, Weight::Medium))
}
pub fn sub(s: impl Into<String>) -> RichText {
    RichText::new(s).size(SUB)
}

/// "#RRGGBB"
pub fn hex_color(hex: &str) -> Color32 {
    Color32::from_hex(hex).unwrap_or(DARK.muted)
}

/// DM Sans; Windows' own fonts for characters it lacks.
fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    let mut chain = Vec::new();
    let dir = crate::core::paths::env_dir("SystemRoot").map(|d| d.join("Fonts"));
    for (name, file) in [("segoe", "segoeui.ttf"), ("symbol", "seguisym.ttf")] {
        if let Some(b) = dir.as_ref().and_then(|d| std::fs::read(d.join(file)).ok()) {
            f.font_data.insert(name.into(), Arc::new(FontData::from_owned(b)));
            chain.push(name.to_string());
        }
    }
    chain.extend(f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    let bytes: &[u8] = include_bytes!("../../res/font/DMSans.ttf");
    for (name, family, weight) in [
        ("dm", FontFamily::Proportional, 400.0),
        ("dm-medium", FontFamily::Name(MEDIUM.into()), 500.0),
        ("dm-bold", FontFamily::Name(BOLD.into()), 700.0),
    ] {
        // One file holds every weight; "opsz" 14 is its cut for text of about this size.
        let coords = VariationCoords::new([(b"wght", weight), (b"opsz", 14.0)]);
        let data = FontData::from_static(bytes).tweak(FontTweak { coords, ..Default::default() });
        f.font_data.insert(name.into(), Arc::new(data));
        f.families.insert(family, [name.to_string()].into_iter().chain(chain.iter().cloned()).collect());
    }
    f
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::ThemePreference::System);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |s| style(s, pal(theme == egui::Theme::Dark)));
    }
}

fn style(s: &mut egui::Style, p: &Pal) {
    s.text_styles = [
        (TextStyle::Heading, font(TITLE, Weight::Medium)),
        (TextStyle::Body, FontId::proportional(BUTTON)),
        (TextStyle::Button, FontId::proportional(BUTTON)),
        (TextStyle::Small, FontId::proportional(SUB)),
        (TextStyle::Monospace, FontId::monospace(SUB)),
    ]
    .into();
    s.animation_time = FADE;
    s.interaction.selectable_labels = false;
    s.spacing.item_spacing = vec2(10.0, 10.0);
    s.spacing.button_padding = vec2(14.0, 6.0);
    s.spacing.interact_size.y = 34.0;
    s.spacing.icon_width = 18.0;
    s.spacing.menu_margin = Margin::same(6);
    let v = &mut s.visuals;
    v.override_text_color = Some(p.text);
    v.weak_text_color = Some(p.muted);
    v.panel_fill = p.bg;
    v.window_fill = p.float;
    v.window_stroke = Stroke::NONE;
    v.window_corner_radius = CornerRadius::same(RADIUS);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    let shadow = Shadow { offset: [0, 4], blur: 20, spread: 0, color: Color32::from_black_alpha(p.shadow) };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.extreme_bg_color = p.field;
    v.selection.bg_fill = p.accent.gamma_multiply(0.30);
    v.selection.stroke = Stroke::new(1.0, p.muted);
    let press = p.text.gamma_multiply(0.07);
    let w = &mut v.widgets;
    for (x, fill) in [
        (&mut w.noninteractive, Color32::TRANSPARENT),
        (&mut w.inactive, Color32::TRANSPARENT),
        (&mut w.hovered, press),
        (&mut w.active, press),
        (&mut w.open, press),
    ] {
        x.weak_bg_fill = fill;
        x.bg_fill = p.field; // checkboxes
        x.bg_stroke = Stroke::NONE;
        x.fg_stroke = Stroke::new(1.5, p.text);
        x.corner_radius = CornerRadius::same(RADIUS_SMALL);
        x.expansion = 0.0;
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    // Outline of checkboxes; menu entries drop it again.
    w.inactive.bg_stroke = Stroke::new(1.0, p.muted.gamma_multiply(0.6));
    w.hovered.bg_stroke = Stroke::new(1.0, p.muted);
    // Keyboard focus is drawn with these.
    w.active.bg_stroke = Stroke::new(1.0, p.muted);
}

/// Entries of a pop-up menu: roomy, coloured only under the pointer.
pub fn menu_style(s: &mut egui::Style) {
    s.spacing.button_padding = vec2(12.0, 8.0);
    s.spacing.item_spacing = vec2(8.0, 0.0);
    s.spacing.interact_size.y = 36.0;
    let w = &mut s.visuals.widgets;
    for x in [&mut w.inactive, &mut w.hovered, &mut w.open] {
        x.bg_stroke = Stroke::NONE;
    }
}

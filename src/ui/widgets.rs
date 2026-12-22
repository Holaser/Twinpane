//! Small drawing helpers shared by the screens. Rows and buttons are painted at exact places,
//! so that everything lines up from one row to the next.
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, Galley, Label, Layout, Modal, Painter, Popup, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui,
    UiBuilder, WidgetInfo, WidgetText, epaint, pos2, vec2,
};

use super::theme::{self, ACT_H, ACT_W, BLEED, BODY, BUTTON, FADE, NARROW, Pal, RADIUS, SIDE, SUB, TITLE, Weight, pal};
use crate::core::time::{MONTHS, local, now_ms};
use crate::core::transfer::limits::{AccountLimit, describe_limit};

pub const LEFT: Align2 = Align2::LEFT_CENTER;
pub const RIGHT: Align2 = Align2::RIGHT_CENTER;
pub const MID: Align2 = Align2::CENTER_CENTER;

/// What a list button does; each has its own colour and sign.
#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Send,
    Update,
    Overwrite,
    Add,
    Remove,
}

pub struct Pen {
    p: Painter,
    pub c: &'static Pal,
}

pub fn pen(ui: &Ui) -> Pen {
    Pen { p: ui.painter().clone(), c: pal(ui.visuals().dark_mode) }
}

impl Pen {
    /// One line that ends in "…" when it is wider than `max`.
    fn galley(&self, s: &str, size: f32, w: Weight, col: Color32, max: f32) -> Arc<Galley> {
        let mut job = epaint::text::LayoutJob::simple_singleline(s.into(), theme::font(size, w), col);
        job.wrap = epaint::text::TextWrapping::truncate_at_width(max.max(1.0));
        self.p.layout_job(job)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn put(&self, at: Pos2, a: Align2, s: &str, size: f32, w: Weight, col: Color32, max: f32) -> Rect {
        let g = self.galley(s, size, w, col, max);
        let r = a.anchor_size(at, g.size());
        self.p.galley(r.min, g, col);
        r
    }
    pub fn width(&self, s: &str, size: f32, w: Weight) -> f32 {
        self.galley(s, size, w, self.c.text, f32::INFINITY).size().x
    }
    pub fn title(&self, at: Pos2, s: &str, max: f32) -> Rect {
        self.put(at, LEFT, s, BODY, Weight::Regular, self.c.text, max)
    }
    pub fn sub(&self, at: Pos2, a: Align2, s: &str, max: f32) -> Rect {
        self.put(at, a, s, SUB, Weight::Regular, self.c.muted, max)
    }
    /// Dot and a short text.
    pub fn state(&self, at: Pos2, dot: Color32, s: &str, max: f32) -> Rect {
        self.p.circle_filled(at + vec2(3.5, 0.5), 3.5, dot);
        self.sub(at + vec2(13.0, 0.0), LEFT, s, max - 13.0)
    }
    pub fn circle(&self, at: Pos2, r: f32, col: Color32) {
        self.p.circle_filled(at, r, col);
    }
    pub fn ring(&self, at: Pos2, r: f32, s: Stroke) {
        self.p.circle_stroke(at, r, s);
    }
    /// A ring filled clockwise from the top, up to `percent`.
    pub fn dial(&self, at: Pos2, percent: f32, col: Color32) {
        // egui puts a circle's line outside its radius, but an arc's on it.
        let whole = |col| self.ring(at, theme::DIAL - theme::DIAL_LINE / 2.0, Stroke::new(theme::DIAL_LINE, col));
        whole(self.c.line);
        let share = (percent / 100.0).clamp(0.0, 1.0);
        if share >= 1.0 {
            whole(col);
        } else if share > 0.0 {
            let point = |i: i32| at + egui::Vec2::angled((-90.0 + 360.0 * share * i as f32 / 48.0).to_radians()) * theme::DIAL;
            self.p.line((0..=48).map(point).collect(), Stroke::new(theme::DIAL_LINE, col));
            for end in [point(0), point(48)] {
                self.circle(end, theme::DIAL_LINE / 2.0, col);
            }
        }
    }
    pub fn fill(&self, r: Rect, col: Color32) {
        self.p.rect_filled(r, RADIUS, col);
    }
    pub fn rule(&self, from: Pos2, to_x: f32) {
        self.p.line_segment([from, pos2(to_x, from.y)], Stroke::new(1.0, self.c.line));
    }
    pub fn bar(&self, r: Rect, col: Color32) {
        self.p.rect_filled(r, 1.0, col);
    }
    pub fn chevron(&self, at: Pos2, up: bool) {
        let d = if up { -2.0 } else { 2.0 };
        self.p.line(vec![at + vec2(-4.0, -d), at + vec2(0.0, d), at + vec2(4.0, -d)], Stroke::new(1.5, self.c.muted));
    }
    pub fn arrow(&self, at: Pos2, half: f32, s: Stroke) {
        let b = at + vec2(half, 0.0);
        self.p.line_segment([at - vec2(half, 0.0), b], s);
        self.p.line(vec![b - vec2(4.5, 4.5), b, b - vec2(4.5, -4.5)], s);
    }
    /// ⇄
    pub fn swap(&self, at: Pos2, s: Stroke) {
        for (dy, d) in [(-3.5, 1.0), (3.5, -1.0)] {
            let (a, b) = (at + vec2(-8.0 * d, dy), at + vec2(8.0 * d, dy));
            self.p.line_segment([a, b], s);
            self.p.line(vec![b + vec2(-3.5 * d, -3.5), b, b + vec2(-3.5 * d, 3.5)], s);
        }
    }
    pub fn dots(&self, at: Pos2, col: Color32) {
        for i in -1..=1 {
            self.p.circle_filled(at + vec2(i as f32 * 5.0, 0.0), 1.4, col);
        }
    }
    fn sign(&self, at: Pos2, a: Act, col: Color32) {
        let s = Stroke::new(1.6, col);
        match a {
            Act::Send => self.arrow(at, 6.0, s),
            Act::Update => {
                let round = |i: i32| at + egui::Vec2::angled((-25.0 + 295.0 * i as f32 / 20.0).to_radians()) * 5.5;
                let end = round(20) + vec2(2.2, 0.0);
                self.p.line((0..=20).map(round).collect(), s);
                self.p.line(vec![end + vec2(-3.2, -3.2), end, end + vec2(-3.2, 3.2)], s);
            }
            Act::Overwrite => {
                self.p.add(Shape::closed_line(vec![at + vec2(0.0, -6.0), at + vec2(6.6, 5.4), at + vec2(-6.6, 5.4)], s));
                self.p.line_segment([at + vec2(0.0, -2.2), at + vec2(0.0, 1.4)], s);
                self.p.circle_filled(at + vec2(0.0, 3.5), 0.9, col);
            }
            Act::Add => {
                self.p.line_segment([at - vec2(5.5, 0.0), at + vec2(5.5, 0.0)], s);
                self.p.line_segment([at - vec2(0.0, 5.5), at + vec2(0.0, 5.5)], s);
            }
            Act::Remove => {
                let line = |p: &[(f32, f32)]| self.p.line(p.iter().map(|(x, y)| at + vec2(*x, *y)).collect(), s);
                line(&[(-6.0, -3.6), (6.0, -3.6)]);
                line(&[(-2.2, -3.6), (-2.2, -6.0), (2.2, -6.0), (2.2, -3.6)]);
                line(&[(-4.6, -3.6), (-3.8, 6.2), (3.8, 6.2), (4.6, -3.6)]);
            }
        }
    }
    /// The app's mark.
    pub fn logo(&self, r: Rect) {
        let u = r.width() / 64.0;
        let at = |x: f32, y: f32| r.min + vec2(x, y) * u;
        self.p.rect_filled(r, 15.0 * u, theme::LOGO_TILE);
        // Start, then per curve: two control points and its end.
        let mut pts = vec![at(38.0, 40.0), at(38.0, 26.0)];
        let mut from = (38.0, 26.0);
        let mut curve = |a: (f32, f32), b: (f32, f32), to: (f32, f32)| {
            for i in 0..=12 {
                let (t, k) = (i as f32 / 12.0, 1.0 - i as f32 / 12.0);
                let f = |p: f32, a: f32, b: f32, q: f32| k * k * k * p + 3.0 * k * k * t * a + 3.0 * k * t * t * b + t * t * t * q;
                pts.push(at(f(from.0, a.0, b.0, to.0), f(from.1, a.1, b.1, to.1)));
            }
            from = to;
        };
        curve((38.0, 22.0), (40.0, 20.0), (44.0, 20.0));
        curve((44.0, 20.0), (47.0, 20.0), (47.0, 20.0));
        curve((51.0, 20.0), (53.0, 22.0), (53.0, 26.0));
        curve((53.0, 26.0), (53.0, 38.0), (53.0, 38.0));
        curve((53.0, 42.0), (51.0, 44.0), (47.0, 44.0));
        curve((47.0, 44.0), (44.0, 44.0), (44.0, 44.0));
        curve((32.0, 44.0), (32.0, 20.0), (20.0, 20.0));
        curve((20.0, 20.0), (17.0, 20.0), (17.0, 20.0));
        curve((13.0, 20.0), (11.0, 22.0), (11.0, 26.0));
        curve((11.0, 26.0), (11.0, 38.0), (11.0, 38.0));
        curve((11.0, 42.0), (13.0, 44.0), (17.0, 44.0));
        curve((17.0, 44.0), (20.0, 44.0), (20.0, 44.0));
        curve((24.0, 44.0), (26.0, 42.0), (26.0, 38.0));
        pts.push(at(26.0, 24.0));
        pts.dedup_by(|a, b| a.distance(*b) < 0.05);
        let [dark, green] = theme::LOGO_INK;
        let ink = move |x: f32| dark.lerp_to_gamma(green, ((x - r.left()) / u - 8.0).clamp(0.0, 48.0) / 48.0);
        for end in [at(38.0, 40.0), at(26.0, 24.0)] {
            self.p.circle_filled(end, 3.25 * u, ink(end.x));
        }
        self.p.add(epaint::PathShape::line(pts, epaint::PathStroke::new_uv(6.5 * u, move |_, p| ink(p.x))));
    }
}

/// Makes `rect` a button without painting it. Its hover strength (0..1) comes along.
pub fn press(ui: &Ui, rect: Rect, name: &str, enabled: bool) -> (Response, f32) {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let r = ui.interact(rect, ui.scope_id().with(("dugme", name)), sense);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    if r.has_focus() {
        ui.painter().rect_stroke(rect, RADIUS, Stroke::new(1.5, pen(ui).c.muted), StrokeKind::Inside);
    }
    let h = ui.ctx().animate_bool_with_time(r.id.with("uzeri"), enabled && r.hovered(), FADE);
    (r, h)
}

/// Coloured button of the lists: sign and text always start at the same place.
pub fn act_button(ui: &Ui, r: Rect, a: Act, label: &str, enabled: bool) -> Response {
    let d = pen(ui);
    let (resp, h) = press(ui, r, label, enabled);
    let col = match a {
        _ if !enabled => d.c.muted,
        Act::Send | Act::Add => d.c.blue,
        Act::Update => d.c.green,
        Act::Overwrite | Act::Remove => d.c.red,
    };
    d.fill(r, col.gamma_multiply(d.c.tint * (1.0 + 0.9 * h)));
    d.sign(pos2(r.left() + 20.0, r.center().y), a, col);
    d.put(pos2(r.left() + 36.0, r.center().y), LEFT, label, BUTTON, Weight::Medium, col, r.width() - 40.0);
    resp
}

/// The one highlighted button of a screen or dialog.
pub fn accent_button(ui: &Ui, r: Rect, label: &str, enabled: bool) -> Response {
    let d = pen(ui);
    let (resp, h) = press(ui, r, label, enabled);
    let col = if enabled { d.c.accent } else { d.c.muted };
    d.fill(r, col.gamma_multiply(d.c.tint * (1.0 + 0.9 * h)));
    d.put(r.center(), MID, label, BUTTON, Weight::Medium, col, r.width());
    resp
}

/// Plain text that gets a background under the pointer.
pub fn quiet_button(ui: &Ui, r: Rect, label: &str, col: Color32, enabled: bool) -> Response {
    let d = pen(ui);
    let (resp, h) = press(ui, r, label, enabled);
    d.fill(r, d.c.text.gamma_multiply(0.07 * h));
    d.put(r.center(), MID, label, BUTTON, Weight::Regular, if enabled { col } else { d.c.muted }, r.width());
    resp
}

/// "•••"
pub fn more_button(ui: &Ui, at: Pos2, name: &str) -> Response {
    let d = pen(ui);
    let r = Rect::from_center_size(at, vec2(34.0, ACT_H));
    let (resp, h) = press(ui, r, name, true);
    d.fill(r, d.c.text.gamma_multiply(0.07 * h));
    d.dots(at, d.c.muted);
    resp
}

/// A quiet bin, red under the pointer.
pub fn remove_button(ui: &Ui, at: Pos2, name: &str, enabled: bool) -> Response {
    let d = pen(ui);
    let r = Rect::from_center_size(at, vec2(34.0, ACT_H));
    let (resp, h) = press(ui, r, name, enabled);
    d.fill(r, d.c.red.gamma_multiply(d.c.tint * h));
    d.sign(at, Act::Remove, if enabled { d.c.muted.lerp_to_gamma(d.c.red, h) } else { d.c.line });
    resp
}

/// Pencil after a name; visible while its row is under the pointer. True if clicked.
pub fn rename_button(ui: &Ui, name: Rect, row_hovered: bool, enabled: bool) -> bool {
    let r = Rect::from_center_size(pos2(name.right() + 17.0, name.center().y), vec2(PENCIL, 28.0));
    let (resp, h) = press(ui, r, "Adını değiştir", enabled);
    if row_hovered || resp.has_focus() {
        let d = pen(ui);
        let at = r.center();
        let outline = [(-5.0, 5.0), (-4.2, 1.8), (2.4, -4.8), (4.8, -2.4), (-1.8, 4.2)].map(|(x, y)| at + vec2(x, y));
        d.p.add(Shape::closed_line(outline.to_vec(), Stroke::new(1.4, d.c.muted.lerp_to_gamma(d.c.text, h))));
    }
    resp.on_hover_text("Adını değiştir").clicked()
}
/// Room a name leaves for its pencil.
pub const PENCIL: f32 = 28.0;

pub fn menu(anchor: &Response, width: f32, add: impl FnOnce(&mut Ui)) {
    Popup::menu(anchor).gap(6.0).style(theme::menu_style).show(|ui| {
        ui.set_min_width(width);
        add(ui);
    });
}
pub fn menu_item(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    ui.add_enabled(enabled, egui::Button::new(label))
}
/// A menu entry with a short note or tick at its right end.
pub fn menu_item_with(ui: &mut Ui, label: &str, note: &str) -> Response {
    let muted = pen(ui).c.muted;
    ui.add(egui::Button::new(label).right_text(theme::sub(note).color(muted)))
}

/// Small account chooser: coloured dot, name, chevron.
pub fn account_button(ui: &Ui, left: f32, cy: f32, salt: &str, name: &str, color: Color32, max: f32) -> Response {
    let d = pen(ui);
    let full = d.width(name, BUTTON, Weight::Medium) + 62.0;
    let w = full.min(max);
    let r = Rect::from_min_size(pos2(left, cy - 17.0), vec2(w, 34.0));
    let (resp, h) = press(ui, r, &format!("{salt}: {name}"), true);
    d.fill(r, d.c.field.lerp_to_gamma(d.c.text, 0.07 * h));
    d.circle(pos2(left + 17.0, cy), 4.0, color);
    d.put(pos2(left + 29.0, cy), LEFT, name, BUTTON, Weight::Medium, d.c.text, w - 60.0);
    d.chevron(pos2(r.right() - 17.0, cy + 1.0), false);
    if full > max { resp.on_hover_text(name) } else { resp }
}

pub fn narrow(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() < NARROW
}

/// A scrolling page with its content in one centred column.
pub fn page(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        column(ui, max, add);
        ui.add_space(24.0);
    });
}
pub fn column(ui: &mut Ui, max: f32, add: impl FnOnce(&mut Ui)) {
    let full = ui.available_rect_before_wrap();
    let wide = max.max(full.width() * theme::SHARE * max / theme::LIST_W).min(max * theme::WIDEN);
    let w = (full.width() - 2.0 * SIDE).min(wide);
    let area = Rect::from_min_max(pos2(full.center().x - w / 2.0, full.top()), pos2(full.center().x + w / 2.0, full.bottom()));
    ui.scope_builder(UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::LEFT)), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui);
    });
}

/// Space for one list row; it gets a background under the pointer. `name` is for screen readers.
pub fn row(ui: &mut Ui, h: f32, name: &str) -> (Rect, Response) {
    row_with(ui, h, name, Sense::hover())
}

/// A row that opens something when clicked beside its buttons.
pub fn open_row(ui: &mut Ui, h: f32, name: &str) -> (Rect, Response) {
    let (r, resp) = row_with(ui, h, name, Sense::click());
    (r, resp.on_hover_cursor(egui::CursorIcon::PointingHand))
}

fn row_with(ui: &mut Ui, h: f32, name: &str, sense: Sense) -> (Rect, Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), sense);
    let role = if sense.senses_click() { Role::Button } else { Role::Label };
    resp.widget_info(|| WidgetInfo::labeled(role, true, name));
    let on = ui.ctx().animate_bool_with_time(resp.id.with("satir"), resp.contains_pointer() || resp.has_focus(), FADE);
    let d = pen(ui);
    d.fill(r.expand2(vec2(BLEED, -1.0)), d.c.hover.gamma_multiply(on));
    (r, resp)
}

/// Section heading: coloured, with a line to the right edge.
pub fn section(ui: &mut Ui, name: &str, col: Color32) {
    let h = if narrow(ui) { 27.0 } else { 34.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, name));
    let d = pen(ui);
    let y = r.top() + 11.0;
    let t = d.put(pos2(r.left(), y), LEFT, name, TITLE, Weight::Bold, col, r.width() - 40.0);
    d.rule(pos2(t.right() + 14.0, y + 1.0), r.right());
}
pub fn section_gap(ui: &mut Ui) {
    ui.add_space(if narrow(ui) { 10.0 } else { 28.0 });
}

/// Something the user should know: dot, wrapped text, maybe a button; true if that was clicked.
pub fn notice(ui: &mut Ui, tone: Color32, text: &str, action: Option<&str>) -> bool {
    let d = pen(ui);
    let button = action.map_or(0.0, |a| d.width(a, BUTTON, Weight::Regular) + 28.0);
    let full = ui.available_width();
    let mut job = epaint::text::LayoutJob::simple(text.into(), theme::font(theme::NOTE, Weight::Regular), d.c.text, full - 15.0 - button);
    job.sections[0].format.line_height = Some(theme::NOTE * 1.45);
    let g = ui.painter().layout_job(job);
    let (r, resp) = ui.allocate_exact_size(vec2(full, g.size().y.max(if action.is_some() { ACT_H } else { 0.0 }) + 8.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let top = r.center().y - g.size().y / 2.0;
    d.circle(pos2(r.left() + 3.5, top + theme::NOTE * 0.75), 3.5, tone);
    ui.painter().galley(pos2(r.left() + 15.0, top), g, d.c.text);
    action.is_some_and(|a| {
        let b = Rect::from_min_max(pos2(r.right() - button + 8.0, r.center().y - ACT_H / 2.0), pos2(r.right(), r.center().y + ACT_H / 2.0));
        ui.push_id(text, |ui| quiet_button(ui, b, a, d.c.accent, true).clicked()).inner
    })
}

/// A page with nothing on it: what that means and what to do.
pub fn empty(ui: &mut Ui, title: &str, note: &str) {
    ui.add_space((ui.ctx().content_rect().height() * 0.22).min(200.0));
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(RichText::new(title).font(theme::font(BODY, Weight::Medium)));
        ui.add(Label::new(theme::sub(note).color(pen(ui).c.muted)).wrap());
    });
}

pub fn wrapped(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    ui.add(Label::new(text).wrap())
}

pub fn relative_time(ms: f64) -> String {
    if ms <= 0.0 {
        return "—".into();
    }
    let s = (now_ms() - ms as i64) / 1000;
    match s {
        ..60 => "az önce".into(),
        60..3600 => format!("{} dk önce", s / 60),
        3600..86_400 => format!("{} sa önce", s / 3600),
        86_400..604_800 => format!("{} gün önce", s / 86_400),
        _ => {
            let t = local(ms as i64);
            format!("{} {} {}", t.day, MONTHS[t.month - 1], t.year)
        }
    }
}

/// The last folder of a path.
pub fn folder_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(p)
}

/// "20:13'te açılır", from the core's "… dolu · açılış 20:13".
pub fn limit_opens(l: &AccountLimit) -> String {
    let text = describe_limit(l, now_ms());
    let when = text.rsplit("açılış ").next().unwrap_or_default();
    let n = |s: Option<&str>| s.and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let mut hm = when.rsplit(' ').next().unwrap_or_default().split(':');
    let (h, m) = (n(hm.next()), n(hm.next()));
    // The ending follows the last number spoken: "yirmi on üçte", "yirmi birde".
    let last = if m > 0 { m } else { h };
    let end = match (last / 10, last % 10) {
        (_, 3..=5) => "te",
        (_, 6 | 9) | (0 | 1 | 3, 0) => "da",
        (4, 0) => "ta",
        _ => "de",
    };
    format!("{when}'{end} açılır")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    Ok,
    Cancel,
    /// The quiet button at the left.
    Extra,
}

/// The ok button of a dialog.
pub struct Confirm {
    /// "" = nothing to confirm.
    pub label: String,
    /// None: the accent colour.
    pub act: Option<Act>,
    pub enabled: bool,
}

/// A dialog: title, body, and a cancel/ok row.
pub fn modal(ctx: &egui::Context, id: &'static str, title: &str, cancel: &str, body: impl FnOnce(&mut Ui) -> Confirm) -> Option<Choice> {
    modal_wide(ctx, id, title, [cancel, ""], 440.0, 0, body)
}

/// `serial`: another one starts scrolled to its top. `extra`: one more button; "" = none.
#[allow(clippy::too_many_arguments)]
pub fn modal_wide(ctx: &egui::Context, id: &'static str, title: &str, [cancel, extra]: [&str; 2], width: f32, serial: u64, body: impl FnOnce(&mut Ui) -> Confirm) -> Option<Choice> {
    let mut choice = None;
    let screen = ctx.content_rect();
    let veil = pal(ctx.theme() == egui::Theme::Dark).veil;
    let frame = egui::Frame::window(&ctx.global_style()).inner_margin(24);
    let r = Modal::new(egui::Id::unique(id)).backdrop_color(Color32::from_black_alpha(veil)).frame(frame).show(ctx, |ui| {
        ui.set_width(width.min(screen.width() - 80.0));
        ui.add(Label::new(theme::title(title)).truncate()).on_hover_text(title);
        // The buttons stay in view when the window is small.
        let ok = ScrollArea::vertical().id_salt(serial).max_height(screen.height() - 190.0).auto_shrink([false, true]).show(ui, body).inner;
        ui.add_space(8.0);
        let d = pen(ui);
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        let mut right = r.right();
        if !ok.label.is_empty() {
            let w = (d.width(&ok.label, BUTTON, Weight::Medium) + 52.0).max(ACT_W);
            let b = Rect::from_min_max(pos2(right - w, r.top()), pos2(right, r.bottom()));
            let resp = match ok.act {
                Some(a) => act_button(ui, b, a, &ok.label, ok.enabled),
                None => accent_button(ui, b, &ok.label, ok.enabled),
            };
            if resp.clicked() {
                choice = Some(Choice::Ok);
            }
            right -= w + 8.0;
        }
        let w = d.width(cancel, BUTTON, Weight::Regular) + 32.0;
        if quiet_button(ui, Rect::from_min_max(pos2(right - w, r.top()), pos2(right, r.bottom())), cancel, d.c.text, true).clicked() {
            choice = Some(Choice::Cancel);
        }
        if !extra.is_empty() {
            let w = d.width(extra, BUTTON, Weight::Regular) + 32.0;
            if quiet_button(ui, Rect::from_min_size(pos2(r.left() - 16.0, r.top()), vec2(w, r.height())), extra, d.c.text, ok.enabled).clicked() {
                choice = Some(Choice::Extra);
            }
        }
    });
    if choice.is_none() && r.should_close() { Some(Choice::Cancel) } else { choice }
}

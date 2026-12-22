//! Searching what was said in the conversations (Ctrl+F).
use std::sync::Arc;

use eframe::egui::text::LayoutJob;
use eframe::egui::{self, Color32, Context, FontId, Key, Modal, RichText, ScrollArea, Sense, TextEdit, TextFormat, Ui, pos2, vec2};

use super::theme::{self, BODY, SUB, Weight, pal};
use super::widgets::{LEFT, open_row, pen, quiet_button, relative_time};
use crate::app::model::{AppModel, ModelView};
use crate::core::transfer::search::{self, Hit};

/// Typing pauses this long before the search starts.
const PAUSE: f64 = 0.35;

pub struct SearchView {
    model: Arc<AppModel>,
    open: bool,
    focus: bool,
    text: String,
    /// When `text` last changed; None = already searched for.
    typed: Option<f64>,
}

/// `text` with the words of `query` in `tone`.
pub fn marked(text: &str, query: &str, font: FontId, plain: Color32, tone: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut at = 0;
    for r in search::find(text, query) {
        job.append(&text[at..r.start], 0.0, TextFormat::simple(font.clone(), plain));
        let bold = theme::font(font.size, Weight::Bold);
        job.append(&text[r.clone()], 0.0, TextFormat::simple(bold, tone));
        at = r.end;
    }
    job.append(&text[at..], 0.0, TextFormat::simple(font, plain));
    job
}

impl SearchView {
    pub fn new(model: Arc<AppModel>) -> Self {
        SearchView { model, open: false, focus: false, text: String::new(), typed: None }
    }

    pub fn open(&mut self) {
        (self.open, self.focus) = (true, true);
    }

    pub fn draw(&mut self, ctx: &Context, v: &ModelView, side: bool) {
        // Not behind another dialog, nor before the accounts are known.
        if v.dialog.is_none() && v.transfer.loaded && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            self.open();
        }
        if !self.open {
            return;
        }
        let screen = ctx.content_rect();
        let veil = pal(ctx.theme() == egui::Theme::Dark).veil;
        let frame = egui::Frame::window(&ctx.global_style()).inner_margin(24);
        let mut close = false;
        let r = Modal::new(egui::Id::unique("arama")).backdrop_color(Color32::from_black_alpha(veil)).frame(frame).show(ctx, |ui| {
            ui.set_width(660.0f32.min(screen.width() - 80.0));
            ui.set_height(520.0f32.min(screen.height() - 90.0));
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
            let mut field = r;
            field.max.x -= 84.0;
            let edit = TextEdit::singleline(&mut self.text).hint_text("Konuşmalarda ara").char_limit(100).margin(vec2(10.0, 7.0));
            let e = ui.put(field, edit);
            if std::mem::take(&mut self.focus) {
                e.request_focus();
            }
            let now = ui.input(|i| i.time);
            if e.changed() {
                self.typed = Some(now);
            }
            let entered = e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if let Some(t) = self.typed {
                if entered || now - t >= PAUSE {
                    self.typed = None;
                    self.model.search(self.text.trim().into(), side);
                } else {
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(PAUSE - (now - t) + 0.01));
                }
            }
            let mut b = r;
            b.min.x = r.right() - 72.0;
            close = quiet_button(ui, b, "Kapat", pen(ui).c.text, true).clicked();
            ui.add_space(10.0);
            self.results(ui, v);
        });
        if close || r.should_close() && v.dialog.is_none() {
            self.open = false;
        }
    }

    fn results(&self, ui: &mut Ui, v: &ModelView) {
        let c = pen(ui).c;
        let note = |ui: &mut Ui, text: &str| {
            ui.add_space(6.0);
            ui.label(theme::sub(text).color(c.muted));
        };
        let query = self.text.trim();
        if query.chars().count() < 2 {
            note(ui, "Senin yazdıklarında, yanıtlarda ve oturum adlarında arar.");
            return;
        }
        let found = v.search.as_ref().filter(|s| s.query == query).and_then(|s| s.hits.as_ref());
        let Some(hits) = found else {
            note(ui, "Aranıyor…");
            return;
        };
        if hits.is_empty() {
            note(ui, "Hiçbir konuşmada geçmiyor. Birden çok kelime yazdıysan hepsi aynı mesajda aranır.");
            return;
        }
        ScrollArea::vertical().id_salt(query).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for h in hits.iter() {
                ui.push_id((&h.context, "sonuc"), |ui| self.row(ui, v, h, query));
            }
            if hits.len() == search::MOST {
                note(ui, "Yalnızca en yeni 50 konuşma gösteriliyor; daha belirgin bir şey yaz.");
            }
        });
    }

    fn row(&self, ui: &mut Ui, v: &ModelView, h: &Hit, query: &str) {
        let (r, resp) = open_row(ui, if h.excerpt.is_empty() { 58.0 } else { 80.0 }, &h.title);
        let d = pen(ui);
        let left = r.left() + 10.0;
        let max = r.width() - 24.0;
        let when = relative_time(h.ts as f64);
        let w = d.width(&when, SUB, Weight::Regular);
        d.sub(pos2(left + max - w, r.top() + 18.0), LEFT, &when, w + 2.0);
        let line = |text: &str, font: FontId, plain, y: f32, max: f32| {
            let mut job = marked(text, query, font, plain, d.c.accent);
            job.wrap = egui::text::TextWrapping::truncate_at_width(max);
            let g = ui.painter().layout_job(job);
            ui.painter().galley(pos2(left, r.top() + y - g.size().y / 2.0), g, plain);
        };
        line(&h.title, theme::font(BODY, Weight::Regular), d.c.text, 18.0, max - w - 14.0);
        if !h.excerpt.is_empty() {
            line(&h.excerpt, theme::font(SUB, Weight::Regular), d.c.text, 40.0, max);
        }
        let place = if h.accounts.is_empty() {
            "Hiçbir listede yok".to_string()
        } else {
            h.accounts.iter().map(|a| v.transfer.label(a)).collect::<Vec<_>>().join(", ")
        };
        let count = if h.count > 1 { format!(", {} mesajda geçiyor", h.count) } else { String::new() };
        d.sub(pos2(left, r.bottom() - 18.0), LEFT, &format!("{place}{count}"), max);
        if resp.clicked() {
            self.model.read_at(h, query.into());
        }
        resp.on_hover_text(RichText::new("Tıkla, bu yerini oku."));
    }
}

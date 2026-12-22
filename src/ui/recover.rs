//! "Kayıp bağlamlar": conversations on this computer that no account's list shows.
use std::sync::Arc;

use eframe::egui::{Context, Rect, RichText, Sense, Ui, pos2, vec2};

use super::theme::{self, ACT_H, ACT_WIDE, LIST_W};
use super::transfer::{READ_TIP, account_color, account_note, status_line};
use super::widgets::{Act, Choice, Confirm, LEFT, account_button, act_button, empty, folder_name, menu, menu_item_with, modal, narrow, page, pen, quiet_button, relative_time, open_row, remove_button, section, wrapped};
use crate::app::model::{AppModel, ModelView};
use crate::app::settings::SharedSettings;
use crate::platform::{on_shell_thread, shell};

/// The delete button and the gap before it.
const DEL_W: f32 = 42.0;

const BIN_W: f32 = 98.0;

fn recycle_bin_button(ui: &Ui, r: Rect) {
    let muted = pen(ui).c.muted;
    let b = quiet_button(ui, r, "Silinenler", muted, true);
    if b.on_hover_text("Windows'un Geri Dönüşüm Kutusu'nu açar.\nGeri almak için: dosyaya sağ tıkla, “Geri Yükle”.").clicked() {
        on_shell_thread(shell::open_recycle_bin);
    }
}

pub struct RecoverView {
    model: Arc<AppModel>,
    settings: SharedSettings,
    account: String,
    /// Conversations the open dialog asks about deleting.
    discard: Vec<String>,
}

impl RecoverView {
    pub fn new(model: Arc<AppModel>, settings: SharedSettings) -> Self {
        RecoverView { model, settings, account: String::new(), discard: Vec::new() }
    }

    pub fn draw(&mut self, ui: &mut Ui, v: &ModelView) {
        page(ui, LIST_W, |ui| self.content(ui, v));
    }

    pub fn dialogs(&mut self, ctx: &Context, v: &ModelView) {
        let list: Vec<_> = v.transfer.orphans.iter().filter(|o| self.discard.contains(&o.id)).collect();
        let Some(first) = list.first() else {
            self.discard.clear();
            return;
        };
        let title = if list.len() == 1 { "Konuşma silinsin mi?".into() } else { format!("{} konuşma silinsin mi?", list.len()) };
        let choice = modal(ctx, "kayip-sil", &title, "Vazgeç", |ui| {
            let what = if list.len() == 1 {
                format!("“{}” ({} mesaj) hiçbir hesabın listesinde yok.", first.title, first.message_count)
            } else {
                format!("Bunların hiçbiri bir hesabın listesinde yok. Toplam {} mesaj.", list.iter().map(|o| o.message_count).sum::<usize>())
            };
            wrapped(ui, RichText::new(what));
            let muted = pen(ui).c.muted;
            wrapped(ui, theme::sub("Windows'un Geri Dönüşüm Kutusu'na taşınır; kutuyu boşaltana kadar “Silinenler” düğmesinden açıp geri yükleyebilirsin.").color(muted));
            Confirm { label: "Sil".into(), act: Some(Act::Remove), enabled: v.busy == 0 }
        });
        if choice == Some(Choice::Ok) {
            self.model.discard(list.iter().map(|o| o.id.clone()).collect());
        }
        if choice.is_some() {
            self.discard.clear();
        }
    }

    fn content(&mut self, ui: &mut Ui, v: &ModelView) {
        let t = &v.transfer;
        if !status_line(ui, t) {
            return;
        }
        let usable = |id: &str| t.account(id).is_some_and(|a| !a.no_org);
        if !usable(&self.account) {
            let s = self.settings.get();
            let first = t.accounts.iter().find(|a| !a.no_org).map(|a| a.id.clone());
            self.account = [s.from, s.to].into_iter().find(|a| usable(a)).or(first).unwrap_or_default();
        }
        if t.orphans.is_empty() {
            empty(ui, "Kayıp bağlam yok", "Bu bilgisayardaki her konuşma en az bir hesabın listesinde görünüyor.");
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ACT_H), Sense::hover());
            recycle_bin_button(ui, Rect::from_center_size(r.center(), vec2(BIN_W, ACT_H)));
            return;
        }
        ui.add_space(if narrow(ui) { 11.0 } else { 33.0 });
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        let label = pen(ui).sub(r.left_center(), LEFT, "Eklenecek hesap", 200.0);
        let b = account_button(ui, label.right() + 14.0, r.center().y, "Eklenecek hesap", t.label(&self.account), account_color(v, &self.account), (r.right() - label.right() - 14.0 - 104.0 - BIN_W - 12.0).min(300.0));
        menu(&b, 230.0, |ui| {
            for a in t.accounts.iter().filter(|a| !a.no_org) {
                if menu_item_with(ui, &a.label, &account_note(v, a)).clicked() {
                    self.account = a.id.clone();
                }
            }
        });
        // Those waiting to be added to a list are wanted.
        let free = |id: &str| !v.queue.iter().any(|q| q.recovers(id));
        let all: Vec<String> = t.orphans.iter().filter(|o| free(&o.id)).map(|o| o.id.clone()).collect();
        let b = Rect::from_min_max(pos2(r.right() - 104.0, r.center().y - ACT_H / 2.0), pos2(r.right(), r.center().y + ACT_H / 2.0));
        if quiet_button(ui, b, "Tümünü sil", pen(ui).c.red, v.busy == 0 && !all.is_empty()).clicked() {
            self.discard = all;
        }
        recycle_bin_button(ui, Rect::from_min_size(pos2(b.left() - BIN_W, b.top()), vec2(BIN_W, ACT_H)));
        ui.add_space(if narrow(ui) { 11.0 } else { 31.0 });
        let blue = pen(ui).c.blue;
        section(ui, &format!("Hiçbir listede görünmeyen {} konuşma", t.orphans.len()), blue);
        let locked = t.account(&self.account).is_some_and(|a| !a.lock.is_empty());
        for o in &t.orphans {
            ui.push_id(&o.id, |ui| {
                let (r, resp) = open_row(ui, 64.0, &o.title);
                let d = pen(ui);
                let (left, cy) = (r.left() + 22.0, r.center().y);
                let max = r.right() - DEL_W - ACT_WIDE - 18.0 - left;
                d.title(pos2(left, cy - 12.0), &o.title, max);
                let when = relative_time(o.last_ts as f64);
                d.sub(pos2(left, cy + 13.0), LEFT, &format!("{}, {when}, {} mesaj", folder_name(&o.cwd), o.message_count), max);
                if resp.clicked() {
                    self.model.read(o.title.clone(), o.id.clone(), String::new(), String::new());
                }
                resp.on_hover_ui(|ui| {
                    ui.label(&o.title);
                    ui.label(theme::sub(&o.cwd).color(d.c.muted));
                    if !o.owner.is_empty() {
                        ui.label(theme::sub(format!("{} hesabıyla çalışılmış.", t.label(&o.owner))).color(d.c.muted));
                    }
                    if !o.related.is_empty() {
                        ui.label(theme::sub("Listedeki bir bağlamla ortak geçmişi var; eklenince onunla aynı bağlam altında görünür.").color(d.c.muted));
                    }
                    ui.label(theme::sub(READ_TIP).color(d.c.muted));
                });
                let waiting = v.queue.iter().any(|q| q.concerns(&o.id, &self.account));
                let b = Rect::from_min_size(pos2(r.right() - DEL_W - ACT_WIDE, cy - ACT_H / 2.0), vec2(ACT_WIDE, ACT_H));
                let b = act_button(ui, b, Act::Add, if waiting { "Sırada" } else { "Listeye ekle" }, v.busy == 0 && !waiting && usable(&self.account));
                if b.clicked() {
                    self.model.recover(o.id.clone(), o.title.clone(), self.account.clone());
                }
                b.on_hover_text(if locked { "Bu hesap şu an açık; o pencere tamamen kapanınca eklenir." } else { "Konuşmanın kendisi değişmez, yalnızca bu hesabın listesine eklenir." });
                if remove_button(ui, pos2(r.right() - 17.0, cy), "Sil", v.busy == 0 && free(&o.id)).on_hover_text("Bu konuşmayı sil").clicked() {
                    self.discard = vec![o.id.clone()];
                }
            });
        }
    }
}

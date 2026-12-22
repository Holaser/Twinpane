//! The "Aktarım" and "Güncellik" tabs and their confirmation dialogs.
use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, Context, Label, Rect, RectAlign, RichText, Sense, Stroke, TextEdit, Tooltip, Ui, pos2, vec2};

use super::theme::{self, ACT_H, ACT_W, ACT_WIDE, LIST_W, SUB, Weight, hex_color};
use super::widgets::{
    Act, Choice, Confirm, LEFT, RIGHT, account_button, act_button, empty, folder_name, limit_opens, menu, menu_item_with, modal, narrow, notice, page, pen, press, relative_time,
    PENCIL, modal_wide, open_row, quiet_button, rename_button, section, section_gap, wrapped,
};
use crate::app::model::{AppModel, Dialog, DialogBody, ModelView, TransferAccount, TransferContext, TransferCopy, TransferState};
use crate::app::settings::SharedSettings;
use crate::core::text::clean;
use crate::core::transfer::contexts::Status;
use super::search::marked;
use crate::core::transfer::carry::{Arrival, Incoming};
use crate::core::transfer::moved::Moved;
use crate::core::transfer::package;
use crate::core::transfer::reading::Conversation;
use crate::core::transfer::recover::on_local_drive;
use crate::core::transfer::transcripts::Role;
use crate::core::transfer::ops::{Mode, Route};
use crate::platform::{on_shell_thread, shell};

pub struct TransferView {
    model: Arc<AppModel>,
    settings: SharedSettings,
    /// Account being named and the text typed so far.
    rename: Option<(String, String)>,
    rename_focus: bool,
    /// Session being named.
    naming: Option<Naming>,
    /// "Diğer … bağlam" is unfolded.
    show_rest: bool,
    bringing: Bringing,
    /// Sessions being given a new folder, and the one chosen so far.
    settling: Option<(Moved, Folder)>,
    /// The app's window, for file dialogs.
    hwnd: isize,
}

/// Filled from the folder dialog's thread.
type Folder = Arc<Mutex<Option<PathBuf>>>;

fn chosen(f: &Folder) -> String {
    f.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(String::new(), |p| p.to_string_lossy().into_owned())
}

/// Where the conversation in a file will go: the choices of the open import dialog.
#[derive(Default)]
struct Bringing {
    /// The dialog these belong to.
    serial: u64,
    account: String,
    /// Project folder chosen here.
    folder: Folder,
}

struct Naming {
    context: String,
    /// "" = the context, else one conversation of it.
    record: String,
    name: String,
    accounts: Vec<String>,
}

/// A context nothing can be done with.
struct Rest {
    context: String,
    title: String,
    cwd: String,
    why: String,
}

/// One line of the transfer page.
struct Item {
    title: String,
    info: String,
    cwd: String,
    time: f64,
    act: Act,
    route: Route,
    /// What a waiting step is known by.
    queue_id: String,
}

/// The page's lines, sorted by what can be done with them.
#[derive(Default)]
struct Plan {
    stale: Vec<Item>,
    absent: Vec<Item>,
    rest: Vec<Rest>,
}

fn visible(t: &TransferState, show_side: bool) -> Vec<&TransferContext> {
    t.contexts.iter().filter(|c| show_side || !c.side).collect()
}

pub fn pending_sync_count(v: &ModelView, show_side: bool) -> usize {
    visible(&v.transfer, show_side).iter().filter(|c| c.needs_sync()).count()
}

fn state_text(c: &TransferCopy) -> String {
    match c.status {
        Status::Current => "güncel".into(),
        Status::Behind if c.behind > 0 => format!("{} mesaj eksik", c.behind),
        Status::Behind => "eski".into(),
        Status::Cleared => "temizlenmiş".into(),
        Status::Missing => "dosyası yok".into(),
        Status::Diverged => "farklı mesajlar var".into(),
        Status::Unknown => "okunamadı".into(),
        Status::Sibling => "başka kopya".into(),
    }
}

fn plan(ctxs: &[&TransferContext], from: &str, to: &str, to_label: &str) -> Plan {
    let mut p = Plan::default();
    for c in ctxs {
        let Some(copy) = c.copy_in(from) else {
            if let Some(x) = c.copy_in(to) {
                p.rest.push(Rest { context: c.id.clone(), title: x.title.clone(), cwd: c.cwd.clone(), why: format!("yalnızca {to_label} hesabında") });
            }
            continue;
        };
        let item = |info: String, act| Item {
            title: copy.title.clone(),
            info,
            cwd: c.cwd.clone(),
            time: copy.last_activity,
            act,
            route: Route { context: c.id.clone(), from: from.into(), to: to.into(), record: String::new() },
            queue_id: c.id.clone(),
        };
        let mut rest = |why: String| p.rest.push(Rest { context: c.id.clone(), title: copy.title.clone(), cwd: c.cwd.clone(), why });
        // One filed under an organisation Desktop doesn't show there doesn't help the user.
        match c.copy_in(to).filter(|x| !x.other_org) {
            _ if matches!(copy.status, Status::Cleared | Status::Missing) => rest("bu hesapta konuşması yok".into()),
            _ if copy.status == Status::Unknown => rest("okunamadı".into()),
            None => p.absent.push(item(String::new(), Act::Send)),
            Some(x) if copy.status == Status::Diverged || x.status == Status::Diverged => p.stale.push(item("farklı mesajlar var".into(), Act::Overwrite)),
            Some(x) if copy.status == Status::Current && x.status == Status::Current => rest("iki hesapta da aynı".into()),
            Some(x) if copy.status == Status::Behind && (x.status == Status::Current || x.status == Status::Behind && x.behind <= copy.behind) => {
                rest(format!("{to_label} hesabındaki daha ileri"));
            }
            Some(x) if x.status == Status::Behind && x.behind > copy.behind => p.stale.push(item(format!("{} mesaj eksik", x.behind - copy.behind), Act::Update)),
            Some(x) => p.stale.push(item(state_text(x), Act::Update)),
        }
        // Forks: other conversations of the same context, sent on their own.
        for b in c.branches.iter().filter(|b| b.account_id == from) {
            let also = b.also_in.iter().any(|a| a == to);
            let list = if also { &mut p.stale } else { &mut p.absent };
            list.push(Item {
                title: b.title.clone(),
                info: "ayrı dal".into(),
                cwd: c.cwd.clone(),
                time: b.last_activity,
                act: if also { Act::Update } else { Act::Send },
                route: Route { context: c.id.clone(), from: b.account_id.clone(), to: to.into(), record: b.key.clone() },
                queue_id: b.key.clone(),
            });
        }
    }
    for list in [&mut p.stale, &mut p.absent] {
        list.sort_by_key(|i| Reverse(i.time as i64));
    }
    p
}

pub fn account_color(v: &ModelView, id: &str) -> Color32 {
    v.snap.profiles.iter().find(|p| p.account_id == id).map_or(Color32::GRAY, |p| hex_color(&p.color))
}
/// "açık", "limit dolu"
pub fn account_note(v: &ModelView, a: &TransferAccount) -> String {
    let notes = [(a.open, "açık"), (v.limits.contains_key(&a.id), "limit dolu")];
    notes.iter().filter(|n| n.0).map(|n| n.1).collect::<Vec<_>>().join(", ")
}

/// False while there is nothing to show yet.
pub fn status_line(ui: &mut Ui, t: &TransferState) -> bool {
    let c = pen(ui).c;
    if !t.notice.is_empty() {
        notice(ui, c.late, &t.notice, None);
    }
    if !t.error.is_empty() {
        notice(ui, c.red, &format!("Bağlamlar okunamadı: {}", t.error), None);
    }
    if !t.loaded {
        empty(ui, "Bağlamlar taranıyor…", "");
    }
    t.loaded
}

fn lost_text(n: usize) -> String {
    format!("{n} mesaj o hesapta görünmez olacak. Gerekirse “Geri al” ile dönebilirsin.")
}

/// The source started a clean page in the same session since the target got its copy.
fn left_text(source: &str, target: &str, n: usize) -> String {
    format!(
        "“{source}” bu oturumda sonradan temiz bir sayfa açmış (/clear). “{target}” hesabında duran önceki konuşma ({n} mesaj) \
         yerini yenisine bırakacak. Gerekirse “Geri al” ile dönebilirsin."
    )
}

const WAIT: &str = "Kapanınca uygula";

fn wait_note(lock: &str) -> String {
    format!("{lock}\nİstersen şimdi onayla: o pencere kapanınca kendiliğinden uygulanır.")
}

impl TransferView {
    pub fn new(model: Arc<AppModel>, settings: SharedSettings, hwnd: isize) -> Self {
        TransferView { model, settings, rename: None, rename_focus: false, naming: None, show_rest: false, bringing: Bringing::default(), settling: None, hwnd }
    }

    /// Source: remembered, else an account open in a window (where the user just worked),
    /// else the first.
    fn pick_pair(&self, t: &TransferState) -> (String, String) {
        let s = self.settings.get();
        let has = |id: &str| t.account(id).is_some();
        let from = if has(&s.from) {
            s.from
        } else {
            t.accounts.iter().find(|a| a.open).or(t.accounts.first()).map_or(String::new(), |a| a.id.clone())
        };
        let to = if has(&s.to) && s.to != from {
            s.to
        } else {
            t.accounts.iter().find(|a| a.id != from).map_or(String::new(), |a| a.id.clone())
        };
        (from, to)
    }

    fn set_pair(&self, from: &str, to: &str) {
        self.settings.update(|s| (s.from, s.to) = (from.into(), to.into()));
    }

    /// Account chooser at a place; its right edge and the newly chosen account, if any.
    #[allow(clippy::too_many_arguments)]
    fn picker(&mut self, ui: &Ui, left: f32, cy: f32, salt: &str, v: &ModelView, value: &str, max: f32) -> (f32, Option<String>) {
        let t = &v.transfer;
        let b = account_button(ui, left, cy, salt, t.label(value), account_color(v, value), max);
        let right = b.rect.right();
        let mut picked = None;
        menu(&b, 230.0, |ui| {
            for a in &t.accounts {
                let r = menu_item_with(ui, &a.label, &account_note(v, a));
                if a.id == value {
                    let dot = pos2(r.rect.left() + 5.0, r.rect.center().y);
                    pen(ui).circle(dot, 2.0, pen(ui).c.text);
                }
                if r.clicked() && a.id != value {
                    picked = Some(a.id.clone());
                }
            }
            ui.add_space(8.0);
            if let Some(a) = t.account(value)
                && ui.button(theme::sub("Bu hesaba ad ver…").color(pen(ui).c.muted)).clicked()
            {
                self.rename = Some((a.id.clone(), a.name.clone()));
                self.rename_focus = true;
            }
        });
        (right, picked)
    }

    fn pair_line(&mut self, ui: &mut Ui, v: &ModelView, from: &str, to: &str) {
        let t = &v.transfer;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        let cy = r.center().y;
        let max = (r.width() - 60.0) * 0.36;
        let (x, picked) = self.picker(ui, r.left(), cy, "Kaynak hesap", v, from, max);
        if let Some(p) = picked {
            self.set_pair(&p, if p == to { from } else { to });
        }
        let at = pos2(x + 24.0, cy);
        let (swap, h) = press(ui, Rect::from_center_size(at, vec2(36.0, 34.0)), "Yönü değiştir", true);
        let d = pen(ui);
        let ink = Stroke::new(1.6, d.c.muted.lerp_to_gamma(d.c.text, h));
        if swap.hovered() || swap.has_focus() { d.swap(at, ink) } else { d.arrow(at, 8.0, ink) }
        let mut tip = Tooltip::for_enabled(&swap);
        tip.popup = tip.popup.align(RectAlign::TOP);
        tip.show(|ui| ui.label("Yönü değiştir"));
        if swap.clicked() {
            self.set_pair(to, from);
        }
        let (x, picked) = self.picker(ui, x + 48.0, cy, "Hedef hesap", v, to, max);
        if let Some(p) = picked {
            self.set_pair(if p == from { to } else { from }, &p);
        }

        // What the target's owner should know before sending there.
        let Some(target) = t.account(to).filter(|a| !a.no_org) else { return };
        let limit = v.limits.get(to).and_then(|l| l.iter().max_by_key(|l| l.resets_ms)).map(limit_opens);
        let (mut text, tip) = match (!target.lock.is_empty(), &limit) {
            (true, _) if target.open => (format!("{} penceresi açık", target.label), wait_note(&target.lock)),
            (true, _) => ("Şu an yazılamıyor".into(), wait_note(&target.lock)),
            (false, Some(l)) => (format!("{} limiti {l}", target.label), "Bu hesap son kullanıldığında limit doldu. Aktarım yine de yapılabilir.".into()),
            (false, None) => return,
        };
        let space = r.right() - x - 20.0;
        if d.width(&text, SUB, Weight::Regular) + 13.5 > space {
            // The name stands right next to it anyway.
            text = match text.strip_prefix(target.label.as_str()).map(str::trim_start) {
                Some("penceresi açık") => "Penceresi açık".into(),
                Some(rest) => rest.replacen("limiti", "Limiti", 1),
                None => text,
            };
        }
        let s = if target.lock.is_empty() {
            d.sub(pos2(r.right(), cy), RIGHT, &text, space)
        } else {
            let w = (d.width(&text, SUB, Weight::Regular) + 13.5).min(space);
            d.state(pos2(r.right() - w, cy), d.c.late, &text, w)
        };
        ui.interact(s.expand(6.0), ui.scope_id().with("hedef"), Sense::hover()).on_hover_text(tip);
    }

    pub fn draw_transfer(&mut self, ui: &mut Ui, v: &ModelView) {
        page(ui, LIST_W, |ui| {
            let t = &v.transfer;
            if !status_line(ui, t) {
                return;
            }
            if t.accounts.len() < 2 {
                empty(ui, "Aktarım için iki hesap gerekiyor", "Bu bilgisayarda en az iki hesapla Claude Code oturumu açınca burada görünürler.");
                return;
            }
            let small = narrow(ui);
            let (from, to) = self.pick_pair(t);
            ui.add_space(if small { 11.0 } else { 33.0 });
            self.pair_line(ui, v, &from, &to);
            ui.add_space(if small { 11.0 } else { 31.0 });
            let target = t.account(&to);
            let c = pen(ui).c;
            if let Some(a) = target.filter(|a| a.no_org) {
                notice(ui, c.late, &a.lock, None);
                ui.add_space(8.0);
            }
            let ctxs = visible(t, self.settings.get().show_side);
            let p = plan(&ctxs, &from, &to, t.label(&to));
            if p.stale.is_empty() && p.absent.is_empty() {
                let (title, note) = if p.rest.is_empty() {
                    ("Bu hesaplarda henüz bağlam yok", "Claude Desktop'ta bir Code oturumu açınca burada görünür.".to_string())
                } else {
                    ("Aktarılacak bir şey yok", format!("{} hesabındaki her bağlam {} hesabında da güncel.", t.label(&from), t.label(&to)))
                };
                empty(ui, title, &note);
                ui.add_space(40.0);
            }
            for (name, col, items) in [("Güncel değil".to_string(), c.green, &p.stale), (format!("{} hesabında yok", t.label(&to)), c.blue, &p.absent)] {
                if items.is_empty() {
                    continue;
                }
                section(ui, &name, col);
                for i in items {
                    self.item_row(ui, v, i, target, small);
                }
                section_gap(ui);
            }
            self.rest(ui, v, &p.rest);
        });
    }

    fn item_row(&mut self, ui: &mut Ui, v: &ModelView, i: &Item, target: Option<&TransferAccount>, small: bool) {
        ui.push_id((&i.queue_id, "satir"), |ui| {
            let (r, resp) = open_row(ui, if small { 40.0 } else { 46.0 }, &format!("{} {}", i.title, i.info));
            let d = pen(ui);
            let (left, cy) = (r.left() + 22.0, r.center().y);
            let max = r.right() - left - ACT_W - 18.0 - PENCIL - if i.info.is_empty() { 0.0 } else { d.width(&i.info, theme::NOTE, Weight::Regular) + 18.0 };
            let name = d.title(pos2(left, cy), &i.title, max);
            if rename_button(ui, name, resp.contains_pointer(), v.busy == 0) {
                self.name_session(v, &i.route.context, &i.route.record, &i.title);
            }
            d.put(pos2(r.right() - ACT_W - 18.0, cy), RIGHT, &i.info, theme::NOTE, Weight::Regular, d.c.muted, 180.0);
            if resp.clicked() {
                self.model.read(i.title.clone(), i.route.context.clone(), i.route.from.clone(), i.route.record.clone());
            }
            resp.on_hover_ui(|ui| {
                ui.label(&i.title);
                ui.label(theme::sub(format!("{}\n{}", i.cwd, relative_time(i.time))).color(d.c.muted));
                if !i.route.record.is_empty() {
                    ui.label(theme::sub("Aynı bağlamdan ayrılmış başka bir konuşma; kendi başına aktarılır, öbürünün yerine geçmez.").color(d.c.muted));
                }
                ui.label(theme::sub(READ_TIP).color(d.c.muted));
            });

            let waiting = v.queue.iter().any(|q| q.concerns(&i.queue_id, &i.route.to));
            let no_org = target.is_none_or(|a| a.no_org);
            let label = match i.act {
                _ if waiting => "Sırada",
                Act::Send => "Aktar",
                Act::Update => "Güncelle",
                _ => "Üzerine yaz",
            };
            let to = target.map_or("", |a| &a.label);
            let tip = match i.act {
                _ if waiting => "Hedef hesabın penceresi kapanınca uygulanacak".into(),
                _ if no_org => target.map_or(String::new(), |a| a.lock.clone()),
                Act::Send => format!("{to} hesabına ekler"),
                Act::Update => format!("{to} hesabındaki kopyayı bu sürüme getirir"),
                _ => format!("{to} hesabındaki kopyada başka mesajlar var; onaydan önce kaç tane olduğunu gösterir"),
            };
            let b = Rect::from_min_size(pos2(r.right() - ACT_W, cy - ACT_H / 2.0), vec2(ACT_W, ACT_H));
            if act_button(ui, b, i.act, label, v.busy == 0 && !waiting && !no_org).on_hover_text(tip).clicked() {
                self.model.ask_send(i.title.clone(), i.route.clone());
            }
        });
    }

    /// Contexts nothing can be done with, folded away.
    fn rest(&mut self, ui: &mut Ui, v: &ModelView, rest: &[Rest]) {
        if rest.is_empty() {
            return;
        }
        let label = format!("Diğer {} bağlam", rest.len());
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let d = pen(ui);
        let w = d.width(&label, SUB, Weight::Regular) + 24.0;
        let (b, h) = press(ui, Rect::from_min_size(r.min - vec2(8.0, 0.0), vec2(w + 16.0, 30.0)), &label, true);
        let t = d.put(pos2(r.left(), r.center().y), LEFT, &label, SUB, Weight::Regular, d.c.muted.lerp_to_gamma(d.c.text, h), 300.0);
        d.chevron(pos2(t.right() + 12.0, r.center().y + 1.0), self.show_rest);
        if b.clicked() {
            self.show_rest = !self.show_rest;
        }
        if !self.show_rest {
            return;
        }
        for (i, Rest { context, title, cwd, why }) in rest.iter().enumerate() {
            ui.push_id(("diger", i), |ui| {
                let (r, resp) = open_row(ui, 38.0, &format!("{title}, {why}"));
                let w = d.width(why, SUB, Weight::Regular);
                let name = d.put(pos2(r.left() + 22.0, r.center().y), LEFT, title, theme::BUTTON, Weight::Regular, d.c.text, r.width() - w - 44.0 - PENCIL);
                if rename_button(ui, name, resp.contains_pointer(), v.busy == 0) {
                    self.name_session(v, context, "", title);
                }
                d.sub(pos2(r.right(), r.center().y), RIGHT, why, r.width() * 0.6);
                if resp.clicked() {
                    self.model.read(title.clone(), context.clone(), String::new(), String::new());
                }
                resp.on_hover_ui(|ui| {
                    ui.label(title);
                    ui.label(theme::sub(cwd).color(d.c.muted));
                    ui.label(theme::sub(READ_TIP).color(d.c.muted));
                });
            });
        }
    }

    pub fn draw_sync(&mut self, ui: &mut Ui, v: &ModelView) {
        page(ui, LIST_W, |ui| {
            let t = &v.transfer;
            if !status_line(ui, t) {
                return;
            }
            let mut shared = visible(t, self.settings.get().show_side);
            shared.retain(|c| c.copies.len() > 1);
            shared.sort_by_key(|c| Reverse(c.last_activity as i64));
            if shared.is_empty() && t.moved.is_empty() {
                empty(ui, "Ortak bağlam yok", "Bir bağlamı başka bir hesaba aktarınca iki kopyanın güncelliği burada görünür.");
                return;
            }
            ui.add_space(if narrow(ui) { 8.0 } else { 30.0 });
            let c = pen(ui).c;
            let (late, fine): (Vec<_>, Vec<_>) = shared.into_iter().partition(|c| c.needs_sync());
            for (name, col, list) in [("Güncel değil", c.green, late), ("Her hesapta güncel", c.muted, fine)] {
                if list.is_empty() {
                    continue;
                }
                section(ui, name, col);
                for c in list {
                    ui.push_id(&c.id, |ui| self.sync_row(ui, v, c));
                }
                section_gap(ui);
            }
            if !t.moved.is_empty() {
                section(ui, "Proje klasörü yerinde değil", c.late);
                for m in &t.moved {
                    ui.push_id(&m.folder, |ui| self.moved_row(ui, v, m));
                }
            }
        });
    }

    fn moved_row(&mut self, ui: &mut Ui, v: &ModelView, m: &Moved) {
        let (r, resp) = open_row(ui, 64.0, &m.folder);
        let d = pen(ui);
        let (left, cy) = (r.left() + 22.0, r.center().y);
        let max = r.right() - ACT_WIDE - 18.0 - left;
        d.title(pos2(left, cy - 12.0), folder_name(&m.folder), max);
        d.sub(pos2(left, cy + 13.0), LEFT, &format!("{} oturum, {}", m.titles.len(), m.folder), max);
        let waiting = v.queue.iter().any(|q| q.moves(&m.folder));
        let b = Rect::from_min_size(pos2(r.right() - ACT_WIDE, cy - ACT_H / 2.0), vec2(ACT_WIDE, ACT_H));
        let b = quiet_button(ui, b, if waiting { "Sırada" } else { "Yerini göster" }, d.c.accent, v.busy == 0 && !waiting);
        if b.clicked() || resp.clicked() && v.busy == 0 && !waiting {
            self.settling = Some((m.clone(), Arc::new(Mutex::new(m.guess.as_ref().map(PathBuf::from)))));
        }
        resp.on_hover_ui(|ui| {
            for t in m.titles.iter().take(12) {
                ui.label(theme::sub(t));
            }
        });
    }

    fn settle_dialog(&mut self, ctx: &Context, v: &ModelView) {
        let Some((m, folder)) = &self.settling else { return };
        let new = chosen(folder);
        let choice = modal(ctx, "klasor-yeri", folder_name(&m.folder), "Vazgeç", |ui| {
            let c = pen(ui).c;
            wrapped(ui, "Bu klasör taşındıysa ya da adı değiştiyse yeni yerini seç; oturumların orada devam eder.");
            wrapped(ui, theme::sub(format!("Eski yeri: {}", m.folder)).color(c.muted));
            ui.add_space(12.0);
            folder_line(ui, &new, Some(folder), self.hwnd);
            if m.guess.as_deref() == Some(new.as_str()) {
                wrapped(ui, theme::sub(format!("Aynı adlı bir klasör bulundu: {new}")).color(c.muted));
            }
            let open: Vec<&str> = m.accounts.iter().filter_map(|a| v.transfer.account(a)).filter(|a| !a.lock.is_empty()).map(|a| a.label.as_str()).collect();
            if !open.is_empty() {
                ui.add_space(6.0);
                wrapped(ui, theme::sub(format!("{} şu an açık bir pencerede; orada pencere tamamen kapanınca değişir.", open.join(", "))).color(c.muted));
            }
            Confirm { label: "Düzelt".into(), act: Some(Act::Update), enabled: v.busy == 0 && !new.is_empty() }
        });
        if choice == Some(Choice::Ok) {
            self.model.resettle(folder_name(&m.folder).into(), m.folder.clone(), new, m.accounts.clone());
        }
        if choice.is_some() {
            self.settling = None;
        }
    }

    fn sync_row(&mut self, ui: &mut Ui, v: &ModelView, c: &TransferContext) {
        let t = &v.transfer;
        let pending = c.needs_sync();
        let (r, resp) = open_row(ui, 64.0, &c.title);
        let d = pen(ui);
        let (left, cy) = (r.left() + 22.0, r.center().y);
        let end = if pending { r.right() - ACT_WIDE - 18.0 } else { r.right() };
        let name = d.title(pos2(left, cy - 12.0), &c.title, end - left - PENCIL);
        if rename_button(ui, name, resp.contains_pointer(), v.busy == 0) {
            self.name_session(v, &c.id, "", &c.title);
        }
        let mut states: Vec<_> = c
            .copies
            .iter()
            .map(|x| {
                let dot = match x.status {
                    Status::Current => d.c.ok,
                    Status::Diverged | Status::Unknown => d.c.red,
                    Status::Cleared | Status::Sibling => d.c.muted,
                    Status::Behind | Status::Missing => d.c.late,
                };
                (dot, format!("{} {}", t.label(&x.account_id), state_text(x)))
            })
            .collect();
        // When not all fit, the outdated ones come first and the rest are counted; the tooltip
        // names them all.
        if states.iter().map(|s| 33.0 + d.width(&s.1, SUB, Weight::Regular)).sum::<f32>() - 20.0 > end - left {
            states.sort_by_key(|s| s.0 == d.c.ok);
        }
        let mut x = left;
        for (k, (dot, s)) in states.iter().enumerate() {
            let more = if k + 1 < states.len() { 36.0 } else { 0.0 };
            let w = 13.0 + d.width(s, SUB, Weight::Regular);
            if k > 0 && x + w + more > end {
                d.sub(pos2(x, cy + 13.0), LEFT, &format!("+{}", states.len() - k), 60.0);
                break;
            }
            x = d.state(pos2(x, cy + 13.0), *dot, s, end - x - more).right() + 20.0;
        }
        if resp.clicked() {
            self.model.read(c.title.clone(), c.id.clone(), String::new(), String::new());
        }
        resp.on_hover_ui(|ui| {
            ui.label(&c.title);
            ui.label(theme::sub(format!("{}\n{}", c.cwd, relative_time(c.last_activity))).color(d.c.muted));
            for (_, s) in &states {
                ui.label(theme::sub(s));
            }
            ui.label(theme::sub(READ_TIP).color(d.c.muted));
        });
        if pending {
            let b = Rect::from_min_size(pos2(r.right() - ACT_WIDE, cy - ACT_H / 2.0), vec2(ACT_WIDE, ACT_H));
            let waiting = c.copies.iter().any(|x| v.queue.iter().any(|q| q.concerns(&c.id, &x.account_id)));
            let label = if waiting { "Sırada" } else { "Senkronize et" };
            let tip = format!("Diğer hesapları {} hesabındaki sürüme getirir", t.label(&c.leader_account));
            if act_button(ui, b, Act::Update, label, v.busy == 0 && !waiting).on_hover_text(tip).clicked() {
                self.model.ask_sync(c.id.clone(), c.title.clone());
            }
        }
    }

    fn name_session(&mut self, v: &ModelView, context: &str, record: &str, name: &str) {
        let Some(c) = v.transfer.contexts.iter().find(|c| c.id == context) else { return };
        let accounts = match c.branches.iter().find(|b| b.key == record) {
            Some(b) => std::iter::once(&b.account_id).chain(&b.also_in).cloned().collect(),
            None => {
                // Of a copy that was picked, only those showing the very same conversation.
                let same = c.copies.iter().find(|x| x.key == record).map(|x| &x.cli_id);
                c.copies.iter().filter(|x| same.is_none_or(|s| *s == x.cli_id)).map(|x| x.account_id.clone()).collect()
            }
        };
        self.naming = Some(Naming { context: context.into(), record: record.into(), name: name.into(), accounts });
        self.rename_focus = true;
    }

    fn naming_dialog(&mut self, ctx: &Context, v: &ModelView) {
        let Some(n) = &mut self.naming else { return };
        let focus = std::mem::take(&mut self.rename_focus);
        let t = &v.transfer;
        let mut entered = false;
        let choice = modal(ctx, "oturum-adi", "Oturumun adını değiştir", "Vazgeç", |ui| {
            let r = ui.add(TextEdit::singleline(&mut n.name).char_limit(200).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            if focus {
                r.request_focus();
            }
            entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let muted = pen(ui).c.muted;
            let mut note = match n.accounts.as_slice() {
                [one] => format!("{} hesabının listesinde değişir.", t.label(one)),
                all => format!("Bu oturum {} hesapta var; adı hepsinde değişir.", all.len()),
            };
            let open: Vec<&str> = n.accounts.iter().filter(|a| t.account(a).is_some_and(|a| !a.lock.is_empty())).map(|a| t.label(a)).collect();
            if !open.is_empty() {
                note += &format!(" {} şu an açık bir pencerede; orada pencere tamamen kapanınca değişir.", open.join(", "));
            }
            wrapped(ui, theme::sub(note).color(muted));
            Confirm { label: "Kaydet".into(), act: None, enabled: v.busy == 0 && !clean(&n.name, 200).is_empty() }
        });
        let ok = v.busy == 0 && !clean(&n.name, 200).is_empty() && (entered || choice == Some(Choice::Ok));
        if ok && let Some(n) = self.naming.take() {
            self.model.rename_session(n.context, n.record, clean(&n.name, 200), n.accounts);
        } else if choice == Some(Choice::Cancel) {
            self.naming = None;
        }
    }

    pub fn dialogs(&mut self, ctx: &Context, v: &ModelView) {
        self.rename_dialog(ctx, v);
        self.naming_dialog(ctx, v);
        self.settle_dialog(ctx, v);
        let Some(d) = &v.dialog else { return };
        if let DialogBody::Read { context, account, record, words, talk } = &d.body {
            let listed = v.transfer.contexts.iter().any(|c| &c.id == context);
            let choice = modal_wide(ctx, "konusma", &d.title, ["Kapat", "Dosyaya kaydet…"], 660.0, d.serial, |ui| {
                conversation(ui, talk.as_ref(), words, d.serial);
                Confirm { label: if listed { "Adını değiştir" } else { "" }.into(), act: None, enabled: v.busy == 0 }
            });
            if choice == Some(Choice::Ok) {
                self.name_session(v, context, record, &d.title);
            }
            if choice == Some(Choice::Extra) {
                let (model, owner) = (self.model.clone(), self.hwnd);
                let (title, context, account, record) = (d.title.clone(), context.clone(), account.clone(), record.clone());
                on_shell_thread(move || {
                    if let Some(to) = shell::pick_file(owner, package::EXTENSION, Some(&title)) {
                        model.export(context, account, record, to);
                    }
                });
            }
            if choice.is_some() {
                self.model.close_dialog();
            }
            return;
        }
        if let DialogBody::Import { file, incoming } = &d.body {
            self.import_dialog(ctx, v, d, file, incoming.as_ref());
            return;
        }
        let title = match d.body {
            DialogBody::Conflict { .. } => "Yine de geri alınsın mı?",
            _ => &d.title,
        };
        let choice = modal(ctx, "aktarim", title, "Vazgeç", |ui| {
            let (label, act) = dialog_body(ui, d, &v.transfer);
            Confirm { label, act: Some(act), enabled: v.busy == 0 }
        });
        match choice {
            Some(Choice::Ok) => self.model.confirm_dialog(),
            Some(_) => self.model.close_dialog(),
            None => {}
        }
    }

    pub fn pick_import(&self) {
        let (model, owner) = (self.model.clone(), self.hwnd);
        on_shell_thread(move || {
            if let Some(file) = shell::pick_file(owner, package::EXTENSION, None) {
                model.ask_import(file);
            }
        });
    }

    fn import_dialog(&mut self, ctx: &Context, v: &ModelView, d: &Dialog, file: &Path, incoming: Option<&Result<Incoming, String>>) {
        let t = &v.transfer;
        let usable = |id: &str| t.account(id).is_some_and(|a| !a.no_org);
        if self.bringing.serial != d.serial {
            self.bringing = Bringing { serial: d.serial, ..Default::default() };
        }
        let incoming_ok = incoming.and_then(|i| i.as_ref().ok());
        if self.bringing.account.is_empty()
            && let Some(i) = incoming_ok
        {
            // Where it is listed already, else where the user works.
            let first = t.accounts.iter().map(|a| a.id.clone());
            let own = i.listed.iter().cloned().chain([self.settings.get().from]);
            self.bringing.account = own.chain(first).find(|a| usable(a)).unwrap_or_default();
            let same = Path::new(&i.from_cwd);
            if i.cwd.is_none() && on_local_drive(&i.from_cwd) && same.is_dir() {
                *self.bringing.folder.lock().unwrap_or_else(|e| e.into_inner()) = Some(same.into());
            }
        }
        let cwd = incoming_ok.and_then(|i| i.cwd.clone()).unwrap_or_else(|| chosen(&self.bringing.folder));
        let title = incoming_ok.map_or(&d.title, |i| &i.title);
        let choice = modal(ctx, "dosyadan", title, "Vazgeç", |ui| {
            let c = pen(ui).c;
            let none = Confirm { label: String::new(), act: None, enabled: false };
            let i = match incoming {
                None => {
                    ui.label(RichText::new("Dosya okunuyor…").color(c.muted));
                    return none;
                }
                Some(Err(e)) => {
                    notice(ui, c.red, e, None);
                    return none;
                }
                Some(Ok(i)) => i,
            };
            ui.label(theme::sub(format!("{} mesaj, son mesaj {}", i.message_count, relative_time(i.last_ts as f64))).color(c.muted));
            ui.add_space(8.0);
            let target = t.label(&self.bringing.account);
            let there = i.listed.contains(&self.bringing.account);
            wrapped(ui, match i.arrival {
                Arrival::New => "Bu konuşma bu bilgisayarda yok; eklenecek.".to_string(),
                Arrival::Newer => "Bu konuşma burada da var, dosyadaki daha ileride. Buradaki kaldığı yerden devam edecek; eski hâlinin bir yedeği saklanır, izinler yeniden sorulur.".into(),
                Arrival::Split => "Bu konuşma iki bilgisayarda ayrı ayrı devam etmiş. Dosyadaki, ayrı bir dal olarak eklenecek; buradaki değişmez.".into(),
                Arrival::Known if there => format!("Bu konuşma “{target}” hesabında zaten güncel."),
                Arrival::Known => format!("Bu konuşma bu bilgisayarda zaten güncel; yalnızca “{target}” hesabının listesine eklenecek."),
            });
            if i.arrival != Arrival::Known {
                ui.add_space(6.0);
                wrapped(ui, theme::sub("Yalnızca güvendiğin birinden gelen dosyayı ekle: Claude içindeki yazılara göre davranabilir.").color(c.muted));
            }
            ui.add_space(14.0);
            let r = field_line(ui, "Hesap");
            let left = r.left() + FIELD;
            let b = account_button(ui, left, r.center().y, "Eklenecek hesap", target, account_color(v, &self.bringing.account), r.right() - left);
            menu(&b, 230.0, |ui| {
                for a in t.accounts.iter().filter(|a| !a.no_org) {
                    if menu_item_with(ui, &a.label, &account_note(v, a)).clicked() {
                        self.bringing.account = a.id.clone();
                    }
                }
            });
            folder_line(ui, &cwd, i.cwd.is_none().then_some(&self.bringing.folder), self.hwnd);
            if i.cwd.is_none() {
                let there = if i.from_cwd.is_empty() { String::new() } else { format!(" Öbür bilgisayardaki yeri: {}", i.from_cwd) };
                wrapped(ui, theme::sub(format!("Konuşma bu klasörde devam eder.{there}")).color(c.muted));
            }
            if let Some(a) = t.account(&self.bringing.account).filter(|a| !a.lock.is_empty()) {
                ui.add_space(6.0);
                wrapped(ui, theme::sub(wait_note(&a.lock)).color(c.muted));
            }
            if i.arrival == Arrival::Known && there {
                return none;
            }
            let label = if i.arrival == Arrival::Newer { "Güncelle" } else { "Ekle" };
            let act = if i.arrival == Arrival::Newer { Act::Update } else { Act::Add };
            Confirm { label: label.into(), act: Some(act), enabled: v.busy == 0 && !cwd.is_empty() && usable(&self.bringing.account) }
        });
        if choice == Some(Choice::Ok) {
            self.model.import(file.into(), title.clone(), self.bringing.account.clone(), cwd);
        }
        if choice.is_some() {
            self.model.close_dialog();
        }
    }

    fn rename_dialog(&mut self, ctx: &Context, v: &ModelView) {
        let Some((id, name)) = &mut self.rename else { return };
        let focus = std::mem::take(&mut self.rename_focus);
        let mut entered = false;
        let choice = modal(ctx, "hesap-adi", "Hesaba ad ver", "Vazgeç", |ui| {
            let r = ui.add(TextEdit::singleline(name).hint_text("ör. Kişisel").char_limit(60).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            if focus {
                r.request_focus();
            }
            entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let muted = pen(ui).c.muted;
            wrapped(ui, theme::sub("Bu ad yalnızca Twinpane'de görünür. Boş bırakırsan kaldırılır.").color(muted));
            Confirm { label: "Kaydet".into(), act: None, enabled: v.busy == 0 }
        });
        if v.busy == 0 && (entered || choice == Some(Choice::Ok)) {
            self.model.set_account_name(id.clone(), name.clone());
            self.rename = None;
        } else if choice == Some(Choice::Cancel) {
            self.rename = None;
        }
    }
}

pub const READ_TIP: &str = "Tıkla, içini oku.";

/// `words` are marked; `serial`: the dialog, which goes to the asked entry once.
fn conversation(ui: &mut Ui, talk: Option<&Result<Arc<Conversation>, String>>, words: &str, serial: u64) {
    let c = pen(ui).c;
    let talk = match talk {
        None => {
            ui.label(RichText::new("Açılıyor…").color(c.muted));
            return;
        }
        Some(Err(e)) => {
            notice(ui, c.red, e, None);
            return;
        }
        Some(Ok(t)) => t,
    };
    if talk.entries.is_empty() {
        wrapped(ui, "Bu konuşmada okunacak bir yazı yok.");
    }
    ui.spacing_mut().item_spacing.y = 4.0;
    for (i, e) in talk.entries.iter().enumerate() {
        if i > 0 {
            ui.add_space(16.0);
        }
        if let Some((_, n)) = talk.gaps.iter().find(|g| g.0 == i) {
            let text = if i == 0 { format!("Bundan önce {n} mesaj daha var.") } else { format!("Aradaki {n} mesaj gösterilmiyor; sonu aşağıda.") };
            ui.label(theme::sub(text).color(c.late));
            ui.add_space(16.0);
        }
        let (who, col) = if e.role == Role::User { ("Sen", c.blue) } else { ("Yanıt", c.muted) };
        let head = ui.horizontal(|ui| {
            ui.label(RichText::new(who).font(theme::font(SUB, Weight::Bold)).color(col));
            ui.label(theme::sub(relative_time(e.ts as f64)).color(c.muted));
        });
        let gone_to = egui::Id::unique("okunan-yer");
        if talk.focus == Some(i) && ui.data(|d| d.get_temp::<u64>(gone_to)) != Some(serial) {
            ui.data_mut(|d| d.insert_temp(gone_to, serial));
            ui.scroll_to_rect(head.response.rect, Some(egui::Align::Min));
        }
        if words.is_empty() {
            wrapped(ui, RichText::new(&e.text).size(theme::BUTTON));
        } else {
            wrapped(ui, marked(&e.text, words, theme::font(theme::BUTTON, Weight::Regular), c.text, c.accent));
        }
    }
    if let Some((_, n)) = talk.gaps.iter().find(|g| g.0 == talk.entries.len()) {
        ui.add_space(16.0);
        ui.label(theme::sub(format!("Bundan sonra {n} mesaj daha var.")).color(c.late));
    }
}

/// Width of the names in front of a dialog's fields.
const FIELD: f32 = 84.0;

fn field_line(ui: &mut Ui, name: &str) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    pen(ui).sub(r.left_center(), LEFT, name, FIELD - 4.0);
    r
}

/// A project folder, and if `choose` a button to pick another one.
fn folder_line(ui: &mut Ui, cwd: &str, choose: Option<&Folder>, owner: isize) {
    let r = field_line(ui, "Proje");
    let c = pen(ui).c;
    let left = r.left() + FIELD;
    let w = if choose.is_some() { 104.0 } else { 0.0 };
    let (text, col) = if cwd.is_empty() { ("Klasör seçilmedi", c.late) } else { (folder_name(cwd), c.text) };
    let shown = pen(ui).put(pos2(left, r.center().y), LEFT, text, theme::BUTTON, Weight::Regular, col, r.right() - left - w);
    ui.interact(shown, ui.scope_id().with("proje"), Sense::hover()).on_hover_text(if cwd.is_empty() { text } else { cwd });
    let Some(folder) = choose else { return };
    let b = Rect::from_min_max(pos2(r.right() - 96.0, r.top() + 2.0), pos2(r.right(), r.bottom() - 2.0));
    if quiet_button(ui, b, "Klasör seç", c.blue, true).clicked() {
        let (folder, ctx) = (folder.clone(), ui.ctx().clone());
        on_shell_thread(move || {
            if let Some(p) = shell::pick_folder(owner, "Proje klasörünü seç") {
                *folder.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
                ctx.request_repaint();
            }
        });
    }
}

/// "Kişisel → İş"
fn route_line(ui: &mut Ui, from: &str, to: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let d = pen(ui);
    let half = r.width() / 2.0 - 30.0;
    let x = d.sub(r.left_center(), LEFT, from, half).right();
    d.arrow(pos2(x + 17.0, r.center().y), 6.0, Stroke::new(1.3, d.c.muted));
    d.sub(pos2(x + 34.0, r.center().y), LEFT, to, half);
}

/// Explains what will happen; returns the ok button's label ("" = nothing to do) and look
/// (a warning one if something would be hidden).
fn dialog_body(ui: &mut Ui, d: &Dialog, t: &TransferState) -> (String, Act) {
    let none = (String::new(), Act::Send);
    let c = pen(ui).c;
    let checking = |ui: &mut Ui| {
        ui.label(RichText::new("Kontrol ediliyor…").color(c.muted));
    };
    match &d.body {
        DialogBody::Send { route: Route { from, to, .. }, preview } => {
            route_line(ui, t.label(from), t.label(to));
            let p = match preview {
                None => {
                    checking(ui);
                    return none;
                }
                Some(Err(e)) => {
                    notice(ui, c.red, e, None);
                    return none;
                }
                Some(Ok(p)) => p,
            };
            let to_label = t.label(to);
            let danger = p.lost_count > 0 || p.target_newer;
            let (ok, act) = match p.mode {
                Mode::Same => {
                    wrapped(ui, "Bu bağlam iki hesapta zaten aynı; yapılacak bir şey yok.");
                    return none;
                }
                Mode::TargetAhead => {
                    wrapped(ui, format!("“{to_label}” hesabındaki kopya aynı konuşmanın daha ileri bir hâli; yapılacak bir şey yok. Ters yönde aktarmak istiyorsan yönü değiştir."));
                    return none;
                }
                Mode::Copy => {
                    wrapped(ui, format!("Bu bağlam “{to_label}” hesabına kopyalanacak."));
                    ("Aktar", Act::Send)
                }
                Mode::Overwrite => {
                    let gain = if p.new_count > 0 { format!(" {} yeni mesaj gelecek.", p.new_count) } else { String::new() };
                    wrapped(ui, format!("“{to_label}” hesabındaki kopya bu sürüme güncellenecek.{gain}"));
                    if p.lost_count > 0 {
                        notice(ui, c.late, &format!("Hedefteki kopyada bu sürümde olmayan mesajlar var; {}", lost_text(p.lost_count)), None);
                    } else if p.target_newer {
                        notice(ui, c.late, "Hedefteki kopya daha yeni. Gerekirse “Geri al” ile dönebilirsin.", None);
                    }
                    if p.left_count > 0 {
                        notice(ui, c.late, &left_text(t.label(from), to_label, p.left_count), None);
                    }
                    (if p.lost_count > 0 { "Üzerine yaz" } else { "Güncelle" }, if danger { Act::Overwrite } else { Act::Update })
                }
            };
            if let Some(a) = t.account(to).filter(|a| !a.lock.is_empty() && !a.no_org) {
                notice(ui, c.late, &wait_note(&a.lock), None);
                return (WAIT.into(), act);
            }
            (ok.into(), act)
        }
        DialogBody::Sync { status, .. } => {
            let st = match status {
                None => {
                    checking(ui);
                    return none;
                }
                Some(Err(e)) => {
                    notice(ui, c.red, e, None);
                    return none;
                }
                Some(Ok(s)) => s,
            };
            let stale: Vec<_> = st.stale().collect();
            if stale.is_empty() {
                wrapped(ui, "Bütün kopyalar zaten güncel.");
                return none;
            }
            if stale.iter().any(|r| r.status == Status::Unknown) {
                notice(ui, c.red, "Bir kopyanın konuşma dosyası şu an okunamıyor; biraz sonra tekrar dene.", None);
                return none;
            }
            let names: Vec<&str> = stale.iter().map(|r| t.label(&r.account_id)).collect();
            wrapped(ui, format!("Güncel kopya “{}” hesabında. {} bu sürüme yönlendirilecek.", t.label(&st.leader_account_id), names.join(", ")));
            let mut danger = false;
            for r in stale.iter().filter(|r| r.status == Status::Diverged) {
                danger = true;
                notice(ui, c.late, &format!("{} hesabındaki kopyada güncel sürümde olmayan mesajlar var; {}", t.label(&r.account_id), lost_text(r.extra_count)), None);
            }
            for r in stale.iter().filter(|r| r.left_count > 0) {
                notice(ui, c.late, &left_text(t.label(&st.leader_account_id), t.label(&r.account_id), r.left_count), None);
            }
            let locked: Vec<&TransferAccount> = stale.iter().filter_map(|r| t.account(&r.account_id)).filter(|a| !a.lock.is_empty()).collect();
            for a in &locked {
                notice(ui, c.late, &wait_note(&a.lock), None);
            }
            (if locked.len() == stale.len() { WAIT } else { "Senkronize et" }.into(), if danger { Act::Overwrite } else { Act::Update })
        }
        DialogBody::Read { .. } | DialogBody::Import { .. } => none,
        DialogBody::Conflict { .. } => {
            wrapped(ui, "Bu işlemden sonra Desktop ilgili kaydı değiştirmiş. Geri alınırsa Desktop'ın sonraki değişiklikleri kaybolur.");
            if !d.title.is_empty() {
                ui.add(Label::new(theme::sub(&d.title).color(c.muted)).truncate());
            }
            ("Yine de geri al".into(), Act::Overwrite)
        }
    }
}

//! Profile list, its menu and dialogs.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Context, Label, Rect, RichText, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2};

use super::theme::{self, ACT_H, BODY, BUTTON, DIAL_W, TITLE, Weight, hex_color};
use super::widgets::{
    Act, Choice, Confirm, LEFT, accent_button, empty, limit_opens, menu, menu_item, modal, more_button, narrow, notice, page, pen, quiet_button, relative_time, PENCIL, rename_button, row, section, section_gap, wrapped,
};
use crate::app::model::{AppModel, ModelView};
use crate::app::shell::AppShell;
use crate::core::paths::name_of;
use crate::core::profile_service::{LinkState, PALETTE, ProfileView};
use crate::core::time::now_ms;
use crate::core::transfer::limits::describe_limit;
use crate::core::usage::FIVE_HOURS;
use crate::platform::{links, on_shell_thread, shell};

enum Dialog {
    New { color: usize, open_after: bool },
    Rename { id: String },
    AccountName { account: String },
    Adopt { dir: PathBuf },
    /// How to sign in with Google in a profile.
    Google,
    Delete { id: String, title: String, dir: PathBuf, delete_folder: bool },
}

pub struct ProfilesView {
    model: Arc<AppModel>,
    hwnd: isize,
    dialog: Option<Dialog>,
    name: String,
    /// The dialog was just opened: put the cursor in its text field.
    focus: bool,
    /// Folder chosen in the picker, which runs on its own thread.
    picked: Arc<Mutex<Option<PathBuf>>>,
    /// Twinpane opens Claude's links; when that was last looked up.
    links: bool,
    looked: f64,
}

fn link_note(p: &ProfileView) -> Option<&'static str> {
    match p.link {
        _ if p.is_main => None,
        _ if p.folder_missing => Some("Klasör bulunamadı"),
        LinkState::OwnFolder => Some("Bağlam listesi ayrı: pencereyi kapatıp “Bağlantıyı onar”"),
        LinkState::WrongTarget => Some("Bağlam listesi başka bir klasöre bağlı: “Bağlantıyı onar”"),
        _ => None,
    }
}

fn swatch(ui: &mut Ui, color: &str, size: f32, selected: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    r.widget_info(|| WidgetInfo::selected(egui::Role::RadioButton, true, selected, "Renk"));
    let d = pen(ui);
    d.circle(rect.center(), size / 2.0 - 4.0, hex_color(color));
    if selected || r.hovered() || r.has_focus() {
        d.ring(rect.center(), size / 2.0 - 1.0, Stroke::new(1.5, if selected { d.c.text } else { d.c.muted }));
    }
    r.clicked()
}

/// Profiles can be added: Desktop's own folder is known.
pub fn ready(v: &ModelView) -> bool {
    v.loaded && v.snap.main_dir.is_some()
}

impl ProfilesView {
    pub fn new(model: Arc<AppModel>, hwnd: isize) -> Self {
        ProfilesView { model, hwnd, dialog: None, name: String::new(), focus: false, picked: Arc::default(), links: false, looked: f64::MIN }
    }

    fn open_dialog(&mut self, d: Dialog, name: &str) {
        self.dialog = Some(d);
        self.name = name.into();
        self.focus = true;
    }

    /// Whether Google sign-in works in profiles. The user changes it outside this app.
    pub fn google_works(&mut self, ctx: &Context) -> bool {
        let now = ctx.input(|i| i.time);
        if now - self.looked >= 1.0 {
            (self.links, self.looked) = (links::is_default(), now);
        }
        self.links
    }

    pub fn google(&mut self) {
        self.open_dialog(Dialog::Google, "");
    }

    pub fn new_profile(&mut self, v: &ModelView) {
        self.open_dialog(Dialog::New { color: (v.snap.profiles.len() + 1) % PALETTE.len(), open_after: true }, "");
    }

    pub fn pick_folder(&self, ctx: &Context) {
        let (picked, ctx, owner) = (self.picked.clone(), ctx.clone(), self.hwnd);
        on_shell_thread(move || {
            *picked.lock().unwrap_or_else(|e| e.into_inner()) = shell::pick_folder(owner, "Claude Desktop veri klasörünü seç");
            ctx.request_repaint();
        });
    }

    pub fn draw(&mut self, ui: &mut Ui, v: &ModelView, shell: &AppShell) {
        if !v.loaded {
            empty(ui, "Claude pencereleri aranıyor…", "");
            return;
        }
        // Few profiles: taller rows, closer to the middle of the window.
        let n = v.snap.profiles.len();
        let few = n <= 5 && !narrow(ui) && ui.ctx().content_rect().height() > 600.0;
        page(ui, 640.0, |ui| {
            let c = pen(ui).c;
            let top = ui.cursor().top();
            for dir in &v.snap.unknown_running {
                if notice(ui, c.blue, &format!("Listede olmayan bir Claude penceresi açık: {}", dir.display()), Some("Listeye ekle")) {
                    self.open_dialog(Dialog::Adopt { dir: dir.clone() }, &name_of(dir));
                }
            }
            for p in v.snap.profiles.iter().filter(|p| p.needs_move && !p.folder_missing) {
                let why = format!("“{}” penceresinde yapılanları Claude kaydedemiyor; bu yüzden diğer hesaplara aktarılamıyorlar.", p.name);
                if p.running {
                    notice(ui, c.late, &format!("{why} Düzeltmek için o pencereyi tamamen kapat (tepsideki simgesinden Quit)."), None);
                } else if notice(ui, c.late, &format!("{why} Klasörü uygun bir yere taşımak bunu düzeltir; girişin korunur."), Some("Düzelt")) {
                    self.model.relocate(p.id.clone());
                }
            }
            let (open, closed): (Vec<_>, Vec<_>) = v.snap.profiles.iter().partition(|p| p.running);
            let h = if few { 72.0 } else { 58.0 };
            let groups = if open.is_empty() || closed.is_empty() { 1.0 } else { 2.0 };
            let used = ui.cursor().top() - top + n as f32 * h + groups * 34.0 + (groups - 1.0) * 28.0 + if n <= 1 { 170.0 } else { 0.0 };
            ui.add_space(((ui.clip_rect().height() - used) * 0.36).max(10.0));
            for (name, col, list) in [("Açık", c.green, &open), ("Kapalı", c.muted, &closed)] {
                if list.is_empty() {
                    continue;
                }
                if name == "Kapalı" && !open.is_empty() {
                    section_gap(ui);
                }
                section(ui, name, col);
                for p in list {
                    ui.push_id(&p.id, |ui| self.row(ui, p, v, shell, h));
                }
            }
            if n <= 1 {
                ui.add_space(44.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Henüz başka profil yok").font(theme::font(BODY, Weight::Medium)));
                    ui.add_space(6.0);
                    ui.label(theme::sub("Her profil ayrı bir Claude penceresi ve ayrı bir giriştir; hepsi aynı anda açık durabilir.").color(c.muted));
                    ui.add_space(18.0);
                    let (r, _) = ui.allocate_exact_size(vec2(124.0, 36.0), Sense::hover());
                    if accent_button(ui, r, "Yeni profil", ready(v)).clicked() {
                        self.new_profile(v);
                    }
                });
            }
        });
    }

    fn row(&mut self, ui: &mut Ui, p: &ProfileView, v: &ModelView, shell: &AppShell, h: f32) {
        let (r, resp) = row(ui, h, &p.name);
        let d = pen(ui);
        let cy = r.center().y;
        let at = pos2(r.left() + 9.0, cy);
        if p.running {
            d.circle(at, 9.0, d.c.bg.lerp_to_gamma(d.c.ok, 0.28));
            d.circle(at, 5.0, d.c.ok);
        } else {
            d.ring(at, 4.5, Stroke::new(1.8, hex_color(&p.color)));
        }
        let more = more_button(ui, pos2(r.right() - 10.0, cy), &format!("{} menüsü", p.name));
        menu(&more, 236.0, |ui| self.menu(ui, p, shell));
        let label = if p.running { "Öne getir" } else { "Aç" };
        let b = Rect::from_center_size(pos2(r.right() - 80.0, cy), vec2(92.0, ACT_H));
        if quiet_button(ui, b, label, d.c.text, v.busy == 0 && !p.folder_missing).clicked() {
            self.model.open(p.id.clone());
        }

        let limits = v.limits.get(&p.account_id).map_or(&[][..], |l| l);
        // A folder that needs attention comes first; its note takes the space.
        let note = link_note(p);
        let usage = v.usage.get(&p.account_id).filter(|_| note.is_none());
        let old = usage.is_some_and(|u| now_ms() - u.at_ms > FIVE_HOURS);
        let x = r.left() + 34.0;
        let mut right = b.left() - 12.0;
        if let Some(u) = usage {
            right = b.left() - 2.0 * DIAL_W + 4.0;
            for (i, (percent, name, limit)) in [(u.five_hour, "5 saat", "five_hour"), (u.week, "hafta", "seven_day")].into_iter().enumerate() {
                let full = limits.iter().any(|l| l.limit == limit);
                let percent = if full { Some(100.0) } else { percent };
                let (tone, ink) = match percent {
                    Some(100.0..) => (d.c.red, d.c.text),
                    _ if old => (d.c.muted, d.c.muted),
                    Some(theme::NEARLY_FULL..) => (d.c.late, d.c.text),
                    _ => (d.c.ok, d.c.text),
                };
                let left = right + i as f32 * DIAL_W;
                d.dial(pos2(left + 13.0, cy), percent.unwrap_or(0.0), tone);
                let value = percent.map_or("–".into(), |p| format!("%{p:.0}"));
                d.put(pos2(left + 35.0, cy - 10.0), LEFT, &value, BUTTON, Weight::Medium, ink, 60.0);
                d.sub(pos2(left + 35.0, cy + 11.0), LEFT, name, 60.0);
            }
            let area = Rect::from_min_max(pos2(right, cy - 22.0), pos2(b.left() - 4.0, cy + 22.0));
            let tip = format!(
                "Claude'un bu bilgisayara yazdığı son bilgi: {}.\nYalnızca bu hesabın penceresi açıkken yenilenir.",
                relative_time(u.at_ms as f64)
            );
            let resp = ui.interact(area, ui.scope_id().with("kullanim"), Sense::hover());
            resp.widget_info(|| {
                let say = |p: Option<f32>| p.map_or("bilinmiyor".into(), |p| format!("yüzde {p:.0}"));
                WidgetInfo::labeled(egui::Role::Label, true, format!("5 saatlik kullanım {}, haftalık kullanım {}", say(u.five_hour), say(u.week)))
            });
            resp.on_hover_text(tip);
            right -= 14.0;
        }
        let max = right - x;
        let col = if p.running { d.c.text } else { d.c.text.lerp_to_gamma(d.c.muted, 0.45) };
        let name = d.put(pos2(x, cy - 11.0), LEFT, &p.name, if h > 60.0 { TITLE } else { BODY }, Weight::Medium, col, max - PENCIL);
        if rename_button(ui, name, resp.contains_pointer(), v.busy == 0) {
            self.open_dialog(Dialog::Rename { id: p.id.clone() }, &p.name);
        }
        let account = match usage {
            _ if p.account_id.is_empty() => "Henüz giriş yapılmadı".into(),
            Some(u) if old && limits.is_empty() => format!("{}, {}", p.account_label, relative_time(u.at_ms as f64)),
            _ => p.account_label.clone(),
        };
        let limit = limits.iter().max_by_key(|l| l.resets_ms);
        let state = match (note, limit) {
            (Some(n), _) => Some((d.c.late, n.to_string(), n.to_string())),
            (None, Some(l)) => Some((
                d.c.red,
                if usage.is_some() { limit_opens(l) } else { format!("limit dolu, {}", limit_opens(l)) },
                format!(
                    "{}\nBu hesap son kullanıldığında limit doldu. Bilgi konuşma kayıtlarından okunur.",
                    limits.iter().map(|l| describe_limit(l, now_ms())).collect::<Vec<_>>().join("\n")
                ),
            )),
            _ => None,
        };
        let s = d.sub(pos2(x, cy + 12.0), LEFT, &account, if state.is_some() { max * if usage.is_some() { 0.34 } else { 0.45 } } else { max });
        if let Some((dot, text, tip)) = state {
            let t = d.state(pos2(s.right() + 16.0, cy + 12.0), dot, &text, x + max - s.right() - 16.0);
            ui.interact(t.expand(6.0), ui.scope_id().with("durum"), Sense::hover()).on_hover_text(tip);
        }
    }

    fn menu(&mut self, ui: &mut Ui, p: &ProfileView, shell: &AppShell) {
        let exists = !p.folder_missing;
        if menu_item(ui, "Yeniden adlandır", true).clicked() {
            self.open_dialog(Dialog::Rename { id: p.id.clone() }, &p.name);
        }
        if !p.is_main {
            ui.menu_button("Renk", |ui| {
                ui.set_max_width(4.0 * 34.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for c in PALETTE {
                        if swatch(ui, c, 28.0, c == p.color) {
                            self.model.set_color(p.id.clone(), c.to_string());
                            ui.close();
                        }
                    }
                });
            });
        }
        if menu_item(ui, "Hesaba ad ver", !p.account_id.is_empty()).clicked() {
            let unnamed = p.account_label.starts_with("Hesap ");
            self.open_dialog(Dialog::AccountName { account: p.account_id.clone() }, if unnamed { "" } else { &p.account_label });
        }
        if menu_item(ui, "Masaüstü kısayolu oluştur", exists).clicked() {
            shell.make_shortcut(p);
        }
        if menu_item(ui, "Klasörü aç", exists).clicked() {
            let dir = p.data_dir.clone();
            on_shell_thread(move || shell::open_folder(&dir));
        }
        if !p.is_main {
            if !matches!(p.link, LinkState::Ok | LinkState::NoMain) && menu_item(ui, "Bağlantıyı onar", true).clicked() {
                self.model.repair(p.id.clone());
            }
            ui.add_space(10.0);
            if ui.button(RichText::new("Sil…").color(pen(ui).c.red)).clicked() {
                self.open_dialog(Dialog::Delete { id: p.id.clone(), title: p.name.clone(), dir: p.data_dir.clone(), delete_folder: false }, "");
            }
        }
    }

    pub fn dialogs(&mut self, ctx: &Context, v: &ModelView, shell: &AppShell) {
        if let Some(dir) = self.picked.lock().unwrap_or_else(|e| e.into_inner()).take() {
            self.dialog = Some(Dialog::Adopt { dir: dir.clone() });
            self.name = name_of(&dir);
            self.focus = true;
        }
        if self.dialog.is_none() {
            return;
        }
        let google = self.google_works(ctx);
        let Some(d) = &mut self.dialog else { return };
        let (name, focus) = (&mut self.name, std::mem::take(&mut self.focus));
        let mut submit = false;
        let mut input = |ui: &mut Ui, hint: &str| {
            let r = ui.add(TextEdit::singleline(name).hint_text(hint).char_limit(60).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            if focus {
                r.request_focus();
            }
            submit = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            !name.trim().is_empty()
        };
        let title = match d {
            Dialog::New { .. } => "Yeni profil",
            Dialog::Rename { .. } => "Yeniden adlandır",
            Dialog::AccountName { .. } => "Hesaba ad ver",
            Dialog::Adopt { .. } => "Listeye ekle",
            Dialog::Google => "Google ile giriş",
            Dialog::Delete { .. } => "Profili sil",
        };
        let mut can_submit = false;
        let choice = modal(ctx, "profil", title, "Vazgeç", |ui| {
            let muted = pen(ui).c.muted;
            let (label, act, valid) = match d {
                Dialog::New { color, open_after } => {
                    let valid = input(ui, "Profil adı, ör. İş hesabı");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (i, c) in PALETTE.iter().enumerate() {
                            if swatch(ui, c, 30.0, i == *color) {
                                *color = i;
                            }
                        }
                    });
                    ui.checkbox(open_after, "Oluşturunca aç");
                    let how = if google {
                        "Açılan pencerede Google ile ya da e-postana gelen kodla giriş yap."
                    } else {
                        "Açılan pencerede e-postana gelen kodla giriş yap. Google düğmesini kullanmak istersen önce Menü'den “Google ile giriş”i aç."
                    };
                    wrapped(ui, theme::sub(how).color(muted));
                    ("Oluştur", None, valid)
                }
                Dialog::Rename { .. } => ("Kaydet", None, input(ui, "Profil adı")),
                Dialog::AccountName { .. } => {
                    input(ui, "ör. Kişisel");
                    wrapped(ui, theme::sub("Bu ad yalnızca Twinpane'de görünür. Boş bırakırsan kaldırılır.").color(muted));
                    ("Kaydet", None, true)
                }
                Dialog::Adopt { dir } => {
                    wrapped(ui, theme::sub(dir.display().to_string()).color(muted));
                    let valid = input(ui, "Profil adı, ör. İkinci pencere");
                    let late = pen(ui).c.late;
                    notice(ui, late, "Yalnızca kendi Claude pencerelerinin klasörünü ekle. Başkasından gelen bir klasör, açılınca bilgisayarında program çalıştırabilir.", None);
                    ("Ekle", None, valid)
                }
                Dialog::Google => {
                    if google {
                        wrapped(ui, "Açık: profil pencerelerinde “Google ile devam et” çalışır.");
                        wrapped(ui, theme::sub("Kapatmak için Windows ayarındaki CLAUDE satırında yeniden Claude'u seç. Twinpane'i silmeden önce de bunu yap.").color(muted));
                    } else {
                        wrapped(ui, "Google girişinin sonucunu Windows her zaman ana Claude penceresine verir. Twinpane'i varsayılan seçersen onu doğru pencereye iletir.");
                        wrapped(ui, "Açılan Windows ayarında CLAUDE satırına tıkla, Twinpane'i seç ve onayla.");
                        wrapped(ui, theme::sub("Seçmezsen profillerde e-postana gelen kodla girersin. Ana pencerede Google her durumda çalışır.").color(muted));
                    }
                    wrapped(ui, theme::sub("Twinpane giriş bilgisini yalnızca iletir; kaydetmez. Diğer Claude bağlantıları eskisi gibi ana pencerede açılır.").color(muted));
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                    ("Windows ayarını aç", None, true)
                }
                Dialog::Delete { title, dir, delete_folder, .. } => {
                    ui.add(Label::new(format!("“{title}”")).truncate());
                    for (on, label, note) in [
                        (false, "Yalnızca listeden kaldır", "Klasörü ve girişi kalır; “Klasör ekle…” ile geri eklenebilir."),
                        (true, "Klasörünü de sil", "Bu profildeki giriş silinir. Bağlamların silinmez, diğer pencerelerde durur."),
                    ] {
                        ui.radio_value(delete_folder, on, label);
                        egui::Frame::new().inner_margin(egui::Margin { left: 24, ..Default::default() }).show(ui, |ui| wrapped(ui, theme::sub(note).color(muted)));
                    }
                    wrapped(ui, theme::sub(dir.display().to_string()).color(muted));
                    (if *delete_folder { "Klasörüyle sil" } else { "Listeden kaldır" }, delete_folder.then_some(Act::Remove), true)
                }
            };
            can_submit = valid && v.busy == 0;
            Confirm { label: label.into(), act, enabled: can_submit }
        });
        if matches!(d, Dialog::Google) && choice == Some(Choice::Ok) {
            shell.choose_links(); // stays open: it shows what to do there, and then that it works
            return;
        }
        let accepted = can_submit && (choice == Some(Choice::Ok) || submit);
        if !accepted && choice != Some(Choice::Cancel) {
            return;
        }
        let name = std::mem::take(&mut self.name);
        let Some(d) = self.dialog.take().filter(|_| accepted) else { return };
        match d {
            Dialog::New { color, open_after } => self.model.create(name, PALETTE[color].into(), open_after),
            Dialog::Rename { id } => self.model.rename(id, name),
            Dialog::AccountName { account } => self.model.set_account_name(account, name),
            Dialog::Adopt { dir } => self.model.adopt(name, dir),
            Dialog::Google => {}
            Dialog::Delete { id, delete_folder, .. } => self.model.remove(id, delete_folder),
        }
    }
}

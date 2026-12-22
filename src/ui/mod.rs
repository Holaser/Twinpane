//! The window: top row, general menu, notices, toast; the screens are in their own modules.
mod profiles;
mod recover;
mod search;
pub mod theme;
mod transfer;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align2, CentralPanel, Margin, Panel, Rect, RichText, Role, Sense, Ui, pos2, vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::app::model::{AppModel, ModelView};
use crate::app::settings::SharedSettings;
use crate::app::shell::AppShell;
use theme::{ACT_H, BUTTON, TITLE, TOP_H, Weight, pal};
use widgets::{LEFT, accent_button, column, menu, menu_item, menu_item_with, more_button, narrow, notice, pen, quiet_button, wrapped};

pub struct AppView {
    model: Arc<AppModel>,
    shell: AppShell,
    settings: SharedSettings,
    profiles: profiles::ProfilesView,
    transfer: transfer::TransferView,
    recover: recover::RecoverView,
    search: search::SearchView,
    toast_seen: u64,
    toast_until: f64,
    /// The last frame drew something; a window hidden in the tray only runs `logic`.
    drawn: bool,
    hwnd: isize,
    /// Theme the title bar was last coloured for.
    caption_dark: Option<bool>,
    /// How much larger the window's size makes everything now.
    grown: f32,
}

impl AppView {
    pub fn new(model: Arc<AppModel>, shell: AppShell, settings: SharedSettings, hwnd: isize) -> Self {
        AppView {
            profiles: profiles::ProfilesView::new(model.clone(), hwnd),
            transfer: transfer::TransferView::new(model.clone(), settings.clone(), hwnd),
            recover: recover::RecoverView::new(model.clone(), settings.clone()),
            search: search::SearchView::new(model.clone()),
            model,
            shell,
            settings,
            toast_seen: 0,
            toast_until: 0.0,
            drawn: true,
            hwnd,
            caption_dark: None,
            grown: 1.0,
        }
    }

    /// Everything grows with a large window. Kept apart from the zoom the user sets (Ctrl +/-).
    fn grow(&mut self, ctx: &egui::Context) {
        let size = ctx.content_rect().size() * self.grown / theme::GROW_FROM;
        // In steps: text is drawn anew for every size.
        let grown = ((size.min_elem() * 20.0).floor() / 20.0).clamp(1.0, theme::GROW);
        if grown != self.grown {
            ctx.set_zoom_factor(ctx.zoom_factor() / self.grown * grown);
            self.grown = grown;
        }
    }

    fn top(&mut self, ui: &mut Ui, v: &ModelView) {
        let s = self.settings.get();
        let d = pen(ui);
        let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOP_H), Sense::hover());
        let cy = full.top() + 34.0;

        let late = transfer::pending_sync_count(v, s.show_side);
        let tabs = [
            ("Profiller", String::new()),
            ("Aktarım", String::new()),
            ("Güncellik", if late > 0 { format!("{late} bağlamın eski kopyası var") } else if !v.transfer.moved.is_empty() { "Proje klasörü yerinde olmayan oturumlar var".into() } else { String::new() }),
            ("Kayıp", if v.transfer.orphans.is_empty() { String::new() } else { format!("Hiçbir listede görünmeyen {} konuşma", v.transfer.orphans.len()) }),
        ];
        let widths = tabs.each_ref().map(|t| d.width(t.0, BUTTON, Weight::Medium));
        const GAP: f32 = 30.0;
        let mut x = full.left() + 24.0;
        if !narrow(ui) {
            let logo = Rect::from_center_size(pos2(full.left() + 38.0, cy), vec2(24.0, 24.0));
            d.logo(logo);
            d.put(pos2(logo.right() + 10.0, cy), LEFT, "Twinpane", TITLE - 1.0, Weight::Bold, d.c.text, 120.0);
            x = full.center().x - (widths.iter().sum::<f32>() + GAP * 3.0) / 2.0;
        }
        for (i, ((name, note), w)) in tabs.iter().zip(widths).enumerate() {
            let on = s.tab == i;
            let area = Rect::from_center_size(pos2(x + w / 2.0, cy), vec2(w + GAP - 6.0, ACT_H));
            let r = ui.interact(area, ui.scope_id().with(("sekme", i)), Sense::click());
            r.widget_info(|| egui::WidgetInfo::selected(Role::Tab, true, on, if note.is_empty() { name.to_string() } else { format!("{name}: {note}") }));
            let strength = ui.ctx().animate_bool(r.id.with("renk"), on || r.hovered());
            d.put(pos2(x, cy), LEFT, name, BUTTON, if on { Weight::Medium } else { Weight::Regular }, d.c.muted.lerp_to_gamma(d.c.text, strength), 200.0);
            if !note.is_empty() {
                d.circle(pos2(x + w + 6.0, cy - 6.0), 2.6, d.c.late);
            }
            if on || r.has_focus() {
                d.bar(Rect::from_center_size(pos2(x + w / 2.0, cy + 19.0), vec2(16.0, 2.0)), if on { d.c.text } else { d.c.muted });
            }
            if r.clicked() && !on {
                self.settings.update(|s| s.tab = i);
            }
            if !note.is_empty() {
                r.on_hover_text(note);
            }
            x += w + GAP;
        }

        let more = more_button(ui, pos2(full.right() - 38.0, cy), "Menü");
        menu(&more, 250.0, |ui| self.general_menu(ui, v));
        let right = full.right() - 62.0;
        let button = |w: f32| Rect::from_min_max(pos2(right - w, cy - ACT_H / 2.0), pos2(right, cy + ACT_H / 2.0));
        if s.tab == 0 {
            if accent_button(ui, button(112.0), "Yeni profil", profiles::ready(v)).clicked() {
                self.profiles.new_profile(v);
            }
        } else if quiet_button(ui, button(92.0), if v.scanning { "Taranıyor…" } else { "Yenile" }, d.c.muted, !v.scanning).clicked() {
            self.model.transfer_refresh();
        }
        if s.tab != 0 {
            let b = Rect::from_min_size(pos2(right - 92.0 - 58.0, cy - ACT_H / 2.0), vec2(58.0, ACT_H));
            if quiet_button(ui, b, "Ara", d.c.muted, v.transfer.loaded).on_hover_text("Konuşmalarda ara (Ctrl+F)").clicked() {
                self.search.open();
            }
        }
    }

    fn general_menu(&mut self, ui: &mut Ui, v: &ModelView) {
        let s = self.settings.get();
        let tick = |on: bool| if on { "✓" } else { "" };
        if s.tab != 0 && let Some(op) = &v.transfer.last_op {
            let b = menu_item(ui, "Son işlemi geri al", v.busy == 0).on_hover_text(&op.desc);
            if b.clicked() {
                self.model.undo(op.id.clone(), false);
            }
        }
        if matches!(s.tab, 1 | 2) && v.transfer.contexts.iter().any(|c| c.side) {
            let b = menu_item_with(ui, "Yan oturumları göster", tick(s.show_side));
            if b.on_hover_text("Desktop'ta bir oturumdan çatallanan yan sorular; Desktop bunları listesinde göstermez.").clicked() {
                self.settings.update(|s| s.show_side = !s.show_side);
            }
        }
        if s.tab != 0 {
            let b = menu_item(ui, "Dosyadan oturum al…", v.busy == 0 && !v.transfer.accounts.is_empty());
            if b.on_hover_text("Başka bir bilgisayardaki Twinpane'de dosyaya kaydettiğin oturumu bu bilgisayara ekler.\nKaydetmek için: oturuma tıkla, “Dosyaya kaydet”.").clicked() {
                self.transfer.pick_import();
            }
        }
        let b = menu_item(ui, "Klasör ekle…", profiles::ready(v));
        if b.on_hover_text("Daha önce kullandığın bir Claude veri klasörünü (ör. eski ikinci pencere) listeye ekler.").clicked() {
            self.profiles.pick_folder(ui.ctx());
        }
        let google = self.profiles.google_works(ui.ctx());
        if menu_item_with(ui, "Google ile giriş", tick(google)).on_hover_text("Profil pencerelerinde Google hesabıyla giriş yapabilmek için Windows'ta Twinpane'i seçtirir.").clicked() {
            self.profiles.google();
        }
        let b = menu_item_with(ui, "Kapatınca tepside çalışsın", tick(s.close_to_tray));
        if b.on_hover_text("Pencereyi kapatınca uygulama tepsi simgesinde çalışmaya devam eder; profilleri oradan açabilirsin.").clicked() {
            self.settings.update(|s| s.close_to_tray = !s.close_to_tray);
        }
        let b = menu_item_with(ui, "Güncellemeden sonra yeniden aç", tick(s.reopen_after_update));
        if b.on_hover_text("Claude güncellenirken bütün pencereleri kapatır, yalnızca ana pencereyi geri açar.\nTwinpane açıksa kapanan profilleri de geri açar; senin kapattığına dokunmaz.").clicked() {
            self.settings.update(|s| s.reopen_after_update = !s.reopen_after_update);
        }
        let b = menu_item_with(ui, "Limit dolmadan haber ver", tick(s.usage_alerts));
        if b.on_hover_text("Bir hesabın 5 saatlik ya da haftalık kullanımı %80'i geçince ve dolunca bildirim gösterir.\nTepsi simgesindeki çubuk, açık pencerelerdeki en dolu 5 saatlik limittir.").clicked() {
            self.settings.update(|s| s.usage_alerts = !s.usage_alerts);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(theme::sub(concat!("Twinpane ", env!("CARGO_PKG_VERSION"))).color(pen(ui).c.muted));
        });
    }

    fn notices(&mut self, ui: &mut Ui, v: &ModelView) {
        if !v.loaded {
            return;
        }
        let c = pen(ui).c;
        if !v.store_warning.is_empty() {
            notice(ui, c.late, &v.store_warning, None);
        }
        if !v.snap.install_found {
            notice(ui, c.red, "Claude Desktop bulunamadı. Önce Claude Desktop'ı kur ve bir kez aç.", None);
        } else if v.snap.main_dir.is_none() {
            notice(ui, c.late, "Claude Desktop'ın veri klasörü bulunamadı. Desktop'ta giriş yapıp Code bölümünde bir oturum başlat.", None);
        }
        for a in &v.snap.duplicate_accounts {
            notice(ui, c.late, &format!("{a} birden fazla pencerede açık. Aynı hesabı tek pencerede kullan; yoksa iki pencere aynı kayıtlara yazar."), None);
        }
        for q in &v.queue {
            let who: Vec<&str> = q.accounts.iter().map(|a| v.transfer.label(a)).collect();
            let text = format!("Sırada: “{}”. {} hesabının penceresi tamamen kapanınca uygulanacak (Twinpane açık kaldıkça).", q.title, who.join(", "));
            if notice(ui, c.blue, &text, Some("Vazgeç")) {
                self.model.cancel_queued(q.serial);
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context, v: &ModelView) {
        let Some(t) = &v.toast else { return };
        let now = ctx.input(|i| i.time);
        if t.serial != self.toast_seen {
            self.toast_seen = t.serial;
            self.toast_until = now + if !t.ok || !t.hint.is_empty() { 12.0 } else if t.undo_id.is_empty() { 6.0 } else { 10.0 };
        }
        if now >= self.toast_until {
            self.model.dismiss_toast(t.serial);
            return;
        }
        ctx.request_repaint_after(Duration::from_secs_f64(self.toast_until - now + 0.03));
        let width = (ctx.content_rect().width() - 48.0).min(640.0);
        let c = pal(ctx.theme() == egui::Theme::Dark);
        let r = egui::Area::new(egui::Id::unique("toast")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -20.0)).show(ctx, |ui| {
            egui::Frame::window(ui.style()).inner_margin(Margin { left: 20, right: 12, top: 8, bottom: 8 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if !t.ok {
                        let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                        pen(ui).circle(dot.center(), 3.5, c.red);
                    }
                    ui.vertical(|ui| {
                        ui.set_max_width(width - 130.0);
                        ui.add_space(5.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        wrapped(ui, RichText::new(&t.text));
                        if !t.hint.is_empty() {
                            wrapped(ui, theme::sub(&t.hint).color(c.muted));
                        }
                        ui.add_space(5.0);
                    });
                    if !t.undo_id.is_empty() {
                        let (b, _) = ui.allocate_exact_size(vec2(74.0, ACT_H), Sense::hover());
                        if quiet_button(ui, b, "Geri al", c.accent, v.busy == 0).clicked() {
                            self.model.dismiss_toast(t.serial);
                            self.model.undo(t.undo_id.clone(), false);
                        }
                    }
                });
            });
        });
        if r.response.contains_pointer() {
            self.toast_until = self.toast_until.max(now + 2.0);
        }
    }
}

/// Sets up look, background work and tray for a new window.
pub fn build(
    cc: &eframe::CreationContext<'_>,
    app_dir: &Path,
    exe: PathBuf,
    settings: SharedSettings,
    open_id: &str,
) -> Result<AppView, Box<dyn std::error::Error + Send + Sync>> {
    theme::apply(&cc.egui_ctx);
    let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    };
    crate::platform::tray::set_window_icons(hwnd);
    let ctx = cc.egui_ctx.clone();
    let exe_dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let model = Arc::new(AppModel::start(app_dir, &exe_dir, settings.clone(), Box::new(move || ctx.request_repaint()))?);
    let shell = AppShell::new(model.clone(), settings.clone(), cc.egui_ctx.clone(), exe);
    if !open_id.is_empty() {
        shell.open(open_id);
    }
    Ok(AppView::new(model, shell, settings, hwnd))
}

pub fn window_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Twinpane")
            .with_inner_size([980.0, 700.0])
            .with_min_inner_size([640.0, 480.0])
            .with_icon(egui::IconData::default()), // `build` takes it from the exe's own resource
        centered: true,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

impl eframe::App for AppView {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.shell.on_close();
        }
        self.shell.sync(&self.model.view());
        if !std::mem::take(&mut self.drawn) {
            self.model.set_transfer_active(false); // no scanning for a window nobody sees
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.drawn = true;
        self.model.set_transfer_active(self.settings.get().tab != 0);
        let v = self.model.view();
        let ctx = ui.ctx().clone();
        self.grow(&ctx);
        let dark = ui.visuals().dark_mode;
        let bg = egui::Frame::new().fill(pal(dark).bg);
        if self.caption_dark != Some(dark) {
            self.caption_dark = Some(dark);
            let [r, g, b, _] = pal(dark).bg.to_array();
            crate::platform::set_caption_color(self.hwnd, [r, g, b]);
        }
        Panel::top("ust").exact_size(TOP_H).frame(bg).show_separator_line(false).show(ui, |ui| self.top(ui, &v));
        CentralPanel::default().frame(bg).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            column(ui, theme::LIST_W, |ui| self.notices(ui, &v));
            match self.settings.get().tab {
                0 => self.profiles.draw(ui, &v, &self.shell),
                1 => self.transfer.draw_transfer(ui, &v),
                2 => self.transfer.draw_sync(ui, &v),
                _ => self.recover.draw(ui, &v),
            }
        });
        // First, so what it opens is drawn above it.
        self.search.draw(&ctx, &v, self.settings.get().show_side);
        self.profiles.dialogs(&ctx, &v, &self.shell);
        self.transfer.dialogs(&ctx, &v);
        self.recover.dialogs(&ctx, &v);
        self.toast(&ctx, &v);
    }

    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        pal(v.dark_mode).bg.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.shell.stop();
    }
}

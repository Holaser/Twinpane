//! Joins the tray and a second start's requests to the window and the model.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{Context, ViewportCommand};

use super::model::{AppModel, ModelView};
use super::settings::SharedSettings;
use super::settings::Settings;
use crate::core::log;
use crate::core::profile_service::ProfileView;
use crate::core::time::now_ms;
use crate::core::transfer::limits::describe_limit;
use crate::core::usage::{Alert, Alerts};
use crate::platform::tray::{Host, MenuItem, Tray};
use crate::platform::{links, on_shell_thread, shell};

/// Argument that opens a profile: "--ac <id>"; the main window is MAIN_ID.
pub const OPEN_ARG: &str = "--ac";
pub const MAIN_ID: &str = "ana";

const MENU_SHOW: u32 = 1;
const MENU_QUIT: u32 = 2;
const MENU_TRAY: u32 = 3;
const MENU_PROFILE: u32 = 1000;

struct Inner {
    model: Arc<AppModel>,
    settings: SharedSettings,
    ctx: Context,
    quitting: AtomicBool,
    /// Profile ids behind the menu entries last shown.
    menu_ids: Mutex<Vec<String>>,
}

impl Host for Inner {
    fn menu(&self) -> Vec<MenuItem> {
        let e = |text: String, id, checked, enabled, bold| MenuItem::Entry { text, id, checked, enabled, bold };
        let snap = self.model.view().snap;
        let mut m = vec![e("Twinpane'i göster".into(), MENU_SHOW, false, true, true), MenuItem::Separator];
        for (i, p) in snap.profiles.iter().enumerate() {
            let account = if p.account_label.is_empty() { String::new() } else { format!("   ({})", p.account_label) };
            m.push(e(format!("{}{account}", p.name), MENU_PROFILE + i as u32, p.running, true, false));
        }
        if snap.profiles.is_empty() {
            m.push(e("Profil yok".into(), 0, false, false, false));
        }
        *self.menu_ids.lock().unwrap_or_else(|e| e.into_inner()) = snap.profiles.iter().map(|p| p.id.clone()).collect();
        m.push(MenuItem::Separator);
        m.push(e("Kapatınca tepside çalışsın".into(), MENU_TRAY, self.settings.get().close_to_tray, true, false));
        m.push(e("Çıkış".into(), MENU_QUIT, false, true, false));
        m
    }

    fn chosen(&self, id: u32) {
        match id {
            MENU_SHOW => self.show(),
            MENU_QUIT => {
                self.quitting.store(true, Ordering::Relaxed);
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
                self.ctx.request_repaint();
            }
            MENU_TRAY => {
                self.settings.update(|s| s.close_to_tray = !s.close_to_tray);
                self.ctx.request_repaint();
            }
            _ => {
                let ids = self.menu_ids.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(id) = id.checked_sub(MENU_PROFILE).and_then(|i| ids.get(i as usize)) {
                    self.model.open(id.clone());
                }
            }
        }
    }

    fn show(&self) {
        for c in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
            self.ctx.send_viewport_cmd(c);
        }
        self.ctx.request_repaint();
    }

    fn open(&self, id: &str) {
        self.model.open(if id == MAIN_ID { String::new() } else { id.into() });
    }
}

pub struct AppShell {
    inner: Arc<Inner>,
    tray: Tray,
    exe: PathBuf,
    jump_key: String,
    alerts: Alerts,
}

/// Fullest five-hour limit among the open windows, and what the tray icon says about each.
fn tray_state(v: &ModelView) -> (Option<f32>, String) {
    let mut fullest: Option<f32> = None;
    let mut tip = "Twinpane".to_string();
    for p in v.snap.profiles.iter().filter(|p| p.running) {
        let Some(u) = v.usage.get(&p.account_id) else { continue };
        let value = |limit, percent| if full(v, &p.account_id, limit) { Some(100.0) } else { percent };
        let (five, week) = (value("five_hour", u.five_hour), value("seven_day", u.week));
        fullest = five.into_iter().chain(fullest).reduce(f32::max);
        let say = |p: Option<f32>| p.map_or("–".into(), |p| format!("%{p:.0}"));
        let line = format!("\n{}: 5 saat {}, hafta {}", p.account_label, say(five), say(week));
        // The tip holds 127 characters.
        if !tip.contains(&line) && (tip.encode_utf16().count() + line.encode_utf16().count()) < 128 {
            tip += &line;
        }
    }
    (fullest, tip)
}

fn full(v: &ModelView, account: &str, limit: &str) -> bool {
    v.limits.get(account).is_some_and(|l| l.iter().any(|l| l.limit == limit))
}

fn alert_text(v: &ModelView, a: &Alert) -> (String, String) {
    let name = v.snap.profiles.iter().find(|p| p.account_id == a.account).map_or("", |p| &p.account_label);
    let which = if a.five_hour { "5 saatlik" } else { "Haftalık" };
    let limit = if a.five_hour { "five_hour" } else { "seven_day" };
    if a.percent < 100.0 {
        return (format!("{name}: {which} kullanım %{:.0}", a.percent), "Limit dolmaya yaklaştı.".into());
    }
    let known = v.limits.get(&a.account).and_then(|l| l.iter().find(|l| l.limit == limit));
    let text = known.map_or("Sıfırlanınca yeniden kullanabilirsin.".into(), |l| describe_limit(l, now_ms()));
    (format!("{name}: {which} limit doldu"), text)
}

fn open_args(p: &ProfileView) -> String {
    format!("{OPEN_ARG} {}", if p.is_main { MAIN_ID } else { &p.id })
}

impl AppShell {
    pub fn new(model: Arc<AppModel>, settings: SharedSettings, ctx: Context, exe: PathBuf) -> Self {
        let inner = Arc::new(Inner { model, settings, ctx, quitting: AtomicBool::new(false), menu_ids: Mutex::default() });
        AppShell { tray: Tray::start(inner.clone()), inner, exe, jump_key: String::new(), alerts: Alerts::default() }
    }

    pub fn open(&self, id: &str) {
        self.inner.open(id);
    }

    /// Keeps the tray icon and the taskbar's jump list in step.
    pub fn sync(&mut self, v: &ModelView) {
        if !v.loaded {
            return;
        }
        let (percent, tip) = tray_state(v);
        self.tray.set_state(percent, tip);
        let news = self.alerts.check(&v.usage, |account, five| full(v, account, if five { "five_hour" } else { "seven_day" }));
        let Settings { usage_alerts, .. } = self.inner.settings.get();
        for a in news.iter().filter(|_| usage_alerts) {
            let (title, text) = alert_text(v, a);
            self.tray.balloon(&title, &text);
        }
        let tasks: Vec<(String, String)> = v.snap.profiles.iter().map(|p| (p.name.clone(), open_args(p))).collect();
        let key = format!("{tasks:?}");
        if key != self.jump_key {
            self.jump_key = key;
            let exe = self.exe.clone();
            on_shell_thread(move || {
                if let Err(e) = shell::update_jump_list(&exe, &tasks) {
                    log::error(format!("Görev çubuğu listesi güncellenemedi: {e}"));
                }
            });
        }
    }

    /// Opens Windows' page for choosing what opens Claude's links.
    pub fn choose_links(&self) {
        let (exe, inner) = (self.exe.clone(), self.inner.clone());
        on_shell_thread(move || {
            if let Err(e) = links::choose(&exe) {
                log::error(format!("Bağlantı ayarı açılamadı: {e}"));
                inner.model.notify(false, "Windows ayarı açılamadı.");
            }
        });
    }

    pub fn make_shortcut(&self, p: &ProfileView) {
        let (exe, args, name, inner) = (self.exe.clone(), open_args(p), p.name.clone(), self.inner.clone());
        on_shell_thread(move || match shell::create_desktop_shortcut(&exe, &args, &name) {
            Ok(file) => inner.model.notify(true, &format!("Masaüstüne kısayol oluşturuldu: {}", file.trim_end_matches(".lnk"))),
            Err(e) => {
                log::error(format!("Kısayol oluşturulamadı: {e}"));
                inner.model.notify(false, "Kısayol oluşturulamadı.");
            }
        });
    }

    /// The window's close button: hides to the tray if the user wants that.
    pub fn on_close(&self) {
        let s = self.inner.settings.get();
        if self.inner.quitting.load(Ordering::Relaxed) || !s.close_to_tray || !self.tray.alive() {
            return;
        }
        self.inner.ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        self.inner.ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        if !s.tray_hint_shown {
            self.tray.balloon(
                "Twinpane tepside çalışıyor",
                "Profilleri buradan açabilirsin. Tamamen kapatmak için simgeye sağ tıklayıp Çıkış'ı seç.",
            );
            self.inner.settings.update(|s| s.tray_hint_shown = true);
        }
    }

    pub fn stop(&self) {
        self.tray.stop();
        self.inner.model.stop();
    }
}

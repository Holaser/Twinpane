//! Draws the real window without showing it, on made-up data, and saves a picture of every tab, for
//! checking the layout. Usage: onizleme <fake home folder> <output folder> [width height]
//! (the caller points USERPROFILE, LOCALAPPDATA and APPDATA into the fake home).
//! TEMA=acik|koyu picks the theme (else Windows' own), OLCEK=1.5 the display scale.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use claude_profiller::app::settings::SharedSettings;
use claude_profiller::ui::{self, AppView};
use eframe::egui::{self, Event, Pos2, ViewportCommand, vec2};

struct Shot {
    tab: usize,
    /// Clicked in order before the picture.
    clicks: Vec<Pos2>,
    name: String,
}

struct Preview {
    app: AppView,
    settings: SharedSettings,
    out: PathBuf,
    shots: Vec<Shot>,
    step: usize,
    /// When this step began.
    since: f64,
    clicked: usize,
    saved: Arc<AtomicUsize>,
    asked: bool,
}

const FIRST_WAIT: f64 = 3.0;

impl eframe::App for Preview {
    fn logic(&mut self, ctx: &egui::Context, f: &mut eframe::Frame) {
        self.app.logic(ctx, f);
        ctx.request_repaint();
        let now = ctx.input(|i| i.time);
        if self.saved.load(Ordering::Relaxed) > self.step {
            self.step += 1;
            (self.since, self.clicked, self.asked) = (now, 0, false);
        }
        let Some(s) = self.shots.get(self.step) else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        };
        self.settings.update(|x| x.tab = s.tab);
        let wait = if self.step == 0 { FIRST_WAIT } else { 0.8 } + 0.7 * s.clicks.len() as f64;
        if now - self.since >= wait && !self.asked {
            self.asked = true;
            let (file, saved) = (self.out.join(format!("{}.ppm", s.name)), self.saved.clone());
            ctx.request_screenshot(move |img| {
                let mut ppm = format!("P6 {} {} 255\n", img.width(), img.height()).into_bytes();
                ppm.extend(img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
                std::fs::write(file, ppm).unwrap();
                saved.fetch_add(1, Ordering::Relaxed);
            });
        }
    }
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let now = ctx.input(|i| i.time);
        let Some(p) = self.shots.get(self.step).and_then(|s| s.clicks.get(self.clicked)).copied() else { return };
        if now - self.since >= 0.6 * (self.clicked + 1) as f64 {
            self.clicked += 1;
            raw.events.push(Event::PointerMoved(p));
            for pressed in [true, false] {
                raw.events.push(Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            }
        }
    }
    fn ui(&mut self, u: &mut egui::Ui, f: &mut eframe::Frame) {
        self.app.ui(u, f);
    }
    fn clear_color(&self, v: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(v)
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (home, out) = (PathBuf::from(&a[1]), PathBuf::from(&a[2]));
    let size = if a.len() > 4 { vec2(a[3].parse().unwrap(), a[4].parse().unwrap()) } else { vec2(980.0, 700.0) };
    let app_dir = home.join("local").join("ClaudeProfiller");
    assert_eq!(std::env::var_os("USERPROFILE"), Some(home.into_os_string()), "sahte klasörle çalıştırılmalı");
    let settings = SharedSettings::load(&app_dir.join("ui.json"));
    settings.update(|s| (s.tab, s.close_to_tray) = (0, false));
    let mut shots: Vec<Shot> = (0..4).map(|tab| Shot { tab, clicks: vec![], name: format!("sekme{tab}") }).collect();
    // name=tab,x,y[,x,y...] : click there first
    for s in &a[5.min(a.len())..] {
        let (name, at) = s.split_once('=').unwrap();
        let n: Vec<f32> = at.split(',').map(|x| x.parse().unwrap()).collect();
        shots.push(Shot { tab: n[0] as usize, clicks: n[1..].chunks(2).map(|c| Pos2::new(c[0], c[1])).collect(), name: name.into() });
    }
    let mut o = ui::window_options();
    o.centered = false;
    o.viewport = o.viewport.with_inner_size(size).with_visible(false);
    o.viewport.min_inner_size = None;
    eframe::run_native(
        "onizleme",
        o,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let app = ui::build(cc, &app_dir, std::env::current_exe()?, settings.clone(), "")?;
            match std::env::var("TEMA").as_deref() {
                Ok("acik") => ctx.set_theme(egui::Theme::Light),
                Ok("koyu") => ctx.set_theme(egui::Theme::Dark),
                _ => {}
            }
            if let Some(scale) = std::env::var("OLCEK").ok().and_then(|s| s.parse::<f32>().ok()) {
                ctx.set_zoom_factor(scale / ctx.native_pixels_per_point().unwrap_or(1.0));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            Ok(Box::new(Preview { app, settings, out, shots, step: 0, since: 0.0, clicked: 0, saved: Arc::default(), asked: false }))
        }),
    )
    .unwrap();
}

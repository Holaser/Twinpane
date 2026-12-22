//! Twinpane: as many Claude Desktop windows as you like, each with its own sign-in,
//! plus moving conversation contexts between the accounts.
#![windows_subsystem = "windows"]

use claude_profiller::app::settings::SharedSettings;
use claude_profiller::app::shell::{MAIN_ID, OPEN_ARG};
use claude_profiller::core::{log, paths, profile_store};
use claude_profiller::platform::{Com, container, links, shell, tray};
use claude_profiller::ui;
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};

const OUTSIDE_ARG: &str = "--paket-disi";

#[derive(Default)]
struct Args {
    /// --ac <id>, only if it has the form of one.
    open_id: String,
    outside: bool,
    /// --baglanti <claude://…>
    link: Option<String>,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    let mut it = std::env::args_os().skip(1).map(|s| s.to_string_lossy().into_owned());
    while let Some(s) = it.next() {
        match s.as_str() {
            OPEN_ARG => a.open_id = it.next().filter(|id| id == MAIN_ID || profile_store::is_profile_id(id)).unwrap_or_default(),
            links::LINK_ARG => a.link = Some(it.next().unwrap_or_default()),
            OUTSIDE_ARG => a.outside = true,
            _ => {}
        }
    }
    a
}

fn main() {
    // First of all: DLLs come from System32 only, never from the folder the exe is in.
    // SAFETY: a plain call.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    tray::set_app_id(); // ties the taskbar jump list to this app
    let args = parse_args();
    let exe = tray::exe_path();
    let Some(local) = paths::env_dir("LOCALAPPDATA") else {
        shell::message("Windows kullanıcı klasörleri bulunamadı.", true);
        return;
    };

    let app_dir = local.join("ClaudeProfiller");
    // Needs no window and no running copy: hand the link on and end.
    if let Some(link) = args.link {
        log::open(&app_dir.join("log.txt"));
        let _com = Com::sta();
        links::pass_on(&link);
        return;
    }

    // Started from inside Desktop's package (e.g. by a Claude Code session)? Restart outside
    // it, before taking the single-instance lock. The flag stops a second attempt from looping.
    let redirected = container::is_redirected(&local);
    let mut escape_error = None;
    if redirected && !args.outside {
        let open = if args.open_id.is_empty() { String::new() } else { format!(" {OPEN_ARG} {}", args.open_id) };
        let _com = Com::sta();
        match container::start_via_explorer(&exe, &format!("{OUTSIDE_ARG}{open}")) {
            Ok(()) => return,
            Err(e) => escape_error = Some(e),
        }
    }

    // One copy at a time: a second start (jump list, shortcut) hands its request to the first.
    let Some(_instance) = tray::single_instance() else {
        if !tray::forward_to_running(&args.open_id) {
            shell::message("Twinpane zaten çalışıyor görünüyor ama penceresine ulaşılamadı. Birkaç saniye sonra tekrar dene.", false);
        }
        return;
    };

    log::open(&app_dir.join("log.txt"));
    log::info(concat!("Başlatıldı v", env!("CARGO_PKG_VERSION")));
    std::panic::set_hook(Box::new(|p| {
        // Where, not what: a message could quote file contents.
        let at = p.location().map_or(String::new(), |l| format!("{}:{}", l.file(), l.line()));
        log::error(format!("Beklenmeyen hata: {at}"));
    }));
    if redirected {
        if let Some(e) = escape_error {
            log::error(format!("Gezgin üzerinden başlatılamadı: {e}"));
        }
        log::error("Paket kapsayıcısı içinde çalışıyor; kapatılıyor.");
        shell::message(
            "Twinpane, Claude Desktop'ın içinden başlatılmış ve dışarıda yeniden açılamadı. Böyle çalışırsa ayarları yanlış yere \
             yazılırdı.\n\nTwinpane'i Dosya Gezgini'nden çift tıklayarak aç.",
            false,
        );
        return;
    }

    // The exe may have been moved since the user chose it for links.
    if links::is_default() && let Err(e) = links::register(&exe) {
        log::error(format!("Bağlantı kaydı yenilenemedi: {e}"));
    }

    let settings = SharedSettings::load(&app_dir.join("ui.json"));
    let result = eframe::run_native(
        "ClaudeProfiller",
        ui::window_options(),
        Box::new(move |cc| Ok(Box::new(ui::build(cc, &app_dir, exe, settings, &args.open_id)?))),
    );
    if let Err(e) = result {
        log::error(format!("Pencere oluşturulamadı: {e}"));
        shell::message("Pencere oluşturulamadı (ekran kartı sürücüsü OpenGL'i desteklemiyor olabilir).", true);
    }
    log::info("Kapatıldı");
}

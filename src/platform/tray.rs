//! A hidden window on its own thread: tray icon and menu, and the requests a second start of
//! the app (jump list, shortcut) sends to this one.
use std::cell::{Cell, OnceCell};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, SelectObject,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

pub enum MenuItem {
    Separator,
    Entry { text: String, id: u32, checked: bool, enabled: bool, bold: bool },
}

/// What the tray asks of the app. Called on the tray's thread.
pub trait Host: Send + Sync {
    fn menu(&self) -> Vec<MenuItem>;
    fn chosen(&self, id: u32);
    fn show(&self);
    /// `--ac <id>` from another start: "ana" or a profile id, already checked for form.
    fn open(&self, id: &str);
}

const CLASS: PCWSTR = w!("ClaudeProfillerShell");
/// The C++ version's window, which understands the same request.
const OLD_CLASS: PCWSTR = w!("ClaudeProfillerWindow");
const TRAY_MSG: u32 = WM_APP + 2;
const NUDGE_MSG: u32 = WM_APP + 3;
const LOOK_MSG: u32 = WM_APP + 4;
const STOP_MSG: u32 = WM_APP + 9;
const TRAY_ID: u32 = 1;
const COPYDATA_OPEN: usize = 0x4350; // 'CP'
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// What the icon shows: how full a limit is, and the tip.
#[derive(Clone, Default, PartialEq)]
struct Look {
    percent: Option<f32>,
    tip: String,
}

struct State {
    look: Arc<Mutex<Look>>,
    /// The icon drawn for the present look; the plain one otherwise.
    drawn: Cell<HICON>,
    host: Arc<dyn Host>,
    balloons: Arc<Mutex<Vec<(String, String)>>>,
    icon: HICON,
    taskbar_created: u32,
    /// The menu runs its own message loop; a second click must not open another one.
    menu_open: Cell<bool>,
}

thread_local! {
    static STATE: OnceCell<State> = const { OnceCell::new() };
}

pub struct Tray {
    look: Arc<Mutex<Look>>,
    hwnd: Arc<AtomicIsize>,
    balloons: Arc<Mutex<Vec<(String, String)>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// The exe's own icon at the tray's / title bar's size.
pub fn app_icon(small: bool) -> HICON {
    let (x, y) = if small { (SM_CXSMICON, SM_CYSMICON) } else { (SM_CXICON, SM_CYICON) };
    // SAFETY: resource 1 is this exe's icon (build.rs); a missing one gives an error, not UB.
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        LoadImageW(Some(module.into()), PCWSTR(std::ptr::without_provenance(1)), IMAGE_ICON, GetSystemMetrics(x), GetSystemMetrics(y), LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    }
}

/// Sets the app window's icons.
pub fn set_window_icons(hwnd: isize) {
    for (which, small) in [(ICON_SMALL, true), (ICON_BIG, false)] {
        // SAFETY: a plain message to our own window; the icon lives as long as the process.
        unsafe { SendMessageW(HWND(hwnd as *mut _), WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(app_icon(small).0 as isize))) };
    }
}

const TRACK: [u8; 3] = [0x26, 0x26, 0x26];
const FINE: [u8; 3] = [0x35, 0xC2, 0x7B];
const LATE: [u8; 3] = [0xF5, 0xA5, 0x24];
const FULL: [u8; 3] = [0xF0, 0x44, 0x4C];

/// Draws a level along the bottom of a square icon (BGRA rows from the top).
pub fn draw_level(pixels: &mut [u8], size: usize, percent: f32) {
    let rgb = match percent {
        100.0.. => FULL,
        crate::core::usage::NEARLY_FULL.. => LATE,
        _ => FINE,
    };
    let h = (size / 4).max(3);
    let filled = (percent / 100.0 * size as f32).round().clamp(0.0, size as f32) as usize;
    for y in size - h..size {
        for x in 0..size {
            let [r, g, b] = if y > size - h && x < filled { rgb } else { TRACK };
            pixels[(y * size + x) * 4..][..4].copy_from_slice(&[b, g, r, 255]);
        }
    }
}

/// The small app icon with a level; None if Windows refuses.
fn level_icon(plain: HICON, percent: f32) -> Option<HICON> {
    // SAFETY: every object made here is released here, except the returned icon; the bitmap's
    // pixels are used only while it exists, and hold size * size * 4 bytes.
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let head = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: head, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let mask = CreateBitmap(size, size, 1, 1, None);
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, color.into());
        let drawn = DrawIconEx(dc, 0, 0, plain, size, size, 0, None, DI_NORMAL);
        let _ = GdiFlush();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let icon = if drawn.is_ok() && !bits.is_null() {
            let n = size as usize;
            draw_level(std::slice::from_raw_parts_mut(bits.cast::<u8>(), n * n * 4), n, percent);
            CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color }).ok()
        } else {
            None
        };
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

/// Draws the icon for the present look; the previous one is let go.
fn refresh_look(st: &State, hwnd: HWND, add: bool) {
    let look = st.look.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let icon = look.percent.and_then(|p| level_icon(st.icon, p)).unwrap_or(st.icon);
    if add {
        add_icon(hwnd, icon);
    }
    let mut d = icon_data(hwnd);
    d.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    d.hIcon = icon;
    copy_text(&mut d.szTip, if look.tip.is_empty() { "Twinpane" } else { &look.tip });
    // SAFETY: as in add_icon; the old icon is ours and no longer shown.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        let old = st.drawn.replace(icon);
        if old != st.icon && !old.is_invalid() {
            let _ = DestroyIcon(old);
        }
    }
}

fn copy_text(to: &mut [u16], s: &str) {
    let n = to.len() - 1;
    for (d, c) in to.iter_mut().zip(s.encode_utf16().take(n).chain([0])) {
        *d = c;
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: TRAY_ID, ..Default::default() }
}

fn add_icon(hwnd: HWND, icon: HICON) {
    let mut d = icon_data(hwnd);
    d.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
    d.uCallbackMessage = TRAY_MSG;
    d.hIcon = icon;
    copy_text(&mut d.szTip, "Twinpane");
    d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: `d` is fully initialised and only read during the calls.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &d);
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
}

fn popup_menu(hwnd: HWND, items: &[MenuItem]) -> u32 {
    // SAFETY: the menu is created, used and destroyed here; the strings outlive AppendMenuW,
    // which copies them.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for i in items {
            let _ = match i {
                MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, None),
                MenuItem::Entry { text, id, checked, enabled, bold } => {
                    let mut f = MF_STRING;
                    if *checked {
                        f |= MF_CHECKED;
                    }
                    if !enabled {
                        f |= MF_GRAYED;
                    }
                    // "&" would become an underline.
                    let r = AppendMenuW(menu, f, *id as usize, &HSTRING::from(text.replace('&', "&&")));
                    if *bold {
                        let _ = SetMenuDefaultItem(menu, *id, 0);
                    }
                    r
                }
            };
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd); // so the menu closes when clicking elsewhere
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
        let chosen = TrackPopupMenuEx(menu, flags.0, pt.x, pt.y, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0 as u32
    }
}

fn valid_id(id: &str) -> bool {
    id == crate::app::shell::MAIN_ID || crate::core::profile_store::is_profile_id(id)
}

fn handle(st: &State, hwnd: HWND, msg: u32, l: LPARAM) -> Option<LRESULT> {
    if msg == st.taskbar_created && msg != 0 {
        refresh_look(st, hwnd, true); // Explorer restarted
        return None;
    }
    match msg {
        TRAY_MSG => {
            match (l.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | NIN_SELECT | NIN_KEYSELECT => st.host.show(),
                WM_CONTEXTMENU if !st.menu_open.replace(true) => {
                    let id = popup_menu(hwnd, &st.host.menu());
                    st.menu_open.set(false);
                    if id != 0 {
                        st.host.chosen(id);
                    }
                }
                _ => {}
            }
            Some(LRESULT(0))
        }
        LOOK_MSG => {
            refresh_look(st, hwnd, false);
            Some(LRESULT(0))
        }
        NUDGE_MSG => {
            let texts = std::mem::take(&mut *st.balloons.lock().unwrap_or_else(|e| e.into_inner()));
            for (title, text) in texts {
                let mut d = icon_data(hwnd);
                d.uFlags = NIF_INFO;
                d.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
                copy_text(&mut d.szInfoTitle, &title);
                copy_text(&mut d.szInfo, &text);
                // SAFETY: as in add_icon.
                let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
            }
            Some(LRESULT(0))
        }
        // Any program of this user can send this: it can only open one of the listed profiles
        // or show the window, nothing else.
        WM_COPYDATA => {
            // SAFETY: for WM_COPYDATA the system passes a valid COPYDATASTRUCT whose lpData
            // holds cbData bytes, for the duration of the message.
            let data = unsafe {
                let cd = (l.0 as *const COPYDATASTRUCT).as_ref()?;
                if cd.dwData != COPYDATA_OPEN || cd.cbData > 16 || (cd.lpData.is_null() && cd.cbData > 0) {
                    return Some(LRESULT(0));
                }
                if cd.cbData == 0 { Vec::new() } else { std::slice::from_raw_parts(cd.lpData.cast::<u8>(), cd.cbData as usize).to_vec() }
            };
            match std::str::from_utf8(&data) {
                Ok("") => st.host.show(),
                Ok(id) if valid_id(id) => st.host.open(id),
                _ => return Some(LRESULT(0)),
            }
            Some(LRESULT(1))
        }
        // Another program's request; without the icon a hidden window couldn't be reached.
        WM_CLOSE => Some(LRESULT(0)),
        STOP_MSG => {
            // SAFETY: our own window, on its thread.
            let _ = unsafe { DestroyWindow(hwnd) };
            Some(LRESULT(0))
        }
        WM_DESTROY => {
            // SAFETY: plain calls on our own window's thread.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                PostQuitMessage(0);
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // A panic must not cross into Windows' code (that would end the process).
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| STATE.with(|s| s.get().and_then(|st| handle(st, hwnd, msg, l)))));
    match r {
        Ok(Some(r)) => r,
        // SAFETY: forwards the message unchanged.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

impl Tray {
    pub fn start(host: Arc<dyn Host>) -> Tray {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let balloons = Arc::new(Mutex::new(Vec::new()));
        let look = Arc::new(Mutex::new(Look::default()));
        let (h, b, l) = (hwnd.clone(), balloons.clone(), look.clone());
        let thread = std::thread::Builder::new().name("tepsi".into()).spawn(move || {
            let icon = app_icon(true);
            // SAFETY: registers a class whose procedure is above, creates the window and runs
            // its message loop, all on this thread.
            unsafe {
                let instance = GetModuleHandleW(None).unwrap_or_default().into();
                STATE.with(|s| {
                    let _ = s.set(State {
                        host,
                        look: l,
                        drawn: Cell::new(icon),
                        balloons: b,
                        icon,
                        taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                        menu_open: Cell::new(false),
                    });
                });
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: instance, lpszClassName: CLASS, ..Default::default() });
                // A normal hidden window: message-only ones don't get TaskbarCreated.
                let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("Twinpane"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)
                else {
                    return;
                };
                h.store(hwnd.0 as isize, Ordering::Release);
                STATE.with(|s| {
                    if let Some(st) = s.get() {
                        refresh_look(st, hwnd, true);
                    }
                });
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        });
        Tray { look, hwnd, balloons, thread: Mutex::new(thread.ok()) }
    }

    fn post(&self, msg: u32) {
        let h = self.hwnd.load(Ordering::Acquire);
        if h != 0 {
            // SAFETY: a plain message to our own window.
            let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0)) };
        }
    }

    /// `percent`: how full the limit shown on the icon is; None = nothing to show.
    pub fn set_state(&self, percent: Option<f32>, tip: String) {
        let new = Look { percent: percent.map(f32::round), tip };
        let mut look = self.look.lock().unwrap_or_else(|e| e.into_inner());
        if *look != new {
            *look = new;
            drop(look);
            self.post(LOOK_MSG);
        }
    }

    pub fn balloon(&self, title: &str, text: &str) {
        self.balloons.lock().unwrap_or_else(|e| e.into_inner()).push((title.into(), text.into()));
        self.post(NUDGE_MSG);
    }

    pub fn alive(&self) -> bool {
        self.hwnd.load(Ordering::Relaxed) != 0 && self.thread.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Removes the icon and ends the thread.
    pub fn stop(&self) {
        self.post(STOP_MSG);
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }
}

/// Hands a request to the copy already running ("" = just show it); false if there is none.
pub fn forward_to_running(id: &str) -> bool {
    // SAFETY: the structure and its data outlive the call, which waits for the answer.
    unsafe {
        let hwnd = match (FindWindowW(CLASS, None), FindWindowW(OLD_CLASS, None)) {
            (Ok(h), _) => h,
            (_, Ok(h)) if id.is_empty() => {
                let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
                return SetForegroundWindow(h).as_bool();
            }
            (_, Ok(h)) => h,
            _ => return false,
        };
        // Let it come to the front.
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let cd = COPYDATASTRUCT { dwData: COPYDATA_OPEN, cbData: id.len() as u32, lpData: id.as_ptr() as *mut _ };
        SendMessageTimeoutW(hwnd, WM_COPYDATA, WPARAM(0), LPARAM(&raw const cd as isize), SMTO_ABORTIFHUNG, 3000, None);
        true
    }
}

/// Holds the single-instance lock for the life of the process; None if another copy has it.
pub fn single_instance() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    // SAFETY: the handle is deliberately kept open until the process ends.
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\ClaudeProfiller")).ok()?;
        (GetLastError() != ERROR_ALREADY_EXISTS).then_some(h)
    }
}

pub fn set_app_id() {
    // SAFETY: the string outlives the call.
    let _ = unsafe { windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(super::shell::APP_ID)) };
}

/// This exe's full path.
pub fn exe_path() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default()
}

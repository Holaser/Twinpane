//! Windows-specific pieces outside the core: COM, the package container, shell integration.
pub mod container;
pub mod links;
pub mod shell;
pub mod tray;

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// COM for the current thread, for as long as this value lives.
pub struct Com(bool, std::marker::PhantomData<*const ()>);

impl Com {
    pub fn sta() -> Com {
        // SAFETY: balanced by CoUninitialize in drop, on the same thread (Com is not Send).
        Com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok(), std::marker::PhantomData)
    }
    pub fn mta() -> Com {
        // SAFETY: as above.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(), std::marker::PhantomData)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Runs `f` on its own short-lived COM thread: shell calls may pump messages or show
/// dialogs, which must not happen inside a frame of the window's own thread.
pub fn on_shell_thread(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("kabuk".into()).spawn(move || {
        let _com = Com::sta();
        f();
    });
}

/// Gives the title bar the page's colour (Windows 11; older versions keep their own).
pub fn set_caption_color(hwnd: isize, [r, g, b]: [u8; 3]) {
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DwmSetWindowAttribute};
    let color = COLORREF(u32::from_le_bytes([r, g, b, 0]));
    // SAFETY: our own window; the attribute is a COLORREF and is only read during the call.
    let _ = unsafe { DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_CAPTION_COLOR, (&raw const color).cast(), size_of::<COLORREF>() as u32) };
}

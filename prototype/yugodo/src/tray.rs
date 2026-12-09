//! The window out of sight, with an icon in the notification area.
//!
//! When an AI app starts Yugodo (`yugodo window --hidden`, what yugodo-mcp
//! does), the user watches the character in the chat panel; the window
//! itself stays out of the way. It is not hidden the usual way: a hidden
//! window gets no frames drawn, and the panel's live picture is made from
//! the window's frames (src/panel_direct.rs). So it is *cloaked* instead
//! (DWM keeps composing it, nothing reaches the screen) and kept off the
//! taskbar, and an icon in the notification area (system tray) has a menu:
//! 顯示視窗 / Show window and 結束 / Quit. The panel's button
//! (`POST /panel/show`) brings the window back the same way.
//!
//! Windows only; elsewhere [`start`] gives nothing and the window is shown
//! as usual.

use crate::control::{Command, WindowLink};

/// The tray menu's words.
#[derive(Debug, Clone, PartialEq)]
pub struct Labels {
    /// Hover text of the icon.
    pub tip: String,
    pub show: &'static str,
    pub quit: &'static str,
}

impl Labels {
    /// Traditional Chinese or English; `label` is the build's label
    /// ("Yugodo v0.1.4 測試版"), the icon's hover text.
    pub fn new(chinese: bool, label: &str) -> Labels {
        let tip: String = label.chars().take(120).collect();
        if chinese {
            Labels { tip, show: "顯示視窗", quit: "結束" }
        } else {
            Labels { tip, show: "Show window", quit: "Quit" }
        }
    }
}

/// Whether the tray speaks Traditional Chinese: the language the user chose
/// in the window or at install (`zh-TW`...), else the system's.
pub fn chinese(chosen: Option<&str>) -> bool {
    match chosen {
        Some(code) => {
            let code = code.to_ascii_lowercase();
            code.starts_with("zh") && !code.contains("hans") && !code.ends_with("-cn") && !code.ends_with("-sg")
        }
        None => system_is_traditional_chinese(),
    }
}

#[cfg(windows)]
fn system_is_traditional_chinese() -> bool {
    // SAFETY: no arguments, reads a setting.
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    // zh-TW, zh-HK, zh-MO (zh-CN 0x0804 and zh-SG 0x1004 are Simplified).
    matches!(lang, 0x0404 | 0x0C04 | 0x1404 | 0x7C04)
}

#[cfg(not(windows))]
fn system_is_traditional_chinese() -> bool {
    false
}

/// The icon; removed when this is dropped.
pub struct Tray {
    #[cfg(windows)]
    hwnd: usize,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Put the icon in the notification area. Its menu sends
/// [`Command::ShowWindow`] and [`Command::TrayQuit`] to the window.
#[cfg(windows)]
pub fn start(link: WindowLink, labels: Labels) -> Option<Tray> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || win::run(link, labels, sender))
        .ok()?;
    match receiver.recv() {
        Ok(Some(hwnd)) => Some(Tray { hwnd, thread: Some(thread) }),
        _ => {
            let _ = thread.join();
            None
        }
    }
}

#[cfg(not(windows))]
pub fn start(_link: WindowLink, _labels: Labels) -> Option<Tray> {
    None
}

impl Drop for Tray {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_CLOSE};
            // SAFETY: the tray thread's window; it removes the icon and ends
            // its loop. Sent (not posted) so the icon is gone before exit.
            unsafe { SendMessageW(self.hwnd as _, WM_CLOSE, 0, 0) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// Cloak the window (out of sight, still drawn) and keep it off the
/// taskbar, or undo both. False when the system refused.
pub fn cloak(window: &winit::window::Window, on: bool) -> bool {
    #[cfg(windows)]
    {
        use winit::platform::windows::WindowExtWindows;
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = window.window_handle() else { return false };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else { return false };
        // DWMWA_CLOAK (Windows 8 and later).
        const DWMWA_CLOAK: u32 = 13;
        let value: i32 = on.into();
        // SAFETY: this live window's handle; a 4-byte BOOL as documented.
        let result = unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                win32.hwnd.get() as _,
                DWMWA_CLOAK,
                (&value as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
        };
        window.set_skip_taskbar(on);
        if on {
            pass_focus_on(win32.hwnd.get() as _);
        }
        result >= 0
    }
    #[cfg(not(windows))]
    {
        let _ = (window, on);
        false
    }
}

/// A cloaked window keeps the keyboard focus: keys would go to a window
/// nobody sees. Hand it to the next window that can be seen, as hiding
/// would.
#[cfg(windows)]
fn pass_focus_on(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongW, IsIconic, IsWindowVisible, SetForegroundWindow, WS_EX_TOOLWINDOW,
    };
    const DWMWA_CLOAKED: u32 = 14;
    // SAFETY: reads of top-level windows' state; the handles may go away
    // meanwhile, which these calls tolerate.
    unsafe {
        if GetForegroundWindow() != hwnd {
            return;
        }
        let mut next = GetWindow(hwnd, GW_HWNDNEXT);
        while !next.is_null() {
            let mut cloaked = 0i32;
            DwmGetWindowAttribute(next, DWMWA_CLOAKED, (&mut cloaked as *mut i32).cast(), 4);
            let tool = GetWindowLongW(next, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            if IsWindowVisible(next) != 0 && IsIconic(next) == 0 && cloaked == 0 && !tool {
                SetForegroundWindow(next);
                return;
            }
            next = GetWindow(next, GW_HWNDNEXT);
        }
    }
}

#[cfg(windows)]
mod win {
    use super::{Command, Labels, WindowLink};
    use std::cell::RefCell;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const CALLBACK: u32 = WM_APP + 1;
    const ID_SHOW: usize = 1;
    const ID_QUIT: usize = 2;

    struct State {
        link: WindowLink,
        labels: Labels,
        icon: HICON,
        taskbar_created: u32,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn icon_data(hwnd: HWND, state: &State) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: state.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(state.labels.tip.encode_utf16().take(127)) {
            *slot = unit;
        }
        data
    }

    fn add_icon(hwnd: HWND) -> bool {
        STATE.with(|s| {
            s.borrow().as_ref().is_some_and(|state| {
                // SAFETY: a filled NOTIFYICONDATAW for this thread's window.
                unsafe { Shell_NotifyIconW(NIM_ADD, &icon_data(hwnd, state)) != 0 }
            })
        })
    }

    fn send(command: Command) {
        STATE.with(|s| {
            if let Some(state) = s.borrow().as_ref() {
                let _ = state.link.send(command);
            }
        });
    }

    fn menu(hwnd: HWND) {
        let (show, quit) = STATE.with(|s| {
            s.borrow().as_ref().map(|state| (wide(state.labels.show), wide(state.labels.quit))).unwrap_or_default()
        });
        // SAFETY: a menu made and destroyed here, shown for this thread's
        // window; SetForegroundWindow first so it closes when clicked away.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, ID_SHOW, show.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());
            SetMenuDefaultItem(menu, ID_SHOW as u32, 0);
            let mut at = POINT { x: 0, y: 0 };
            GetCursorPos(&mut at);
            SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, at.x, at.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            match chosen as usize {
                ID_SHOW => send(Command::ShowWindow),
                ID_QUIT => send(Command::TrayQuit),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            CALLBACK => {
                match (lparam & 0xFFFF) as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => send(Command::ShowWindow),
                    WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                STATE.with(|s| {
                    if let Some(state) = s.borrow().as_ref() {
                        // SAFETY: removes this window's icon.
                        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd, state)) };
                    }
                });
                // SAFETY: this thread's own window.
                unsafe { DestroyWindow(hwnd) };
                0
            }
            WM_DESTROY => {
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => {
                // Explorer restarted: the icon has to be added again.
                let again = STATE.with(|s| s.borrow().as_ref().is_some_and(|state| state.taskbar_created != 0 && message == state.taskbar_created));
                if again {
                    add_icon(hwnd);
                    return 0;
                }
                // SAFETY: the default handling.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
    }

    /// The tray thread: a window that is never shown, for the icon's
    /// messages, and its message loop. Sends the window's handle (or None
    /// when the icon could not be added) once it is ready.
    pub(super) fn run(link: WindowLink, labels: Labels, ready: std::sync::mpsc::Sender<Option<usize>>) {
        // SAFETY: plain Win32 calls on this thread's own objects; the class
        // and window live until the loop ends.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide("YugodoTray");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            RegisterClassW(&wc);
            // The .exe's icon (build.rs embeds it as resource 1), small size.
            let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            let mut icon = LoadImageW(instance, 1 as _, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) as HICON;
            if icon.is_null() {
                icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            let title = wide("Yugodo tray");
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null());
            if hwnd.is_null() {
                let _ = ready.send(None);
                return;
            }
            let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            STATE.with(|s| *s.borrow_mut() = Some(State { link, labels, icon, taskbar_created }));
            if !add_icon(hwnd) {
                eprintln!("warning: could not add the notification area icon");
            }
            let _ = ready.send(Some(hwnd as usize));
            let mut message = std::mem::zeroed::<MSG>();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            STATE.with(|s| *s.borrow_mut() = None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_speaks_the_users_language() {
        let zh = Labels::new(true, "Yugodo v0.1.4 測試版");
        assert_eq!((zh.show, zh.quit), ("顯示視窗", "結束"));
        assert_eq!(zh.tip, "Yugodo v0.1.4 測試版");
        let en = Labels::new(false, "Yugodo v0.1.4 test");
        assert_eq!((en.show, en.quit), ("Show window", "Quit"));
        assert!(chinese(Some("zh-TW")) && chinese(Some("zh-Hant")) && chinese(Some("zh")));
        assert!(!chinese(Some("en")) && !chinese(Some("zh-CN")) && !chinese(Some("zh-Hans")));
        // A long label is cut to fit the icon's hover text.
        assert_eq!(Labels::new(true, &"字".repeat(300)).tip.chars().count(), 120);
    }
}

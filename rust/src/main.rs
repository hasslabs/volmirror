//! VolMirror's tray shell: a hidden window, a notification-area icon with a
//! menu, timers, and the Core Audio endpoint. The logic it drives lives in the
//! library crate (see `mirror.rs` and `watcher.rs`).

#![windows_subsystem = "windows"]

mod audio;

use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetSystemMetrics, KillTimer, LoadImageW, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenu, TranslateMessage, HICON,
    IMAGE_ICON, LR_DEFAULTCOLOR, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SM_CXSMICON, SM_CYSMICON,
    SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_DESTROY, WM_ENDSESSION, WM_NULL,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_CONTEXTMENU, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

use volmirror::autostart;
use volmirror::fsutil::wide_str;
use volmirror::mirror::{Mirror, Notice};
use volmirror::settings::{OutputMode, Settings};
use volmirror::watcher::{WatchEvent, Watcher};

use audio::{Audio, Endpoint, VOLUME_PENDING, WM_APP_DEVICES, WM_APP_SESSIONS, WM_APP_VOLUME};

const WM_APP_TRAY: u32 = WM_APP + 3;

const TIMER_POLL: usize = 1;
const TIMER_RETRY: usize = 2;
const RETRY_INTERVAL_MS: u32 = 500;

const CMD_PAUSE: u32 = 1;
const CMD_AUTOSTART: u32 = 2;
const CMD_OPEN_CONFIG: u32 = 3;
const CMD_QUIT: u32 = 4;

const ICON_ID: u32 = 1;

struct App {
    hwnd: HWND,
    mirror: Mirror,
    watcher: Watcher<Endpoint>,
    audio: Option<Audio>,
    icon: HICON,
    tooltip: String,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Runs `f` against the app unless it is already borrowed further up the stack
/// (a modal loop re-entering the window procedure). With panic=abort a double
/// borrow would kill the process, so a re-entrant tick is skipped instead.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut app| app.as_mut().map(f)))
}

fn main() {
    // Same name as the C# build, so the two never run at once and fight over
    // volume.txt.
    let _mutex = match unsafe { CreateMutexW(None, true, w!("VolMirror.SingleInstance")) } {
        Ok(handle) if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS => handle,
        _ => return,
    };

    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            return;
        }
    }

    if let Some(hwnd) = create_window() {
        start(hwnd);
        run_message_loop();
    }

    // Release the endpoint and callbacks before COM goes away.
    APP.with(|cell| drop(cell.borrow_mut().take()));
    unsafe { CoUninitialize() };
}

fn create_window() -> Option<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class_name = w!("VolMirrorTrayWindow");

        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return None;
        }

        TASKBAR_CREATED.with(|c| c.set(RegisterWindowMessageW(w!("TaskbarCreated"))));

        // A hidden top-level window rather than a message-only one: only
        // top-level windows get WM_ENDSESSION and the TaskbarCreated broadcast.
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("VolMirror"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()
    }
}

fn start(hwnd: HWND) {
    let settings = Settings::load(&Settings::default_path());
    let poll_ms = settings.poll_interval_ms as u32;

    let mut app = App {
        hwnd,
        watcher: Watcher::new(poll_ms),
        mirror: Mirror::new(settings),
        audio: Audio::new(hwnd).ok(),
        icon: load_tray_icon(),
        tooltip: String::new(),
    };

    app.add_tray_icon();
    app.mirror.try_ensure_include();
    app.poll();

    APP.with(|cell| *cell.borrow_mut() = Some(app));

    unsafe {
        SetTimer(Some(hwnd), TIMER_POLL, poll_ms, None);
        SetTimer(Some(hwnd), TIMER_RETRY, RETRY_INTERVAL_MS, None);
    }
}

fn run_message_loop() {
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// The 16 px frame of the embedded icon, at the shell's small-icon size, so the
/// tray gets the hand-drawn art rather than a downscale of the 256 px one.
fn load_tray_icon() -> HICON {
    unsafe {
        let Ok(instance) = GetModuleHandleW(None) else {
            return HICON::default();
        };
        LoadImageW(
            Some(instance.into()),
            PCWSTR(ICON_ID as usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    }
}

impl App {
    fn notify_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        }
    }

    fn add_tray_icon(&mut self) {
        let mut data = self.notify_data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_APP_TRAY;
        data.hIcon = self.icon;
        self.tooltip = self.mirror.tooltip(self.watcher.is_attached());
        copy_into(&mut data.szTip, &self.tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &data);
        }
    }

    fn remove_tray_icon(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.notify_data());
        }
    }

    fn update_tooltip(&mut self) {
        let tooltip = self.mirror.tooltip(self.watcher.is_attached());
        if tooltip == self.tooltip {
            return;
        }
        let mut data = self.notify_data();
        data.uFlags = NIF_TIP;
        copy_into(&mut data.szTip, &tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
        self.tooltip = tooltip;
    }

    fn show_balloon(&self, text: &str) {
        let mut data = self.notify_data();
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_ERROR;
        data.Anonymous.uTimeout = 10_000;
        copy_into(&mut data.szInfoTitle, "VolMirror");
        copy_into(&mut data.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn handle_notice(&self, notice: Option<Notice>) {
        if let Some(Notice::WriteFailing) = notice {
            self.show_balloon(&self.mirror.write_error_message());
        }
    }

    /// One watcher tick, plus an immediate read after a successful attach so the
    /// preamp follows the device the moment it is back.
    fn poll(&mut self) {
        for _ in 0..2 {
            let (audio, settings) = (&self.audio, self.mirror.settings());
            let with_sessions = settings.mode == OutputMode::Sessions;
            let event = self.watcher.poll(|| {
                audio.as_ref()?.open(&settings.device_name_contains, settings.pinned_device_id.as_deref(), with_sessions)
            });

            match event {
                Some(WatchEvent::Changed(reading)) => {
                    let notice = self.mirror.on_volume_changed(reading);
                    self.handle_notice(notice);
                    self.apply_sessions();
                    break;
                }
                Some(WatchEvent::Availability(true)) => continue,
                _ => break,
            }
        }
        self.update_tooltip();
    }

    /// A render device came, went or changed state: re-read at once, so an
    /// unplug detaches and a returning device re-attaches without waiting.
    fn on_devices_changed(&mut self) {
        if self.watcher.is_attached() {
            self.poll();
        }
        if !self.watcher.is_attached() {
            self.watcher.retry_now();
            self.poll();
        }
    }

    /// Sessions mode: brings every session on the endpoint to the mirrored
    /// level. Also run on the retry tick, which catches sessions whose creation
    /// was missed and undoes level changes made in the volume mixer.
    fn apply_sessions(&mut self) {
        let Some(level) = self.mirror.session_level() else { return };
        if let Some(sessions) = self.watcher.source_mut().and_then(|e| e.sessions()) {
            sessions.apply(level);
        }
    }

    fn retry_tick(&mut self) {
        let notice = self.mirror.retry_tick();
        self.handle_notice(notice);
        self.apply_sessions();
        self.update_tooltip();
    }

    fn toggle_pause(&mut self) {
        let notice = self.mirror.toggle_pause();
        self.handle_notice(notice);
        self.apply_sessions();
        self.update_tooltip();
    }

    fn toggle_autostart(&self) {
        if autostart::set_enabled(!autostart::is_enabled()).is_err() {
            self.show_balloon("Could not change the autostart setting. The Run registry key is not writable.");
        }
    }

    fn restore_unity_gain(&mut self) {
        // Nothing useful left to do on the way out if this fails.
        let _ = self.mirror.restore_unity_gain();

        // Session volumes outlive the app (Windows remembers them per
        // application), so leaving them low would make everything quiet with
        // no visible cause.
        if self.mirror.mode() == OutputMode::Sessions {
            if let Some(sessions) = self.watcher.source_mut().and_then(|e| e.sessions()) {
                sessions.apply(1.0);
            }
        }
    }

    fn quit(&mut self) {
        self.restore_unity_gain();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_POLL);
            let _ = KillTimer(Some(self.hwnd), TIMER_RETRY);
        }
        self.remove_tray_icon();
    }
}

/// Copies `text` into a fixed, NUL-terminated UTF-16 buffer, truncating.
fn copy_into(buf: &mut [u16], text: &str) {
    let max = buf.len().saturating_sub(1);
    let mut n = 0;
    for unit in text.encode_utf16().take(max) {
        buf[n] = unit;
        n += 1;
    }
    buf[n] = 0;
}

/// Builds and shows the context menu, then runs the chosen command. The menu's
/// modal loop dispatches timer messages back into the window procedure, so the
/// app is not borrowed while it is open.
fn show_menu(hwnd: HWND) {
    let Some(pause_label) = with_app(|app| (app.mirror.pause_label(), app.mirror.is_paused())) else {
        return;
    };
    let autostart_on = autostart::is_enabled();

    let command = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };

        let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let pause = wide_str(pause_label.0);
        let _ = AppendMenuW(menu, MF_STRING | check(pause_label.1), CMD_PAUSE as usize, PCWSTR(pause.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING | check(autostart_on), CMD_AUTOSTART as usize, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG as usize, w!("Open config folder"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, w!("Quit"));

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        // Without these two the menu does not close when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, cursor.x, cursor.y, Some(0), hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));

        let _ = DestroyMenu(menu);
        command.0 as u32
    };

    match command {
        CMD_PAUSE => {
            with_app(App::toggle_pause);
        }
        CMD_AUTOSTART => {
            with_app(|app| app.toggle_autostart());
        }
        CMD_OPEN_CONFIG => open_config_folder(),
        CMD_QUIT => {
            with_app(App::quit);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        _ => {}
    }
}

fn open_config_folder() {
    let Some(dir) = with_app(|app| app.mirror.settings().config_dir.clone()) else {
        return;
    };
    if !std::path::Path::new(&dir).is_dir() {
        return;
    }

    let args = wide_str(&format!("\"{dir}\""));
    unsafe {
        ShellExecuteW(None, w!("open"), w!("explorer.exe"), PCWSTR(args.as_ptr()), None, SW_SHOWNORMAL);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wparam.0 {
                TIMER_POLL => with_app(App::poll),
                TIMER_RETRY => with_app(App::retry_tick),
                _ => None,
            };
            LRESULT(0)
        }
        WM_APP_VOLUME => {
            VOLUME_PENDING.store(false, std::sync::atomic::Ordering::Release);
            with_app(App::poll);
            LRESULT(0)
        }
        WM_APP_DEVICES => {
            with_app(App::on_devices_changed);
            LRESULT(0)
        }
        WM_APP_SESSIONS => {
            with_app(App::apply_sessions);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            // Logout and shutdown never reach the Quit item. A hard kill still
            // cannot be caught; that case self-heals on the next launch, which
            // re-mirrors the current volume.
            if wparam.0 != 0 {
                with_app(App::restore_unity_gain);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.with(|c| c.get()) => {
            // Explorer restarted and took the icon with it.
            with_app(App::add_tray_icon);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

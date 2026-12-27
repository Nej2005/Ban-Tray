use crate::{
    canvas::{self, Canvas},
    providers::{self, Account, Limit, Provider, Reading},
    signin::{Event, SignIn, Step},
    startup,
    theme::{self, Mode, Theme},
    view::{self, Hit},
};
use chrono::Utc;
use std::{
    env, fs,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{Mutex, MutexGuard, OnceLock},
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{
        Com::CoTaskMemFree,
        LibraryLoader::GetModuleHandleW,
        Ole::{OleInitialize, OleUninitialize},
        RemoteDesktop::*,
        SystemInformation::GetTickCount,
    },
    UI::{
        Controls::{EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "BanTrayWindow.v1";
const TRAY: u32 = WM_APP + 1;
const UPDATE: u32 = WM_APP + 2;
const OPEN: u32 = WM_APP + 3;
/// The sign-in numbered by `wParam` has news.
const SIGNIN: u32 = WM_APP + 4;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const REFRESH_TIMER: usize = 1;
const CLOCK_TIMER: usize = 2;
const GLANCE_TIMER: usize = 3;
const GLANCE_CLASS: &str = "BanTrayGlance.v1";
/// Checking starts the provider CLIs, so it is rare in the background and on demand on screen.
const REFRESH_EVERY: u32 = 15 * 60;
/// Opening the panel refreshes readings older than this many seconds.
const REFRESH_ON_OPEN: i64 = 60;
/// Readings older than this many seconds are out of date. Allows for a slow check.
pub const STALE: i64 = 20 * 60;
/// At or below this percentage, quota is marked as low.
pub const LOW: u8 = 15;

pub struct Row {
    pub account: Account,
    pub reading: Option<Reading>,
    pub error: String,
}
impl Row {
    /// Windows that have not reset since the reading.
    fn current(&self) -> impl Iterator<Item = &Limit> {
        let now = Utc::now().timestamp();
        let limits = self.reading.iter().flat_map(|r| &r.limits);
        limits.filter(move |l| l.reset.is_none_or(|t| t > now))
    }
    /// The least quota left across all windows.
    pub fn lowest(&self) -> Option<u8> {
        self.current().map(Limit::percent).min()
    }
    /// Each length of limit the account has, such as "Weekly", with the least quota left in it.
    /// There is no number for one that has reset since the reading.
    pub fn windows(&self) -> Vec<(&str, Option<u8>)> {
        let mut all: Vec<(&str, Option<u8>)> = Vec::new();
        for limit in self.reading.iter().flat_map(|r| &r.limits) {
            if all.iter().all(|(window, _)| *window != limit.window) {
                let same = self.current().filter(|l| l.window == limit.window);
                all.push((&limit.window, same.map(Limit::percent).min()));
            }
        }
        all.sort_by_key(|(window, _)| match *window {
            "5-hour" => 0,
            "Weekly" => 1,
            _ => 2,
        });
        all
    }
}
pub struct App {
    pub rows: Vec<Row>,
    pub selected: usize,
    pub page: usize,
    pub hover: Option<Hit>,
    pub busy: bool,
    /// The text box renaming the selected tab, or 0.
    pub editor: usize,
    pub mode: Mode,
    pub theme: &'static Theme,
    pub signin: Option<SignIn>,
    /// Numbers each sign-in, so news from a cancelled one is ignored.
    signins: usize,
    /// The text box for the sign-in code, or 0.
    code_box: usize,
    /// When the last refresh started.
    checked: i64,
    queued: bool,
    locked: bool,
    modal: bool,
    /// Where the panel was opened from, so it stays put when its height changes.
    anchor: POINT,
    /// The window that sums up every account while the tray icon is pointed at.
    glance: usize,
    /// Where the pointer was last known to be on the tray icon.
    pointed: POINT,
    /// When losing focus last hid the panel.
    dismissed: u32,
    recreated: u32,
}
const PROVIDERS: [Provider; 3] = [Provider::Codex, Provider::Antigravity, Provider::Claude];
static APP: OnceLock<Mutex<App>> = OnceLock::new();
fn app() -> MutexGuard<'static, App> {
    APP.get().unwrap().lock().unwrap()
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn folder() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap()).join("Ban-Tray")
}
fn config() -> PathBuf {
    folder().join("accounts.json")
}
fn settings() -> PathBuf {
    folder().join("settings.json")
}
/// Holds one folder for each account that was signed in from Ban-Tray.
fn profiles() -> PathBuf {
    folder().join("profiles")
}
/// Whether Ban-Tray made this folder. Only these are ever deleted.
fn is_ours(profile: &Path) -> bool {
    profile.parent() == Some(&profiles()) && profile.file_name().is_some()
}
fn new_profile(provider: Provider) -> Result<PathBuf, String> {
    let name = provider.name().to_lowercase();
    let path = (2..)
        .map(|n| profiles().join(format!("{name}-{n}")))
        .find(|p| !p.exists())
        .unwrap();
    fs::create_dir_all(&path)
        .map_err(|e| format!("The account folder could not be made.\n\n{e}"))?;
    Ok(path)
}
/// "Antigravity 2" for the second account of a provider, and so on.
fn new_label(provider: Provider, accounts: &[Account]) -> String {
    let count = accounts.iter().filter(|a| a.provider == provider).count();
    (count.max(1) + 1..)
        .map(|n| format!("{} {n}", provider.name()))
        .find(|name| accounts.iter().all(|a| a.label != *name))
        .unwrap()
}
fn save(accounts: &[Account]) -> Result<(), String> {
    let path = config();
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec_pretty(accounts).unwrap())
        .and_then(|_| fs::rename(&temp, &path))
        .map_err(|e| e.to_string())
}
fn accounts() -> Result<Vec<Account>, String> {
    match fs::read(config()) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Invalid accounts.json. Correct the file and reopen Ban-Tray.".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let a = providers::defaults();
            save(&a)?;
            Ok(a)
        }
        Err(e) => Err(e.to_string()),
    }
}
fn row(account: Account) -> Row {
    Row {
        account,
        reading: None,
        error: String::new(),
    }
}
fn popup_message(hwnd: HWND, s: &str) {
    unsafe {
        MessageBoxW(
            hwnd,
            wide(s).as_ptr(),
            wide("Ban-Tray").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn run() {
    unsafe {
        let diagnostic = env::args().any(|a| a == "--check");
        if diagnostic {
            let mut failed = false;
            for a in accounts().unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1)
            }) {
                match providers::read(&a) {
                    Ok(r) => println!(
                        "{} / {}: {} windows, {} with reset times",
                        a.provider.name(),
                        a.label,
                        r.limits.len(),
                        r.limits.iter().filter(|v| v.reset.is_some()).count()
                    ),
                    Err(e) => {
                        failed = true;
                        println!("{} / {}: {e}", a.provider.name(), a.label);
                    }
                }
            }
            std::process::exit(if failed { 1 } else { 0 })
        }
        let class = wide(CLASS);
        let existing = FindWindowW(class.as_ptr(), null());
        if !existing.is_null() {
            // Only this program was just started by the user, so it passes on the right to take focus.
            let mut process = 0;
            GetWindowThreadProcessId(existing, &mut process);
            AllowSetForegroundWindow(process);
            PostMessageW(existing, OPEN, 0, 0);
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let list = match accounts() {
            Ok(v) => v,
            Err(e) => {
                popup_message(null_mut(), &e);
                return;
            }
        };
        let mode = theme::load(&settings());
        let _ = APP.set(Mutex::new(App {
            rows: list.into_iter().map(row).collect(),
            selected: 0,
            page: 0,
            hover: None,
            busy: false,
            editor: 0,
            mode,
            theme: mode.theme(),
            signin: None,
            signins: 0,
            code_box: 0,
            checked: 0,
            queued: false,
            locked: false,
            modal: false,
            anchor: zeroed(),
            glance: 0,
            pointed: zeroed(),
            dismissed: 0,
            recreated: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
        }));
        canvas::load_fonts();
        theme::color_menus(mode.light());
        let ole = OleInitialize(null()) >= 0;
        startup::register();
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW | CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            wide("Ban-Tray").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        round_corners(hwnd);
        create_glance(instance);
        tray(hwnd, NIM_ADD);
        WTSRegisterSessionNotification(hwnd, 0);
        // The tolerance lets Windows wake once for several programs.
        SetCoalescableTimer(hwnd, REFRESH_TIMER, REFRESH_EVERY * 1000, None, 60_000);
        refresh(hwnd);
        if env::args().any(|a| a == "--open") {
            open_panel_at(hwnd, tray_corner());
        }
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let editing = msg.message == WM_KEYDOWN && msg.hwnd as usize == app().editor;
            if editing && matches!(msg.wParam as u16, VK_RETURN | VK_ESCAPE) {
                finish_rename(hwnd, msg.wParam as u16 == VK_RETURN);
                continue;
            }
            let coding = msg.message == WM_KEYDOWN && msg.hwnd as usize == app().code_box;
            if coding && matches!(msg.wParam as u16, VK_RETURN | VK_ESCAPE) {
                if msg.wParam as u16 == VK_RETURN {
                    submit_code(hwnd);
                } else {
                    cancel_signin(hwnd);
                }
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if ole {
            OleUninitialize()
        }
    }
}

unsafe fn round_corners(hwnd: HWND) {
    // Windows 10 ignores this and keeps square corners.
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
        (&DWMWCP_ROUND as *const i32).cast(),
        size_of::<i32>() as u32,
    );
}
unsafe fn create_glance(instance: HINSTANCE) {
    let class = wide(GLANCE_CLASS);
    let wc = WNDCLASSW {
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(glance_proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..zeroed()
    };
    RegisterClassW(&wc);
    // It never takes focus or clicks, like a tooltip.
    let glance = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        class.as_ptr(),
        wide("Ban-Tray").as_ptr(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if !glance.is_null() {
        round_corners(glance);
        app().glance = glance as usize;
    }
}
unsafe extern "system" fn glance_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let width = view::glance_size(app().rows.len()).0;
            paint_with(h, width, view::draw_glance);
            0
        }
        WM_ERASEBKGND => 1,
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        _ => DefWindowProcW(h, msg, w, l),
    }
}
/// Shows the summary beside the tray icon, unless the panel or a menu already covers it.
unsafe fn show_glance(hwnd: HWND) {
    let at = cursor();
    let (glance, accounts, modal) = {
        let mut s = app();
        s.pointed = at;
        (s.glance as HWND, s.rows.len(), s.modal)
    };
    if modal || IsWindowVisible(hwnd) != 0 || IsWindowVisible(glance) != 0 {
        return;
    }
    let (area, dpi) = screen_at(at);
    let (width, height) = view::glance_size(accounts);
    let scale = dpi.min((area.right - area.left - 12) as f32 / width);
    let (w, h) = (
        (width * scale).round() as i32,
        (height * scale).round() as i32,
    );
    let x = (at.x - w / 2).clamp(area.left + 6, area.right - w - 6);
    let y = if at.y < area.top {
        area.top + 6
    } else if at.y >= area.bottom {
        area.bottom - h - 6
    } else if at.y - h - 24 >= area.top {
        // Icons in the overflow menu are not on the taskbar itself.
        at.y - h - 24
    } else {
        at.y + 24
    };
    SetWindowPos(
        glance,
        HWND_TOPMOST,
        x,
        y,
        w,
        h,
        SWP_SHOWWINDOW | SWP_NOACTIVATE,
    );
    InvalidateRect(glance, null(), 0);
    SetTimer(hwnd, GLANCE_TIMER, 150, None);
    // Timed checks stop while the computer is not in use.
    refresh_if_old(hwnd, STALE);
}
unsafe fn hide_glance(hwnd: HWND) {
    KillTimer(hwnd, GLANCE_TIMER);
    ShowWindow(app().glance as HWND, SW_HIDE);
}
/// The pointer moved on the tray icon. Resting there shows the summary, even where the taskbar
/// does not ask for one.
unsafe fn point_at_icon(hwnd: HWND) {
    let glance = {
        let mut s = app();
        s.pointed = cursor();
        s.glance as HWND
    };
    if IsWindowVisible(glance) == 0 {
        SetTimer(hwnd, GLANCE_TIMER, 400, None);
    }
}
/// Shows the summary once the pointer has rested, and hides it when the pointer has left. The
/// taskbar normally reports leaving, but not always.
unsafe fn check_pointer(hwnd: HWND) {
    let (from, glance, now) = {
        let s = app();
        (s.pointed, s.glance as HWND, cursor())
    };
    let near = (now.x - from.x).abs() <= 28 && (now.y - from.y).abs() <= 28;
    if !near {
        hide_glance(hwnd);
    } else if IsWindowVisible(glance) == 0 {
        KillTimer(hwnd, GLANCE_TIMER);
        show_glance(hwnd);
    }
}

fn refresh(hwnd: HWND) {
    let list = {
        let mut s = app();
        if s.locked {
            return;
        }
        if s.busy {
            s.queued = true;
            return;
        }
        s.busy = true;
        s.checked = Utc::now().timestamp();
        s.rows.iter().map(|r| r.account.clone()).collect::<Vec<_>>()
    };
    let target = hwnd as usize;
    thread::spawn(move || {
        for account in list {
            if app().locked {
                break;
            }
            let result = providers::read(&account);
            if let Some(r) = app()
                .rows
                .iter_mut()
                .find(|r| r.account.same_profile(&account))
            {
                match result {
                    Ok(reading) => {
                        r.reading = Some(reading);
                        r.error.clear()
                    }
                    Err(e) => {
                        r.reading = None;
                        r.error = e
                    }
                }
            }
            unsafe {
                PostMessageW(target as HWND, UPDATE, 0, 0);
            }
        }
        {
            app().busy = false;
        }
        unsafe {
            PostMessageW(target as HWND, UPDATE, 1, 0);
        }
    });
}
/// Refreshes if the last one started more than `seconds` ago.
fn refresh_if_old(hwnd: HWND, seconds: i64) {
    let age = Utc::now().timestamp() - app().checked;
    if age > seconds {
        refresh(hwnd);
    }
}
/// Whether nobody has used the computer since about the last timed check.
fn unattended() -> bool {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        GetLastInputInfo(&mut last) != 0
            && GetTickCount().wrapping_sub(last.dwTime) >= REFRESH_EVERY * 1000
    }
}
fn lowest(s: &App) -> Option<u8> {
    let now = Utc::now().timestamp();
    s.rows
        .iter()
        .filter(|r| r.reading.as_ref().is_some_and(|v| now - v.at < STALE))
        .filter_map(Row::lowest)
        .min()
}
/// The BT icon, white on black, and inverted when quota is low. See `build.rs`.
unsafe fn tray_icon(low: bool) -> HICON {
    let id = if low { 2 } else { 1 };
    let size = GetSystemMetrics(SM_CXSMICON);
    LoadImageW(
        GetModuleHandleW(null()),
        id as *const u16,
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR,
    )
}
unsafe fn tray(hwnd: HWND, action: u32) {
    let value = lowest(&app());
    let mut d: NOTIFYICONDATAW = zeroed();
    d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    // Without NIF_SHOWTIP, Windows leaves showing something on hover to `show_glance`. The text
    // still names the icon for screen readers.
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = TRAY;
    d.hIcon = tray_icon(value.is_some_and(|n| n <= LOW));
    let tip = wide(
        &value
            .map(|n| format!("Ban-Tray · lowest quota left {n}%"))
            .unwrap_or_else(|| "Ban-Tray · click for account usage".into()),
    );
    d.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(action, &d);
    if action == NIM_ADD {
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
    DestroyIcon(d.hIcon);
}
/// The usable part of the screen around a point, and its scaling.
unsafe fn screen_at(point: POINT) -> (RECT, f32) {
    let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(monitor, &mut info);
    let (mut dpi, mut dpi_y) = (96, 96);
    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    (info.rcWork, dpi as f32 / 96.)
}
/// The corner beside the tray, for when the panel is opened from Windows Search.
unsafe fn tray_corner() -> POINT {
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as u32;
    let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    GetMonitorInfoW(primary, &mut info);
    let bar_on_top = info.rcWork.top > info.rcMonitor.top;
    POINT {
        x: info.rcWork.right - 1,
        y: if bar_on_top {
            info.rcWork.top
        } else {
            info.rcWork.bottom - 1
        },
    }
}
unsafe fn open_panel(hwnd: HWND) {
    open_panel_at(hwnd, cursor())
}
/// An open panel stays where it is.
unsafe fn open_panel_at(hwnd: HWND, at: POINT) {
    let (point, accounts) = {
        let mut s = app();
        if IsWindowVisible(hwnd) == 0 {
            s.anchor = at;
            s.hover = None;
        }
        (s.anchor, s.rows.len())
    };
    hide_glance(hwnd);
    let (area, dpi) = screen_at(point);
    let (width, height) = (view::WIDTH, view::height(accounts));
    // Many accounts on a small screen shrink the panel instead of cutting it off.
    let scale = dpi
        .min((area.right - area.left) as f32 / width)
        .min((area.bottom - area.top - 12) as f32 / height);
    let w = (width * scale).round() as i32;
    let h = (height * scale).round() as i32;
    let x = (point.x - w / 2).clamp(area.left, area.right - w);
    let y = if point.y < (area.top + area.bottom) / 2 {
        area.top + 6
    } else {
        area.bottom - h - 6
    };
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    place_code_box(hwnd);
    InvalidateRect(hwnd, null(), 0);
    // Keeps countdowns current while they can be seen.
    SetTimer(hwnd, CLOCK_TIMER, 30_000, None);
    refresh_if_old(hwnd, REFRESH_ON_OPEN);
}
unsafe fn hide(hwnd: HWND) {
    finish_rename(hwnd, true);
    KillTimer(hwnd, CLOCK_TIMER);
    ShowWindow(hwnd, SW_HIDE);
}
unsafe fn select(hwnd: HWND, index: usize) {
    finish_rename(hwnd, true);
    {
        let mut s = app();
        s.selected = index.min(s.rows.len().saturating_sub(1));
        s.page = 0;
    }
    InvalidateRect(hwnd, null(), 0);
}
unsafe fn turn_page(hwnd: HWND, page: impl Fn(usize) -> usize) {
    {
        let mut s = app();
        let count = s.rows.get(s.selected).map_or(1, view::pages);
        s.page = page(s.page).min(count - 1);
    }
    InvalidateRect(hwnd, null(), 0);
}
unsafe fn target_at(hwnd: HWND, l: LPARAM) -> Option<Hit> {
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let scale = r.right.max(1) as f32 / view::WIDTH;
    let x = (l & 0xffff) as i16 as f32 / scale;
    let y = (l >> 16 & 0xffff) as i16 as f32 / scale;
    view::targets(&app())
        .into_iter()
        .find(|(area, _)| area.contains(x, y))
        .map(|(_, hit)| hit)
}
/// The screen position under a panel button, where its menu opens.
unsafe fn below(hwnd: HWND, hit: Hit) -> POINT {
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let scale = r.right.max(1) as f32 / view::WIDTH;
    let mut p: POINT = zeroed();
    if let Some((area, _)) = view::targets(&app()).iter().find(|(_, h)| *h == hit) {
        p.x = (area.x * scale) as i32;
        p.y = ((area.y + area.h + 4.) * scale) as i32;
    }
    ClientToScreen(hwnd, &mut p);
    p
}
/// A text box without a border or margins, so its text sits exactly where drawn text would.
unsafe fn text_box(hwnd: HWND, text: &str, font: HFONT) -> HWND {
    let edit = CreateWindowExW(
        0,
        wide("EDIT").as_ptr(),
        wide(text).as_ptr(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
        0,
        0,
        0,
        0,
        hwnd,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if edit.is_null() {
        DeleteObject(font);
        return edit;
    }
    SendMessageW(edit, WM_SETFONT, font as usize, 0);
    let margins = (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize;
    SendMessageW(edit, EM_SETMARGINS, margins, 0);
    edit
}
unsafe fn close_text_box(edit: HWND) {
    let font = SendMessageW(edit, WM_GETFONT, 0, 0);
    DestroyWindow(edit);
    DeleteObject(font as HGDIOBJ);
}
unsafe fn place_code_box(hwnd: HWND) {
    let edit = app().code_box as HWND;
    if edit.is_null() {
        return;
    }
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let scale = r.right.max(1) as f32 / view::WIDTH;
    let px = |v: f32| (v * scale).round() as i32;
    let b = view::CODE_BOX;
    MoveWindow(edit, px(b.x), px(b.y), px(b.w), px(b.h), 1);
    SetFocus(edit);
}
unsafe fn open_code_box(hwnd: HWND) {
    close_code_box();
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let scale = r.right.max(1) as f32 / view::WIDTH;
    let edit = text_box(hwnd, "", canvas::font(12.5 * scale, false));
    app().code_box = edit as usize;
    place_code_box(hwnd);
}
unsafe fn close_code_box() {
    let edit = std::mem::take(&mut app().code_box) as HWND;
    if !edit.is_null() {
        close_text_box(edit);
    }
}
unsafe fn submit_code(hwnd: HWND) {
    let edit = app().code_box as HWND;
    let mut text = [0u16; 4096];
    let length = GetWindowTextW(edit, text.as_mut_ptr(), text.len() as i32);
    let code = String::from_utf16_lossy(&text[..length.max(0) as usize]);
    if code.trim().is_empty() {
        return;
    }
    close_code_box();
    if let Some(s) = app().signin.as_mut() {
        s.submit(&code);
    }
    SetFocus(hwnd);
    InvalidateRect(hwnd, null(), 0);
}

/// Starts the provider's sign-in for one more account, in a new folder of its own.
unsafe fn sign_in(hwnd: HWND, provider: Provider) {
    match new_profile(provider) {
        Ok(profile) => start_signin(hwnd, provider, profile),
        Err(e) => popup_message(hwnd, &e),
    }
}
unsafe fn start_signin(hwnd: HWND, provider: Provider, profile: PathBuf) {
    let id = {
        let mut s = app();
        s.signins += 1;
        s.signins
    };
    let target = hwnd as usize;
    let notify = move || unsafe {
        PostMessageW(target as HWND, SIGNIN, id, 0);
    };
    match SignIn::start(provider, profile.clone(), notify) {
        Ok(signin) => {
            app().signin = Some(signin);
            open_panel(hwnd);
        }
        Err(e) => {
            discard(&profile);
            popup_message(hwnd, &e);
        }
    }
}
/// Deletes the folder of a sign-in that is no longer wanted.
fn discard(profile: &Path) {
    if is_ours(profile) {
        let _ = fs::remove_dir_all(profile);
    }
}
/// Ends the open sign-in and returns its account, which has not been added.
unsafe fn end_signin() -> Option<(Provider, PathBuf)> {
    close_code_box();
    // Taken out first: ending the CLI takes a moment, and must not hold up the lock.
    let signin = app().signin.take()?;
    Some((signin.provider, signin.profile.clone()))
}
unsafe fn cancel_signin(hwnd: HWND) {
    if let Some((_, profile)) = end_signin() {
        discard(&profile);
    }
    SetFocus(hwnd);
    InvalidateRect(hwnd, null(), 0);
}
unsafe fn retry_signin(hwnd: HWND) {
    if let Some((provider, profile)) = end_signin() {
        start_signin(hwnd, provider, profile);
    }
}
unsafe fn signin_news(hwnd: HWND, id: usize) {
    let events: Vec<_> = match app() {
        s if s.signins != id => return,
        s => s.signin.iter().flat_map(|x| x.events.try_iter()).collect(),
    };
    for event in events {
        match event {
            Event::Page(url) => {
                // Set before the browser opens, because it takes the focus.
                set_step(Step::Code);
                open_code_box(hwnd);
                let result = ShellExecuteW(
                    hwnd,
                    wide("open").as_ptr(),
                    wide(&url).as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                );
                if result as isize <= 32 {
                    close_code_box();
                    set_step(Step::Failed("Windows could not open your browser.".into()));
                }
            }
            Event::Done(Err(e)) => {
                close_code_box();
                set_step(Step::Failed(e));
            }
            Event::Done(Ok(())) => {
                if let Some((provider, profile)) = end_signin() {
                    let label = {
                        let list: Vec<_> = app().rows.iter().map(|r| r.account.clone()).collect();
                        new_label(provider, &list)
                    };
                    add_account(
                        hwnd,
                        Account {
                            provider,
                            label,
                            profile: Some(profile),
                        },
                    );
                }
            }
        }
    }
    InvalidateRect(hwnd, null(), 0);
}
fn set_step(step: Step) {
    if let Some(s) = app().signin.as_mut() {
        s.step = step;
    }
}
unsafe fn set_mode(hwnd: HWND, mode: Mode) {
    app().mode = mode;
    apply_mode(hwnd);
    if let Err(e) = theme::save(&settings(), mode) {
        popup_message(
            hwnd,
            &format!("The color choice could not be saved.\n\n{e}"),
        );
    }
}
/// Also called when Windows changes its own colors.
unsafe fn apply_mode(hwnd: HWND) {
    let (light, code_box) = {
        let mut s = app();
        let theme = s.mode.theme();
        // Windows announces many settings, and most have nothing to do with colors.
        if std::ptr::eq(s.theme, theme) {
            return;
        }
        s.theme = theme;
        (s.mode.light(), s.code_box as HWND)
    };
    theme::color_menus(light);
    if !code_box.is_null() {
        InvalidateRect(code_box, null(), 1);
    }
    InvalidateRect(hwnd, null(), 0);
}
unsafe fn open_claude(hwnd: HWND) {
    let profile = {
        let s = app();
        s.rows.get(s.selected).map(|r| r.account.profile.clone())
    };
    if let Some(Err(e)) = profile.map(|p| providers::open_claude(&p)) {
        popup_message(hwnd, &e);
    }
}
/// Places a text box over the selected tab's name.
unsafe fn start_rename(hwnd: HWND) {
    if app().signin.is_some() {
        return;
    }
    finish_rename(hwnd, true);
    let mut r: RECT = zeroed();
    GetClientRect(hwnd, &mut r);
    let scale = r.right.max(1) as f32 / view::WIDTH;
    let (area, name) = {
        let s = app();
        let Some(row) = s.rows.get(s.selected) else {
            return;
        };
        (view::name_box(&s), row.account.name().to_owned())
    };
    let px = |v: f32| (v * scale).round() as i32;
    let font = canvas::font(view::NAME_SIZE * scale, true);
    let editor = text_box(hwnd, &name, font);
    if editor.is_null() {
        return;
    }
    MoveWindow(editor, px(area.x), px(area.y), px(area.w), px(area.h), 1);
    SendMessageW(editor, EM_SETLIMITTEXT, 40, 0);
    SendMessageW(editor, EM_SETSEL, 0, -1);
    app().editor = editor as usize;
    SetFocus(editor);
    InvalidateRect(hwnd, null(), 0);
}
/// Closes the rename box, keeping what was typed if `keep`. An empty name restores the provider's.
unsafe fn finish_rename(hwnd: HWND, keep: bool) {
    // Closing the box reports lost focus, which calls this again and finds nothing to do.
    let editor = std::mem::take(&mut app().editor) as HWND;
    if editor.is_null() {
        return;
    }
    let mut text = [0u16; 64];
    let length = GetWindowTextW(editor, text.as_mut_ptr(), text.len() as i32);
    close_text_box(editor);
    if keep {
        let name = String::from_utf16_lossy(&text[..length.max(0) as usize]);
        let result = {
            let mut s = app();
            let i = s.selected;
            let old = s.rows[i].account.label.clone();
            s.rows[i].account.rename(&name);
            let list: Vec<_> = s.rows.iter().map(|r| r.account.clone()).collect();
            let result = if list[i].label == old {
                Ok(())
            } else {
                save(&list)
            };
            if result.is_err() {
                s.rows[i].account.label = old;
            }
            result
        };
        if let Err(e) = result {
            popup_message(hwnd, &format!("The new name could not be saved.\n\n{e}"));
        }
    }
    InvalidateRect(hwnd, null(), 0);
}
unsafe fn click(hwnd: HWND, hit: Hit) {
    let selected = app().selected;
    match hit {
        // Clicking the open tab again must not end a rename started by a double-click.
        Hit::Tab(i) if i == selected => {}
        Hit::Tab(i) => select(hwnd, i),
        Hit::Rename => start_rename(hwnd),
        Hit::Page(i) => turn_page(hwnd, |_| i),
        Hit::Add => add_menu(hwnd),
        Hit::Refresh => {
            if !app().busy {
                refresh(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        Hit::More => menu(hwnd, below(hwnd, hit)),
        Hit::Close => {
            cancel_signin(hwnd);
            hide(hwnd)
        }
        Hit::Theme => {
            let mode = app().mode.opposite();
            set_mode(hwnd, mode)
        }
        Hit::Retry => retry_signin(hwnd),
        Hit::Cancel => cancel_signin(hwnd),
        Hit::OpenClaude => open_claude(hwnd),
    }
}
unsafe fn provider_items() -> HMENU {
    let m = CreatePopupMenu();
    for (i, p) in PROVIDERS.iter().enumerate() {
        AppendMenuW(
            m,
            MF_STRING,
            10 + i,
            wide(&format!("Sign in to {}…", p.name())).as_ptr(),
        );
    }
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    let folders = CreatePopupMenu();
    for (i, p) in PROVIDERS.iter().enumerate() {
        let name = wide(&format!("{} folder…", p.name()));
        AppendMenuW(folders, MF_STRING, 15 + i, name.as_ptr());
    }
    let title = wide("Use a folder that is already signed in");
    AppendMenuW(m, MF_POPUP, folders as usize, title.as_ptr());
    m
}
/// Runs a choice from `provider_items`.
unsafe fn add_chosen(hwnd: HWND, id: usize) {
    match id {
        10..=12 => sign_in(hwnd, PROVIDERS[id - 10]),
        15..=17 => add_profile(hwnd, PROVIDERS[id - 15]),
        _ => {}
    }
}
/// Shows a menu and returns the chosen item. The panel stays open meanwhile.
unsafe fn track(hwnd: HWND, m: HMENU, p: POINT) -> usize {
    finish_rename(hwnd, true);
    SetForegroundWindow(hwnd);
    app().modal = true;
    let id = TrackPopupMenu(
        m,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        p.x,
        p.y,
        0,
        hwnd,
        null(),
    ) as usize;
    DestroyMenu(m);
    id
}
unsafe fn add_menu(hwnd: HWND) {
    let id = track(hwnd, provider_items(), below(hwnd, Hit::Add));
    add_chosen(hwnd, id);
    app().modal = false;
}
unsafe fn menu(hwnd: HWND, at: POINT) {
    // An open sign-in is finished or cancelled first.
    if app().signin.is_some() {
        open_panel(hwnd);
        return;
    }
    let m = CreatePopupMenu();
    AppendMenuW(m, MF_STRING, 2, wide("Refresh all accounts").as_ptr());
    AppendMenuW(
        m,
        MF_POPUP,
        provider_items() as usize,
        wide("Add account").as_ptr(),
    );
    let accounts = account_items();
    if !accounts.is_empty() {
        let removable = CreatePopupMenu();
        for (i, text) in accounts.iter().enumerate() {
            AppendMenuW(removable, MF_STRING, 100 + i, wide(text).as_ptr());
        }
        let text = wide("Remove account");
        AppendMenuW(m, MF_POPUP, removable as usize, text.as_ptr());
    }
    let themes = CreatePopupMenu();
    for (i, (mode, name)) in Mode::ALL.iter().enumerate() {
        let checked = if *mode == app().mode { MF_CHECKED } else { 0 };
        AppendMenuW(themes, MF_STRING | checked, 20 + i, wide(name).as_ptr());
    }
    AppendMenuW(m, MF_POPUP, themes as usize, wide("Theme").as_ptr());
    let starts = startup::starts_with_windows();
    let checked = if starts { MF_CHECKED } else { 0 };
    let text = wide("Start with Windows");
    AppendMenuW(m, MF_STRING | checked, 7, text.as_ptr());
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    AppendMenuW(m, MF_STRING, 3, wide("Quit Ban-Tray").as_ptr());
    let id = track(hwnd, m, at);
    match id {
        2 => refresh(hwnd),
        3 => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        7 => {
            if let Err(e) = startup::set_start_with_windows(!starts) {
                popup_message(
                    hwnd,
                    &format!("The startup setting could not be changed.\n\n{e}"),
                );
            }
        }
        10..=17 => add_chosen(hwnd, id),
        20..=22 => set_mode(hwnd, Mode::ALL[id - 20].0),
        i if i >= 100 => remove_account(hwnd, i - 100),
        _ => {}
    }
    app().modal = false;
}
/// Every account as a menu line, with its email in a column of its own.
fn account_items() -> Vec<String> {
    let line = |r: &Row| {
        let name = if r.account.name().starts_with(r.account.provider.name()) {
            r.account.name().to_owned()
        } else {
            r.account.title()
        };
        let email = r.reading.as_ref().and_then(|v| v.email.as_deref());
        let text = email.map_or(name.clone(), |e| format!("{name}\t{e}"));
        // A single & would underline the next letter instead of showing.
        text.replace('&', "&&")
    };
    app().rows.iter().map(line).collect()
}
/// What can be done with the open tab, shown by a right-click on it.
unsafe fn tab_menu(hwnd: HWND, at: POINT) {
    let claude = {
        let s = app();
        let Some(row) = s.rows.get(s.selected) else {
            return;
        };
        row.account.provider == Provider::Claude
    };
    let m = CreatePopupMenu();
    AppendMenuW(m, MF_STRING, 1, wide("Rename\tF2").as_ptr());
    if claude {
        AppendMenuW(m, MF_STRING, 2, wide("Open Claude Code").as_ptr());
    }
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    AppendMenuW(m, MF_STRING, 3, wide("Remove account…\tDel").as_ptr());
    let id = track(hwnd, m, at);
    app().modal = false;
    match id {
        1 => start_rename(hwnd),
        2 => open_claude(hwnd),
        3 => {
            let open = app().selected;
            remove_account(hwnd, open)
        }
        _ => {}
    }
}
/// Asks, then removes the account of tab `i`.
unsafe fn remove_account(hwnd: HWND, i: usize) {
    finish_rename(hwnd, true);
    let (open, mut list): (_, Vec<_>) = {
        let s = app();
        let list = s.rows.iter().map(|r| r.account.clone()).collect();
        (s.selected, list)
    };
    if i >= list.len() {
        return;
    }
    let account = list.remove(i);
    let ours = account.profile.clone().filter(|p| is_ours(p));
    let effect = if ours.is_some() {
        "This deletes the folder Ban-Tray made for this account, with its sign-in \
         and any chats started from it. Your other accounts are not affected."
    } else {
        "Your sign-in and files are kept."
    };
    // The panel stays open behind the question.
    app().modal = true;
    let question = format!("Remove {} from Ban-Tray?\n\n{effect}", account.title());
    let answer = MessageBoxW(
        hwnd,
        wide(&question).as_ptr(),
        wide("Ban-Tray").as_ptr(),
        MB_YESNO | MB_ICONQUESTION,
    );
    if answer == IDYES {
        match save(&list) {
            Ok(()) => {
                app().rows.retain(|r| r.account != account);
                // The open tab stays open when one before it goes away.
                select(hwnd, if i < open { open - 1 } else { open });
                tray(hwnd, NIM_MODIFY);
                if let Some(folder) = ours {
                    delete_folder(folder);
                }
                open_panel(hwnd);
            }
            Err(e) => popup_message(hwnd, &e),
        }
    }
    app().modal = false;
}
/// Deletes a removed account's folder. A check that is still running can hold its files open, so
/// this keeps trying for longer than any check may take.
fn delete_folder(folder: PathBuf) {
    thread::spawn(move || {
        for _ in 0..25 {
            let result = fs::remove_dir_all(&folder);
            if result.is_ok() || !folder.exists() {
                return;
            }
            thread::sleep(std::time::Duration::from_secs(2));
        }
        let text = "The account was removed, but its folder could not be deleted. It still holds the sign-in:";
        popup_message(null_mut(), &format!("{text}\n\n{}", folder.display()));
    });
}
unsafe fn add_profile(hwnd: HWND, provider: Provider) {
    let title = wide(&format!(
        "Choose the signed-in {} profile folder",
        provider.name()
    ));
    let mut bi: BROWSEINFOW = zeroed();
    bi.hwndOwner = hwnd;
    bi.lpszTitle = title.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    let item = SHBrowseForFolderW(&bi);
    if item.is_null() {
        return;
    }
    let mut buf = [0u16; 260];
    let ok = SHGetPathFromIDListW(item, buf.as_mut_ptr());
    CoTaskMemFree(item.cast());
    if ok == 0 {
        return;
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(
        &buf[..buf.iter().position(|x| *x == 0).unwrap_or(buf.len())],
    ));
    let known = app()
        .rows
        .iter()
        .position(|r| r.account.provider == provider && r.account.profile.as_ref() == Some(&path));
    if let Some(i) = known {
        select(hwnd, i);
        return;
    }
    let label = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    add_account(
        hwnd,
        Account {
            provider,
            label,
            profile: Some(path),
        },
    );
}
unsafe fn add_account(hwnd: HWND, account: Account) {
    let mut list: Vec<_> = app().rows.iter().map(|r| r.account.clone()).collect();
    list.push(account.clone());
    match save(&list) {
        Ok(()) => {
            app().rows.push(row(account));
            select(hwnd, list.len() - 1);
            refresh(hwnd);
            open_panel(hwnd)
        }
        Err(e) => popup_message(hwnd, &e),
    }
}

unsafe fn cursor() -> POINT {
    let mut p: POINT = zeroed();
    GetCursorPos(&mut p);
    p
}
unsafe fn set_hover(hwnd: HWND, hit: Option<Hit>) {
    let changed = std::mem::replace(&mut app().hover, hit) != hit;
    if changed {
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        OPEN => open_panel_at(h, tray_corner()),
        SIGNIN => signin_news(h, w),
        WM_SETTINGCHANGE => apply_mode(h),
        TRAY => match (l as u32) & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => {
                // Clicking the icon takes focus first, which already closed an open panel.
                let just_closed = GetTickCount().wrapping_sub(app().dismissed) < 300;
                if IsWindowVisible(h) != 0 {
                    hide(h);
                } else if !just_closed {
                    open_panel(h);
                }
            }
            WM_CONTEXTMENU => {
                hide_glance(h);
                menu(h, cursor())
            }
            NIN_POPUPOPEN => show_glance(h),
            NIN_POPUPCLOSE => hide_glance(h),
            WM_MOUSEMOVE => point_at_icon(h),
            _ => {}
        },
        UPDATE => {
            tray(h, NIM_MODIFY);
            InvalidateRect(h, null(), 0);
            let glance = app().glance as HWND;
            // Without a window, this would repaint the whole screen.
            if !glance.is_null() {
                InvalidateRect(glance, null(), 0);
            }
            let rerun = {
                let mut s = app();
                w == 1 && std::mem::take(&mut s.queued)
            };
            if rerun {
                refresh(h)
            }
        }
        WM_TIMER if w == REFRESH_TIMER => {
            if IsWindowVisible(h) != 0 || !unattended() {
                refresh(h)
            }
        }
        WM_TIMER if w == GLANCE_TIMER => check_pointer(h),
        WM_TIMER => {
            InvalidateRect(h, null(), 0);
        }
        WM_WTSSESSION_CHANGE => {
            if w == WTS_SESSION_LOCK as usize {
                app().locked = true
            } else if w == WTS_SESSION_UNLOCK as usize {
                app().locked = false;
                refresh_if_old(h, REFRESH_ON_OPEN)
            }
        }
        WM_PAINT => paint_with(h, view::WIDTH, view::draw),
        WM_ERASEBKGND => return 1,
        WM_ACTIVATE if (w & 0xffff) == WA_INACTIVE as usize => {
            // Signing in happens in the browser, so the panel waits beside it.
            let waiting = {
                let s = app();
                s.modal || s.signin.is_some()
            };
            if !waiting && IsWindowVisible(h) != 0 {
                app().dismissed = GetTickCount();
                hide(h);
            }
        }
        WM_MOUSEWHEEL => {
            let up = (w >> 16) as i16 > 0;
            turn_page(h, |p| if up { p.saturating_sub(1) } else { p + 1 })
        }
        WM_KEYDOWN if app().signin.is_some() => match w as u16 {
            VK_ESCAPE => cancel_signin(h),
            VK_T => click(h, Hit::Theme),
            _ => {}
        },
        WM_KEYDOWN => match w as u16 {
            VK_T => click(h, Hit::Theme),
            VK_ESCAPE => hide(h),
            VK_F2 => start_rename(h),
            VK_DELETE => {
                let open = app().selected;
                remove_account(h, open)
            }
            VK_UP => turn_page(h, |p| p.saturating_sub(1)),
            VK_DOWN => turn_page(h, |p| p + 1),
            VK_LEFT | VK_RIGHT => {
                let (i, n) = {
                    let s = app();
                    (s.selected, s.rows.len())
                };
                if n > 0 {
                    let step = if w as u16 == VK_RIGHT { 1 } else { n - 1 };
                    select(h, (i + step) % n);
                }
            }
            VK_A => menu(h, below(h, Hit::More)),
            VK_R => refresh(h),
            _ => {}
        },
        WM_MOUSEMOVE => {
            let hit = target_at(h, l);
            SetCursor(LoadCursorW(
                null_mut(),
                if hit.is_some() { IDC_HAND } else { IDC_ARROW },
            ));
            set_hover(h, hit);
            TrackMouseEvent(&mut TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                dwHoverTime: 0,
            });
        }
        WM_MOUSELEAVE => set_hover(h, None),
        // The rename box asks here first, and keeps its own cursor.
        WM_SETCURSOR if w as HWND == h && (l & 0xffff) as u32 == HTCLIENT => return 1,
        WM_LBUTTONDOWN => finish_rename(h, true),
        WM_LBUTTONDBLCLK => {
            if let Some(Hit::Tab(_)) = target_at(h, l) {
                start_rename(h);
            }
        }
        WM_COMMAND if (w >> 16) as u32 == EN_KILLFOCUS => finish_rename(h, true),
        WM_CTLCOLOREDIT => {
            let dc = w as HDC;
            let (text, back) = {
                let s = app();
                // The rename box sits on the open tab, which is filled with ink.
                if l as usize == s.code_box {
                    (s.theme.ink, s.theme.bg)
                } else {
                    (s.theme.bg, s.theme.ink)
                }
            };
            SetTextColor(dc, text);
            SetBkColor(dc, back);
            SetDCBrushColor(dc, back);
            return GetStockObject(DC_BRUSH) as LRESULT;
        }
        WM_LBUTTONUP => {
            if let Some(hit) = target_at(h, l) {
                click(h, hit);
            }
        }
        WM_RBUTTONUP => {
            match target_at(h, l) {
                // The menu acts on the open tab, so open the one that was clicked.
                Some(Hit::Tab(i)) => {
                    select(h, i);
                    tab_menu(h, cursor())
                }
                Some(Hit::Rename) => tab_menu(h, cursor()),
                _ => menu(h, cursor()),
            }
        }
        WM_CLOSE => {
            DestroyWindow(h);
        }
        WM_DESTROY => {
            cancel_signin(h);
            KillTimer(h, REFRESH_TIMER);
            KillTimer(h, CLOCK_TIMER);
            WTSUnRegisterSessionNotification(h);
            tray(h, NIM_DELETE);
            PostQuitMessage(0);
        }
        _ if msg != 0 && msg == app().recreated => tray(h, NIM_ADD),
        _ => return DefWindowProcW(h, msg, w, l),
    }
    0
}

/// Paints a window whose content is `width` logical units wide.
unsafe fn paint_with(h: HWND, width: f32, draw: fn(&mut Canvas, &App)) {
    let mut ps: PAINTSTRUCT = zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mut r: RECT = zeroed();
    GetClientRect(h, &mut r);
    if r.right > 0 && r.bottom > 0 {
        let scale = r.right as f32 / width;
        let mut canvas = Canvas::new(r.right, r.bottom, scale, app().theme.bg);
        draw(&mut canvas, &app());
        canvas.present(dc);
    }
    EndPaint(h, &ps);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_accounts_are_numbered_without_repeats() {
        let mut list = providers::defaults();
        assert_eq!(new_label(Provider::Antigravity, &list), "Antigravity 2");
        for expected in ["Antigravity 2", "Antigravity 3"] {
            let mut a = list[1].clone();
            a.label = new_label(Provider::Antigravity, &list);
            assert_eq!(a.label, expected);
            list.push(a);
        }
        list.remove(3);
        assert_eq!(new_label(Provider::Antigravity, &list), "Antigravity 4");
        assert_eq!(new_label(Provider::Claude, &[]), "Claude 2");
    }
    #[test]
    fn only_folders_made_here_are_deleted() {
        assert!(is_ours(&profiles().join("codex-2")));
        for path in [
            profiles(),
            folder(),
            profiles().join("codex-2").join("sessions"),
            profiles().join(".."),
            PathBuf::from(r"C:\Users\someone\.codex"),
        ] {
            assert!(!is_ours(&path), "{}", path.display());
        }
    }
    #[test]
    fn the_summary_uses_the_tightest_limit_of_each_length() {
        let limit = |window: &str, remaining, reset| Limit {
            name: String::new(),
            window: window.into(),
            remaining,
            reset,
        };
        let mut r = row(providers::defaults().remove(1));
        assert!(r.windows().is_empty());
        r.reading = Some(Reading {
            at: 0,
            email: None,
            limits: vec![
                limit("Weekly", 47., Some(i64::MAX)),
                limit("5-hour", 82., None),
                limit("5-hour", 100., None),
                limit("Weekly", 71., None),
                // Already reset, so what was left then says nothing about now.
                limit("5-hour", 3., Some(1)),
            ],
        });
        assert_eq!(r.windows(), [("5-hour", Some(82)), ("Weekly", Some(47))]);
        assert_eq!(r.lowest(), Some(47));

        // Some plans have no 5-hour limit, which is not the same as one that has reset.
        let limits = &mut r.reading.as_mut().unwrap().limits;
        limits.retain(|l| l.window == "Weekly");
        assert_eq!(r.windows(), [("Weekly", Some(47))]);
        let limits = &mut r.reading.as_mut().unwrap().limits;
        limits.push(limit("5-hour", 3., Some(1)));
        assert_eq!(r.windows(), [("5-hour", None), ("Weekly", Some(47))]);
    }
}

//! Quiet Copy: a clipboard manager in one small native process.
//! `--data <folder>` uses another history, `--show` opens the window at once.
#![windows_subsystem = "windows"]
mod access;
mod gfx;
mod glass;
mod port;
mod store;
mod sys;
mod text;
mod ui;

use std::cell::RefCell;
use std::path::PathBuf;
use store::{e, Res, Store};
use ui::{App, Done, File, Fx};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_DONE: u32 = WM_APP + 2;
const WM_SHOW: u32 = WM_APP + 3;

/// Window facts that must stay readable while `APP` is borrowed.
#[derive(Default)]
struct Win { prev: HWND, modal: bool, taskbar: u32 }
thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static WIN: RefCell<Win> = RefCell::default();
}
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> { APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f)) }

pub fn post_done(hwnd: isize, d: Done) {
    let p = Box::into_raw(Box::new(d));
    unsafe { if PostMessageW(Some(HWND(hwnd as *mut _)), WM_DONE, WPARAM(0), LPARAM(p as isize)).is_err() { drop(Box::from_raw(p)); } }
}

fn main() {
    if let Err(x) = start() {
        let t = sys::wide(&x);
        unsafe { MessageBoxW(None, PCWSTR(t.as_ptr()), w!("Quiet Copy"), MB_OK | MB_ICONERROR); }
    }
}

fn start() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let custom = args.iter().position(|a| a == "--data").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let test = custom.is_some(); // a test window must not take the keyboard
    let show = args.iter().any(|a| a == "--show");
    // Each data folder may have one running copy.
    let name = custom.as_ref().map_or("QuietCopy".into(), |d| format!("QuietCopy-{:02x?}", &sys::sha256(&[d.to_string_lossy().to_lowercase().as_bytes()])[..6]).replace([' ', ',', '[', ']'], ""));
    let class = sys::wide(&name);
    let class = PCWSTR(class.as_ptr());
    unsafe {
        let _one = CreateMutexW(None, false, class).map_err(e)?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(class, None) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), WM_SHOW, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let home = match custom { Some(d) => d, None => PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("The LOCALAPPDATA folder is not set")?).join("Quiet Copy") };
        let store = loop {
            let dir = store::data_folder(&home);
            let Err(x) = (match if dir == home { Store::open(&dir) } else { Store::open_existing(&dir) } { Ok(s) => break s, x => x }) else { unreachable!() };
            let x = format!("The history in {} cannot be opened: {x}", dir.display());
            if dir == home { return Err(x); }
            // An unplugged drive must not look like an empty history.
            let t = sys::wide(&format!("{x}\n\nTry Again: connect the drive first.\nContinue: use the standard folder from now on. The other history stays where it is.\nCancel: close Quiet Copy."));
            match MessageBoxW(None, PCWSTR(t.as_ptr()), w!("Quiet Copy"), MB_CANCELTRYCONTINUE | MB_ICONWARNING) { IDTRYAGAIN => {} IDCONTINUE => store::set_data_folder(&home, &home)?, _ => return Ok(()) }
        };
        let _ = store.purge_deleted();

        let inst: HINSTANCE = GetModuleHandleW(None).map_err(e)?.into();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: class, hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, class, w!("Quiet Copy"), WS_POPUP | WS_THICKFRAME, 0, 0, 760, 600, None, None, Some(inst), None).map_err(e)?;
        let mut app = App::new(hwnd, store)?;
        app.home = home;
        let quiet = test && show; // a test window also leaves the shortcut, the clipboard and the tray alone
        let bound = quiet || app.bind();
        app.upkeep();
        let (key, backup) = (app.hotkey.clone(), app.set.auto_backup);
        APP.with(|a| *a.borrow_mut() = Some(app));
        WIN.with(|x| x.borrow_mut().taskbar = RegisterWindowMessageW(w!("TaskbarCreated")));
        if !quiet { AddClipboardFormatListener(hwnd).map_err(e)?; }
        if !quiet { tray(hwnd, NIM_ADD, Some(&if bound { format!("Press {key} to open the clipboard history") } else { "Another program uses the shortcut. Choose one in Settings".into() })); }
        if backup { with(|a| a.job(|s| { s.daily_backup()?; Ok(Done::default()) })); }
        if show { open(hwnd, false, !test); } else { trim(); }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        let _ = tray(hwnd, NIM_DELETE, None).recv_timeout(std::time::Duration::from_secs(1));
    }
    Ok(())
}
/// Hands unused memory back to Windows.
fn trim() { unsafe { let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX); } }

/// Windows waits for the taskbar in this call, so it runs on its own thread: a busy Explorer must not stop the clipboard.
fn tray(hwnd: HWND, what: NOTIFY_ICON_MESSAGE, tell: Option<&str>) -> std::sync::mpsc::Receiver<()> {
    static ORDER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let tip = with(|a| format!("Quiet Copy ({}){}", a.hotkey, if a.paused { ", paused" } else { "" })).unwrap_or("Quiet Copy".into());
    let (hwnd, tell, (tx, rx)) = (hwnd.0 as isize, tell.map(str::to_owned), std::sync::mpsc::channel());
    std::thread::spawn(move || unsafe {
        let _turn = ORDER.lock();
        let hwnd = HWND(hwnd as *mut _);
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let mut n = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: WM_TRAY, ..Default::default() };
        let s = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(hwnd).max(96));
        n.hIcon = LoadImageW(Some(inst.into()), PCWSTR(1 as _), IMAGE_ICON, s, s, LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default();
        let put = |to: &mut [u16], s: &str| for (a, b) in to.iter_mut().zip(s.encode_utf16().take(120).chain([0])) { *a = b; };
        put(&mut n.szTip, &tip);
        if let Some(t) = &tell { n.uFlags |= NIF_INFO; put(&mut n.szInfoTitle[..63], "Quiet Copy"); put(&mut n.szInfo, t); n.dwInfoFlags = NIIF_NONE | NIIF_RESPECT_QUIET_TIME; }
        // At sign-in the taskbar may start later than this program, so adding is tried for a while.
        for _ in 0..if what == NIM_ADD { 30 } else { 1 } { if Shell_NotifyIconW(what, &n).as_bool() { break; } std::thread::sleep(std::time::Duration::from_secs(2)); }
        let _ = tx.send(());
    });
    rx
}

// ---------------------------------------------------------------- showing and placing

fn work_area(m: HMONITOR) -> RECT { let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() }; unsafe { let _ = GetMonitorInfoW(m, &mut i); } i.rcWork }

/// Where to open: near the pointer, or where it was, always fully on a screen that still exists.
fn place(saved: Option<(i32, i32, i32, i32)>, follow: bool) -> RECT {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let mon = match saved { Some(r) if !follow => MonitorFromRect(&RECT { left: r.0, top: r.1, right: r.0 + r.2, bottom: r.1 + r.3 }, MONITOR_DEFAULTTONEAREST), _ => MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let k = dx as f32 / 96.0;
        let a = work_area(mon);
        let min = ((ui::MIN.0 * k) as i32, (ui::MIN.1 * k) as i32);
        let (w, h) = saved.map_or(((ui::START.0 * k) as i32, (ui::START.1 * k) as i32), |r| (r.2.max(min.0), r.3.max(min.1)));
        let (w, h) = (w.min(a.right - a.left), h.min(a.bottom - a.top));
        let (x, y) = if follow { (p.x - (40.0 * k) as i32, p.y + (12.0 * k) as i32) } else { saved.map_or((a.left + (a.right - a.left - w) / 2, a.top + (a.bottom - a.top - h) / 3), |r| (r.0, r.1)) };
        let (x, y) = (x.clamp(a.left, a.right - w), y.clamp(a.top, a.bottom - h));
        RECT { left: x, top: y, right: x + w, bottom: y + h }
    }
}
fn open(hwnd: HWND, settings: bool, focus: bool) {
    unsafe {
        let Some((saved, follow, visible)) = with(|a| (a.set.rect, a.set.follow, a.visible)) else { return };
        let fg = GetForegroundWindow();
        if fg != hwnd && !is_shell(fg) { WIN.with(|x| x.borrow_mut().prev = fg); }
        if !visible {
            let r = place(saved, follow);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_FRAMECHANGED);
            sized(hwnd);
            with(|a| a.opened(settings));
        } else if settings { with(|a| a.run(ui::Act::Settings)); }
        let _ = ShowWindow(hwnd, if focus { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if !focus { return; }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}
/// The taskbar and tray never want a paste.
fn is_shell(h: HWND) -> bool { let mut b = [0u16; 64]; unsafe { GetClassNameW(h, &mut b) }; ["Shell_TrayWnd", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland"].contains(&sys::from_wide(&b).as_str()) }
fn hide(hwnd: HWND) {
    if with(|a| a.visible) != Some(true) { return; }
    unsafe { let _ = ShowWindow(hwnd, SW_HIDE); }
    with(|a| a.closed());
    trim();
}
fn sized(hwnd: HWND) {
    let mut r = RECT::default();
    unsafe { let _ = GetClientRect(hwnd, &mut r); }
    let s = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    with(|a| {
        if a.gfx.s != s { a.gfx.release(); a.gfx.s = s; }
        a.size = (r.right as f32 / s, r.bottom as f32 / s);
        if a.visible { a.refresh(); a.keep_seen(); }
    });
}

fn effect(hwnd: HWND, f: Fx) {
    match f {
        Fx::Hide => hide(hwnd),
        Fx::Resize => { if let Some((r, f)) = with(|a| (a.set.rect, a.set.follow)) { let r = place(r, f); unsafe { let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOZORDER); } } }
        Fx::Paste { hide: h } => {
            if h { hide(hwnd); }
            let to = WIN.with(|x| x.borrow().prev);
            if !sys::paste_into(to) {
                let t = "Copied. Click where you want it, then press Ctrl+V";
                if h { tray(hwnd, NIM_MODIFY, Some(t)); } else { with(|a| a.say(t)); }
            }
        }
        Fx::Open(t) => { hide(hwnd); if !sys::open(&t) { tray(hwnd, NIM_MODIFY, Some("Windows could not open this")); } }
        Fx::Reveal(p) => {
            hide(hwnd);
            let a = sys::wide(&format!("/select,\"{p}\""));
            unsafe { ShellExecuteW(None, None, w!("explorer.exe"), PCWSTR(a.as_ptr()), None, SW_SHOWNORMAL); }
        }
        Fx::Dialog(k) => {
            const JSON: (&str, &str) = ("JSON", "*.json");
            const CSV: (&str, &str) = ("CSV", "*.csv");
            const BACKUP: (&str, &str) = ("Quiet Copy backup", "*.bgbackup");
            let day = text::iso(store::now())[..10].to_string();
            WIN.with(|x| x.borrow_mut().modal = true);
            let p = match k {
                File::Json => sys::pick_file(hwnd, Some(&format!("clipboard-{day}")), &[JSON]),
                File::Csv => sys::pick_file(hwnd, Some(&format!("clipboard-{day}")), &[CSV]),
                File::Backup => sys::pick_file(hwnd, Some(&format!("quiet-copy-{day}")), &[BACKUP]),
                File::Restore => sys::pick_file(hwnd, None, &[BACKUP]),
                File::Folder | File::Data => sys::pick_file(hwnd, None, &[]),
                File::Import => sys::pick_file(hwnd, None, &[("Clipboard histories", "*.json;*.csv;*.txt;*.bgbackup;*.db;*.data"), ("All files", "*.*")]),
            };
            WIN.with(|x| x.borrow_mut().modal = false);
            let Some(p) = p else { return };
            with(|a| {
                if matches!(k, File::Data) { return a.change_folder(p); }
                a.say("Working…");
                a.job(move |s| {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let toast = match k {
                        File::Json => format!("Exported {} clips to {name}", port::export_json(s, &p)?),
                        File::Csv => { let (n, left) = port::export_csv(s, &p)?; if left > 0 { format!("Exported {n} clips. {left} images are left out of CSV") } else { format!("Exported {n} clips to {name}") } }
                        File::Backup => { s.backup(&p)?; format!("Saved {name}") }
                        File::Restore => format!("Restored {} clips. The previous history is in the backups folder", s.restore(&p)?),
                        File::Folder => port::folder(s, &p)?.text(),
                        File::Import => port::import(s, &p)?.text(),
                        File::Data => return Ok(Done::default()), // handled above
                    };
                    Ok(Done { toast, settings: matches!(k, File::Restore | File::Import | File::Folder), text: None })
                });
            });
        }
    }
}

fn tray_menu(hwnd: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let paused = with(|a| a.paused).unwrap_or(false);
        let _ = AppendMenuW(m, MF_STRING, 1, w!("Open"));
        let _ = AppendMenuW(m, MF_STRING, 2, if paused { w!("Resume saving copies") } else { w!("Pause saving copies") });
        let _ = AppendMenuW(m, MF_STRING, 3, w!("Settings"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, 4, w!("Quit"));
        let _ = SetMenuDefaultItem(m, 1, 0);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd); // so a click elsewhere closes the menu
        let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0;
        let _ = DestroyMenu(m);
        match c { 1 => open(hwnd, false, true), 2 => { with(|a| a.run(ui::Act::Pause)); tray(hwnd, NIM_MODIFY, None); } 3 => open(hwnd, true, true), 4 => { hide(hwnd); PostQuitMessage(0); } _ => {} }
    }
}

// ---------------------------------------------------------------- messages

extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = handle(hwnd, msg, wp, lp);
    // Effects may pump messages or call back into this procedure, so they run with nothing borrowed.
    while let Some(f) = with(|a| if a.fx.is_empty() { None } else { Some(a.fx.remove(0)) }).flatten() { effect(hwnd, f); }
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    const DONE: Option<LRESULT> = Some(LRESULT(0));
    let xy = || ((lp.0 & 0xffff) as i16 as i32, (lp.0 >> 16 & 0xffff) as i16 as i32);
    let at = || { let (x, y) = xy(); let s = with(|a| a.gfx.s).unwrap_or(1.0); (x as f32 / s, y as f32 / s) };
    unsafe {
        match msg {
            WM_CLIPBOARDUPDATE => { with(|a| a.capture()); DONE }
            WM_HOTKEY => { if with(|a| a.visible) == Some(true) && GetForegroundWindow() == hwnd { hide(hwnd); } else { open(hwnd, false, true); } DONE }
            WM_SHOW => { open(hwnd, false, true); DONE }
            WM_DONE => { let d = *Box::from_raw(lp.0 as *mut Done); with(|a| a.done(d)); DONE }
            WM_TRAY => { match lp.0 as u32 { WM_LBUTTONUP => open(hwnd, false, true), WM_RBUTTONUP => tray_menu(hwnd), _ => {} } DONE }
            WM_TIMER => {
                match wp.0 {
                    ui::T_ANIM => { let _ = InvalidateRect(Some(hwnd), None, false); }
                    ui::T_TOAST => { let _ = KillTimer(Some(hwnd), wp.0); with(|a| a.toast_over()); }
                    ui::T_SECRET => { let _ = KillTimer(Some(hwnd), wp.0); with(|a| { a.upkeep(); if a.visible { a.refresh(); } }); }
                    _ => {}
                }
                DONE
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|a| if a.visible { a.paint(dc) });
                let _ = EndPaint(hwnd, &ps);
                DONE
            }
            WM_ERASEBKGND => Some(LRESULT(1)),
            // The whole window is client area. Windows still resizes, snaps, shadows and rounds it.
            WM_NCCALCSIZE if wp.0 != 0 => DONE,
            // Keeps the acrylic alive while the window is pinned and another one is active.
            WM_NCACTIVATE => Some(DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1))),
            WM_NCHITTEST => {
                let (x, y) = xy();
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let s = with(|a| a.gfx.s).unwrap_or(1.0);
                let b = (7.0 * s) as i32;
                let (l, t, rr, bb) = (x < r.left + b, y < r.top + b, x >= r.right - b, y >= r.bottom - b);
                Some(LRESULT(match (l, t, rr, bb) {
                    (true, true, ..) => HTTOPLEFT, (_, true, true, _) => HTTOPRIGHT, (true, _, _, true) => HTBOTTOMLEFT, (_, _, true, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT, (_, true, ..) => HTTOP, (_, _, true, _) => HTRIGHT, (.., true) => HTBOTTOM,
                    _ => if with(|a| a.is_handle((x - r.left) as f32 / s, (y - r.top) as f32 / s)) == Some(true) { HTCAPTION } else { HTCLIENT },
                } as isize))
            }
            WM_GETMINMAXINFO => {
                let i = &mut *(lp.0 as *mut MINMAXINFO);
                let k = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                i.ptMinTrackSize = POINT { x: (ui::MIN.0 * k) as i32, y: (ui::MIN.1 * k) as i32 };
                DONE
            }
            WM_SIZE => { sized(hwnd); let _ = InvalidateRect(Some(hwnd), None, false); let _ = UpdateWindow(hwnd); DONE }
            WM_EXITSIZEMOVE => {
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                with(|a| { a.set.rect = Some((r.left, r.top, r.right - r.left, r.bottom - r.top)); a.save(); });
                DONE
            }
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                sized(hwnd);
                DONE
            }
            WM_ACTIVATE => {
                let modal = WIN.with(|x| x.borrow().modal);
                if wp.0 & 0xffff == WA_INACTIVE as usize && !modal && with(|a| a.visible && !a.pinned) == Some(true) { hide(hwnd); }
                DONE
            }
            // A pinned window pastes into whichever window was used last.
            WM_MOUSEACTIVATE => { let f = GetForegroundWindow(); if f != hwnd && !f.is_invalid() && !is_shell(f) { WIN.with(|x| x.borrow_mut().prev = f); } Some(LRESULT(MA_ACTIVATE as isize)) }
            WM_SETTINGCHANGE | WM_THEMECHANGED => { with(|a| if a.visible { a.retheme() }); None }
            WM_MOUSEMOVE => {
                let (x, y) = at();
                with(|a| a.moved(x, y));
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 });
                DONE
            }
            WM_MOUSELEAVE => { with(|a| a.left()); DONE }
            WM_LBUTTONDOWN => { let (x, y) = at(); if with(|a| a.click(x, y, false)) == Some(true) { SetCapture(hwnd); } DONE }
            WM_LBUTTONUP => { with(|a| a.release_drag()); let _ = ReleaseCapture(); DONE }
            WM_RBUTTONDOWN => { let (x, y) = at(); with(|a| a.click(x, y, true)); DONE }
            WM_MOUSEWHEEL => { let d = (wp.0 >> 16) as u16 as i16 as f32 / 120.0; with(|a| a.wheel(d, wp.0 & 8 != 0)); DONE }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if with(|a| a.key(wp.0 as u16)) == Some(true) { return DONE; }
                None
            }
            WM_CHAR => { with(|a| a.typed(wp.0 as u16)); DONE }
            WM_SYSCHAR if wp.0 != 32 => DONE, // no beep for Alt shortcuts
            WM_IME_STARTCOMPOSITION => {
                if let Some(((x, y), s)) = with(|a| (a.caret(), a.gfx.s)) {
                    let c = ImmGetContext(hwnd);
                    let _ = ImmSetCompositionWindow(c, &COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x: (x * s) as i32, y: (y * s) as i32 }, ..Default::default() });
                    let _ = ImmReleaseContext(hwnd, c);
                }
                None
            }
            WM_GETOBJECT if lp.0 as i32 == windows::Win32::UI::Accessibility::UiaRootObjectId => Some(access::provider(hwnd, wp, lp)),
            WM_CLOSE => { hide(hwnd); DONE }
            WM_ENDSESSION if wp.0 != 0 => { with(|a| a.closed()); DONE }
            m if m != 0 && m == WIN.with(|x| x.borrow().taskbar) => { tray(hwnd, NIM_ADD, None); DONE }
            _ => None,
        }
    }
}

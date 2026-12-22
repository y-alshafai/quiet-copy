//! Windows services behind plain functions: clipboard, images, OCR, paste, autostart.
use crate::store::{e, now, Clip, Kind, Res};
use std::ffi::c_void;
use std::time::Duration;
use windows::core::{w, Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_BITFIELDS};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
pub fn from_wide(b: &[u16]) -> String { String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]) }
pub fn ticks() -> u64 { unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } }

pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    // Each part is hashed first, so ("ab","c") and ("a","bc") differ.
    let one = |d: &[u8]| { let mut o = [0u8; 32]; let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, d, &mut o) }; assert!(st.is_ok(), "SHA-256 unavailable"); o };
    one(&parts.iter().flat_map(|p| one(p)).collect::<Vec<u8>>())
}

// ---------------------------------------------------------------- images

pub fn wic() -> windows::core::Result<IWICImagingFactory> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
    }
}
/// Width and height from the PNG header, only for a real PNG of a sane size.
pub fn png_size(b: &[u8]) -> Option<(i32, i32)> {
    if b.len() < 33 || !b.starts_with(b"\x89PNG\r\n\x1a\n") { return None; }
    let n = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let (w, h) = (n(16), n(20));
    (w > 0 && h > 0 && w as u64 * h as u64 <= 100_000_000).then_some((w as i32, h as i32))
}
fn frame(f: &IWICImagingFactory, bytes: &[u8]) -> windows::core::Result<IWICBitmapFrameDecode> {
    unsafe {
        let s = SHCreateMemStream(Some(bytes)).ok_or(windows::core::Error::from(E_OUTOFMEMORY))?;
        f.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)
    }
}
/// Decodes to `format`, scaled down (never up) to fit the box.
pub fn decode(bytes: &[u8], format: &GUID, max_w: u32, max_h: u32) -> windows::core::Result<(IWICFormatConverter, u32, u32)> {
    unsafe {
        let f = wic()?;
        let fr = frame(&f, bytes)?;
        let (mut w, mut h) = (0, 0);
        fr.GetSize(&mut w, &mut h)?;
        let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
        let (tw, th) = (((w as f64 * k) as u32).max(1), ((h as f64 * k) as u32).max(1));
        let s = f.CreateBitmapScaler()?;
        s.Initialize(&fr, tw, th, WICBitmapInterpolationModeFant)?;
        let c = f.CreateFormatConverter()?;
        c.Initialize(&s, format, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        Ok((c, tw, th))
    }
}
fn save_png(f: &IWICImagingFactory, src: &IWICBitmapSource) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let out = SHCreateMemStream(None).ok_or(windows::core::Error::from(E_OUTOFMEMORY))?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&out, WICBitmapEncoderNoCache)?;
        let mut fr = None;
        enc.CreateNewFrame(&mut fr, std::ptr::null_mut())?;
        let fr = fr.ok_or(windows::core::Error::from(E_FAIL))?;
        fr.Initialize(None)?;
        fr.WriteSource(src, std::ptr::null())?;
        fr.Commit()?;
        enc.Commit()?;
        let mut st = STATSTG::default();
        out.Stat(&mut st, STATFLAG_NONAME)?;
        out.Seek(0, STREAM_SEEK_SET, None)?;
        let mut v = vec![0u8; st.cbSize as usize];
        let mut n = 0;
        out.Read(v.as_mut_ptr() as *mut c_void, v.len() as u32, Some(&mut n)).ok()?;
        v.truncate(n as usize);
        Ok(v)
    }
}
/// A small PNG for the list, so opening the window never decodes full screenshots.
pub fn thumb(png: &[u8]) -> Option<Vec<u8>> {
    let (c, ..) = decode(png, &GUID_WICPixelFormat32bppBGRA, 176, 112).ok()?;
    save_png(&wic().ok()?, &c.cast().ok()?).ok()
}
#[cfg(test)]
pub fn encode_png(bgra: &[u8], w: u32, h: u32) -> windows::core::Result<Vec<u8>> {
    let f = wic()?;
    let b = unsafe { f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, bgra)? };
    save_png(&f, &b.cast()?)
}
/// A clipboard bitmap (header, colour table, pixels) as PNG with its size.
pub fn dib_to_png(d: &[u8]) -> Option<(Vec<u8>, i32, i32)> {
    if d.len() < 40 { return None; }
    let at = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap());
    let (size, w, h, bits, comp, used) = (at(0), at(4) as i32, (at(8) as i32).unsigned_abs(), at(12) >> 16, at(16), at(32));
    if size < 40 || w <= 0 || w as u64 * h as u64 > 100_000_000 { return None; }
    let table = if bits <= 8 { 4 * if used == 0 { 1u32 << bits } else { used.min(256) } } else if comp == BI_BITFIELDS.0 && size == 40 { 12 } else { 0 };
    let mut bmp = Vec::with_capacity(d.len() + 14);
    bmp.extend(b"BM");
    bmp.extend((d.len() as u32 + 14).to_le_bytes());
    bmp.extend([0; 4]);
    bmp.extend((14 + size + table).to_le_bytes());
    bmp.extend(d);
    let f = wic().ok()?;
    let png = save_png(&f, &frame(&f, &bmp).ok()?.cast().ok()?).ok()?;
    let (w, h) = png_size(&png)?;
    Some((png, w, h))
}
fn png_to_dib(png: &[u8]) -> windows::core::Result<Vec<u8>> {
    let (c, w, h) = decode(png, &GUID_WICPixelFormat32bppBGRA, u32::MAX, u32::MAX)?;
    let row = w as usize * 4;
    let mut px = vec![0u8; row * h as usize];
    unsafe { c.CopyPixels(std::ptr::null(), row as u32, &mut px)?; }
    let head = BITMAPINFOHEADER { biSize: 40, biWidth: w as i32, biHeight: h as i32, biPlanes: 1, biBitCount: 32, biSizeImage: px.len() as u32, ..Default::default() };
    let mut out = Vec::with_capacity(40 + px.len());
    out.extend(unsafe { std::slice::from_raw_parts(&head as *const _ as *const u8, 40) });
    for r in px.chunks_exact(row).rev() { out.extend(r); } // bitmaps on the clipboard are stored bottom row first
    Ok(out)
}

// ---------------------------------------------------------------- clipboard

struct Open;
impl Open {
    fn new(hwnd: HWND) -> Option<Open> {
        // Another program may hold the clipboard for a moment.
        for i in 0..12 {
            if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() { return Some(Open); }
            std::thread::sleep(Duration::from_millis(4 + i * 3));
        }
        None
    }
}
impl Drop for Open { fn drop(&mut self) { let _ = unsafe { CloseClipboard() }; } }

fn format(n: PCWSTR) -> u32 { unsafe { RegisterClipboardFormatW(n) } }
fn has(f: u32) -> bool { unsafe { IsClipboardFormatAvailable(f).is_ok() } }
fn get(f: u32, max: usize) -> Option<Vec<u8>> {
    unsafe {
        let h = HGLOBAL(GetClipboardData(f).ok()?.0);
        let n = GlobalSize(h);
        if n == 0 || n > max { return None; }
        let p = GlobalLock(h) as *const u8;
        if p.is_null() { return None; }
        let v = std::slice::from_raw_parts(p, n).to_vec();
        let _ = GlobalUnlock(h);
        Some(v)
    }
}
fn put(f: u32, data: &[u8]) -> windows::core::Result<()> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() { let _ = GlobalFree(Some(h)); return Err(E_OUTOFMEMORY.into()); }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        let _ = GlobalUnlock(h);
        if let Err(x) = SetClipboardData(f, Some(HANDLE(h.0))) { let _ = GlobalFree(Some(h)); return Err(x); }
        Ok(())
    }
}

/// The program behind a window: short name and full path.
fn program(hwnd: HWND) -> Option<(String, String)> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 { return None; }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        let path = String::from_utf16_lossy(&b[..n as usize]);
        let name = std::path::Path::new(&path).file_stem()?.to_string_lossy().into_owned();
        Some((name, path))
    }
}

/// The new clipboard content, with the exe path of its source. None when there is nothing to keep.
pub fn read_clipboard(hwnd: HWND, excluded: &[String]) -> Option<(Clip, String)> {
    unsafe {
        let owner = GetClipboardOwner().ok();
        if owner == Some(hwnd) { return None; }
        // Password managers and Windows itself mark content that must not be recorded.
        if has(format(w!("ExcludeClipboardContentFromMonitorProcessing"))) || has(format(w!("Clipboard Viewer Ignore"))) { return None; }
        let fg = GetForegroundWindow();
        let (app, exe) = owner.and_then(program).or_else(|| program(fg)).unwrap_or_default();
        if excluded.iter().any(|x| x.eq_ignore_ascii_case(&app)) { return None; }
        let mut title = [0u16; 200];
        let n = GetWindowTextW(fg, &mut title);
        let t = now();
        let mut c = Clip { app, title: from_wide(&title[..n as usize]), created: t, used: t, ..Default::default() };
        let mut dib = None;
        {
            let _open = Open::new(hwnd)?;
            let allowed = format(w!("CanIncludeInClipboardHistory"));
            if has(allowed) && get(allowed, 64).is_some_and(|v| v.iter().take(4).all(|b| *b == 0)) { return None; }
            if has(CF_HDROP) {
                let h = HDROP(GetClipboardData(CF_HDROP).ok()?.0);
                let mut files = Vec::new();
                for i in 0..DragQueryFileW(h, u32::MAX, None) {
                    let mut b = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
                    DragQueryFileW(h, i, Some(&mut b));
                    files.push(from_wide(&b));
                }
                c.kind = Kind::Files;
                c.text = files.join("\n");
            } else if has(CF_UNICODETEXT) {
                let b = get(CF_UNICODETEXT, 20_000_000)?;
                c.text = from_wide(&b.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect::<Vec<_>>());
                c.html = get(format(w!("HTML Format")), 4_000_000);
            } else {
                let png = format(w!("PNG"));
                c.kind = Kind::Image;
                if has(png) { c.image = get(png, 100_000_000); }
                if c.image.as_deref().and_then(png_size).is_none() { c.image = None; dib = get(CF_DIB, 450_000_000); }
            }
        } // closed before the slow PNG encoding, so other programs are not kept waiting
        if c.kind == Kind::Image {
            if let Some(d) = dib { c.image = Some(dib_to_png(&d)?.0); }
            (c.w, c.h) = png_size(c.image.as_deref()?)?;
        } else if c.text.trim().is_empty() { return None; }
        Some((c, exe))
    }
}

pub fn write_clipboard(hwnd: HWND, c: &Clip, plain: bool) -> Res<()> {
    let dib = if c.kind == Kind::Image { Some(png_to_dib(c.image.as_deref().unwrap_or(&[])).map_err(e)?) } else { None };
    let _open = Open::new(hwnd).ok_or("Another program is using the clipboard")?;
    unsafe { EmptyClipboard().map_err(e)?; }
    let utf16 = |s: &str| wide(s).iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>();
    match c.kind {
        Kind::Image => {
            put(CF_DIB, &dib.unwrap()).map_err(e)?;
            put(format(w!("PNG")), c.image.as_deref().unwrap()).map_err(e)
        }
        Kind::Files if !plain => {
            // DROPFILES: 20-byte header (offset, point, client flag, wide flag), then the paths and a final zero.
            let mut d: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
            for p in c.text.lines() { d.extend(utf16(p)); }
            d.extend([0, 0]);
            put(CF_HDROP, &d).map_err(e)
        }
        _ => {
            put(CF_UNICODETEXT, &utf16(&c.text)).map_err(e)?;
            match &c.html { Some(h) if !plain => put(format(w!("HTML Format")), h).map_err(e), _ => Ok(()) }
        }
    }
}

/// Wraps an HTML fragment in the clipboard's "HTML Format", with its byte offsets.
pub fn cf_html(fragment: &str) -> Vec<u8> {
    let head = |a: usize, b: usize, c: usize, d: usize| format!("Version:0.9\r\nStartHTML:{a:010}\r\nEndHTML:{b:010}\r\nStartFragment:{c:010}\r\nEndFragment:{d:010}\r\n");
    let n = head(0, 0, 0, 0).len();
    let (pre, post) = ("<html><body><!--StartFragment-->", "<!--EndFragment--></body></html>");
    let s = n + pre.len();
    let f = s + fragment.len();
    format!("{}{pre}{fragment}{post}", head(n, f + post.len(), s, f)).into_bytes()
}

/// Gives the focus back to `to` and presses Ctrl+V there. False when Windows refused the focus.
pub fn paste_into(to: HWND) -> bool {
    unsafe {
        if !IsWindow(Some(to)).as_bool() { return false; }
        let _ = SetForegroundWindow(to);
        let t = ticks();
        while GetForegroundWindow() != to {
            if ticks() - t > 400 { return false; }
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(25)); // the target restores its own caret first
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } } };
        let mut k: Vec<INPUT> = [VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN, VK_LCONTROL, VK_RCONTROL].into_iter().filter(|v| GetAsyncKeyState(v.0 as i32) < 0).map(|v| key(v, true)).collect();
        k.extend([key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)]);
        SendInput(&k, size_of::<INPUT>() as i32) == k.len() as u32
    }
}

// ---------------------------------------------------------------- OCR (offline, built into Windows)

pub fn ocr(png: &[u8]) -> Res<String> {
    use windows::{Graphics::Imaging::BitmapDecoder, Media::Ocr::OcrEngine, Storage::Streams::*};
    let run = || -> windows::core::Result<String> {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let s = InMemoryRandomAccessStream::new()?;
        let w = DataWriter::CreateDataWriter(&s)?;
        w.WriteBytes(png)?;
        w.StoreAsync()?.join()?;
        w.DetachStream()?;
        s.Seek(0)?;
        let bmp = BitmapDecoder::CreateAsync(&s)?.join()?.GetSoftwareBitmapAsync()?.join()?;
        let r = OcrEngine::TryCreateFromUserProfileLanguages()?.RecognizeAsync(&bmp)?.join()?;
        Ok(r.Lines()?.into_iter().filter_map(|l| l.Text().ok()).map(|t| t.to_string_lossy()).collect::<Vec<_>>().join("\r\n"))
    };
    let t = run().map_err(|x| format!("Text recognition is not available: {}", x.message()))?;
    if t.trim().is_empty() { Err("No text found in this image".into()) } else { Ok(t) }
}

// ---------------------------------------------------------------- system settings

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Quiet Copy");
pub fn autostart() -> bool { unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() } }
pub fn set_autostart(on: bool) -> Res<()> {
    unsafe {
        if !on { return RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME).ok().map_err(e); }
        let v = wide(&format!("\"{}\"", std::env::current_exe().map_err(e)?.display()));
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(v.as_ptr() as *const c_void), v.len() as u32 * 2).ok().map_err(e)
    }
}
fn theme_flag(name: PCWSTR) -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    unsafe { let _ = RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut c_void), Some(&mut n)); }
    v != 0
}
pub fn system_light() -> bool { theme_flag(w!("AppsUseLightTheme")) }
pub fn transparency() -> bool { theme_flag(w!("EnableTransparency")) }
pub fn motion() -> bool {
    let mut on = windows::core::BOOL(1);
    unsafe { let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut c_void), Default::default()); }
    on.as_bool()
}
pub fn high_contrast() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    let mut h = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, h.cbSize, Some(&mut h as *mut _ as *mut c_void), Default::default()).is_ok() && h.dwFlags.contains(HCF_HIGHCONTRASTON) }
}

/// Local calendar day number, hour and minute.
pub fn local(t: i64) -> (i64, i64, i64) {
    use windows::Win32::System::Time::*;
    let ft = ((t + 11_644_473_600) * 10_000_000) as u64;
    let (mut u, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 }, &mut u);
        if SystemTimeToTzSpecificLocalTime(None, &u, &mut l).is_err() { l = u; }
    }
    (crate::text::days(l.wYear as i64, l.wMonth as i64, l.wDay as i64), l.wHour as i64, l.wMinute as i64)
}

pub fn open(target: &str) -> bool {
    let t = wide(target);
    unsafe { ShellExecuteW(None, w!("open"), PCWSTR(t.as_ptr()), None, None, SW_SHOWNORMAL).0 as isize > 32 }
}

/// A Windows file dialog. `types` pairs a label with a pattern.
pub fn pick_file(hwnd: HWND, save: Option<&str>, types: &[(&str, &str)]) -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    unsafe {
        let d: IFileDialog = if save.is_some() { CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()? }
            else { CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()? };
        let w: Vec<(Vec<u16>, Vec<u16>)> = types.iter().map(|t| (wide(t.0), wide(t.1))).collect();
        let f: Vec<COMDLG_FILTERSPEC> = w.iter().map(|t| COMDLG_FILTERSPEC { pszName: PCWSTR(t.0.as_ptr()), pszSpec: PCWSTR(t.1.as_ptr()) }).collect();
        // No file types: a folder is wanted.
        if types.is_empty() { d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS).ok()?; } else { d.SetFileTypes(&f).ok()?; }
        if let Some(n) = save {
            let n = wide(n);
            d.SetFileName(PCWSTR(n.as_ptr())).ok()?;
            let ext = wide(types[0].1.trim_start_matches("*."));
            d.SetDefaultExtension(PCWSTR(ext.as_ptr())).ok()?;
        }
        d.Show(Some(hwnd)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s.map(Into::into)
    }
}

pub fn is_network(p: &std::path::Path) -> bool {
    let p = p.to_string_lossy();
    if p.starts_with("\\\\") { return true; }
    let root = wide(&p.chars().take(3).collect::<String>());
    unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(root.as_ptr())) == 4 } // DRIVE_REMOTE
}

/// Any picture Windows can read, as PNG.
pub fn to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let (c, ..) = decode(bytes, &GUID_WICPixelFormat32bppBGRA, 16_000, 16_000).ok()?;
    save_png(&wic().ok()?, &c.cast().ok()?).ok()
}
/// What Windows itself keeps (Win+V). Windows allows this only while our window is in front.
pub fn windows_history() -> Res<Vec<Option<Clip>>> {
    use windows::{ApplicationModel::DataTransfer::*, Storage::Streams::DataReader};
    let one = |i: &ClipboardHistoryItem| -> windows::core::Result<Option<Clip>> {
        let v = i.Content()?;
        let t = i.Timestamp()?.universal_time / 10_000_000 - 11_644_473_600; // 100 ns steps since 1601
        let c = Clip { created: t, used: t, ..Default::default() };
        if v.Contains(&StandardDataFormats::Text()?)? {
            let html = if v.Contains(&StandardDataFormats::Html()?)? { v.GetHtmlFormatAsync()?.join().ok().map(|h| h.to_string_lossy().into_bytes()) } else { None };
            return Ok(Some(Clip { text: v.GetTextAsync()?.join()?.to_string_lossy(), html, ..c }));
        }
        if !v.Contains(&StandardDataFormats::Bitmap()?)? { return Ok(None); }
        let s = v.GetBitmapAsync()?.join()?.OpenReadAsync()?.join()?;
        let r = DataReader::CreateDataReader(&s)?;
        let mut b = vec![0; r.LoadAsync(s.Size()? as u32)?.join()? as usize];
        r.ReadBytes(&mut b)?;
        Ok(to_png(&b).map(|p| Clip { kind: crate::store::Kind::Image, image: Some(p), ..c }))
    };
    let run = || -> windows::core::Result<Res<Vec<Option<Clip>>>> {
        unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); } // the clipboard class accepts no other kind
        let r = Clipboard::GetHistoryItemsAsync()?.join()?;
        Ok(match r.Status()? {
            ClipboardHistoryItemsResultStatus::Success => Ok(r.Items()?.into_iter().map(|i| one(&i).ok().flatten()).collect()),
            ClipboardHistoryItemsResultStatus::ClipboardHistoryDisabled => Err("Windows clipboard history is off. Press Win+V to turn it on".into()),
            _ => Err("Windows did not allow this. Keep the window in front and try again".into()),
        })
    };
    run().map_err(|x| format!("Windows clipboard history cannot be read: {}", x.message()))?
}
/// Where Ditto keeps its clips, when the user moved them.
pub fn ditto_path() -> Option<std::path::PathBuf> {
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Ditto"), w!("DBPath3"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as *mut c_void), Some(&mut n)) }.ok().ok()?;
    Some(from_wide(&b).into())
}

/// CopyQ's program file: the running one, or its usual folder.
pub fn find_copyq() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut p).is_ok();
        while more && found.is_none() {
            if from_wide(&p.szExeFile).eq_ignore_ascii_case("copyq.exe") {
                if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, p.th32ProcessID) {
                    let mut b = [0u16; 1024];
                    let mut n = b.len() as u32;
                    if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok() { found = Some(String::from_utf16_lossy(&b[..n as usize]).into()); }
                    let _ = CloseHandle(h);
                }
            }
            more = Process32NextW(snap, &mut p).is_ok();
        }
        let _ = CloseHandle(snap);
        found.or_else(|| Some(std::path::PathBuf::from(std::env::var_os("ProgramFiles")?).join("CopyQ/copyq.exe")).filter(|p| p.exists()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitmaps_survive_the_clipboard_format() {
        let px: Vec<u8> = (0..24).flat_map(|i| [i * 9, 255 - i, i, 255]).collect();
        let png = encode_png(&px, 6, 4).unwrap();
        let (back, w, h) = dib_to_png(&png_to_dib(&png).unwrap()).unwrap();
        assert_eq!((w, h), (6, 4));
        let (c, ..) = decode(&back, &GUID_WICPixelFormat32bppBGRA, 99, 99).unwrap();
        let mut got = vec![0; px.len()];
        unsafe { c.CopyPixels(std::ptr::null(), 24, &mut got).unwrap(); }
        assert_eq!(got, px);
        assert!(png_size(b"nope").is_none() && dib_to_png(&[0; 40]).is_none());
    }
    #[test]
    fn html_offsets() {
        let h = String::from_utf8(cf_html("<b>é</b>")).unwrap();
        let at = |k: &str| h.split(k).nth(1).unwrap()[..10].parse::<usize>().unwrap();
        assert_eq!(&h[at("StartFragment:")..at("EndFragment:")], "<b>é</b>");
        assert_eq!(at("EndHTML:"), h.len());
    }
}

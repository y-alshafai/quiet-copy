//! Drawing on a memory bitmap with software Direct2D: no graphics device, and nothing held while hidden.
use crate::glass::{Art, Look, Panel, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppPBGRA};
use windows_numerics::Vector2;

pub type Rgba = [f32; 4];
pub const fn hex(c: u32, a: f32) -> Rgba { [(c >> 16 & 255) as f32 / 255.0, (c >> 8 & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, a] }
fn col(c: Rgba) -> D2D1_COLOR_F { D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] } }
fn rc(r: Rect) -> D2D_RECT_F { D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() } }
fn rr(r: Rect, q: f32) -> D2D1_ROUNDED_RECT { let q = q.min(r.h / 2.0).min(r.w / 2.0).max(0.0); D2D1_ROUNDED_RECT { rect: rc(r), radiusX: q, radiusY: q } }

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face { Text, Mono, Icon }
/// Face, size in tenths of a unit, weight.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Font(pub Face, pub u16, pub u16);
pub const BODY: Font = Font(Face::Text, 145, 400);
pub const BOLD: Font = Font(Face::Text, 145, 600);
pub const SMALL: Font = Font(Face::Text, 120, 400);
pub const SMALL_B: Font = Font(Face::Text, 120, 600);
/// The capital labels: CLIPS, TAGS, LINK, NOTE.
pub const CAPS: Font = Font(Face::Text, 110, 700);
pub const CODE: Font = Font(Face::Mono, 130, 400);
pub const TITLE: Font = Font(Face::Text, 180, 600);
pub const ICON: Font = Font(Face::Icon, 160, 400);

#[derive(Clone, Copy, PartialEq)]
pub enum Al { Left, Center, Right, Justify }

pub struct Canvas { rt: ID2D1DCRenderTarget, brush: ID2D1SolidColorBrush, dc: HDC, bmp: HBITMAP, old: HGDIOBJ, bits: *mut u32, pub px: (usize, usize), base: Vec<u32>, key: Vec<f32> }
impl Drop for Canvas { fn drop(&mut self) { unsafe { SelectObject(self.dc, self.old); let _ = DeleteObject(self.bmp.into()); let _ = DeleteDC(self.dc); } } }

pub struct Gfx { d2d: ID2D1Factory, dw: IDWriteFactory, fonts: RefCell<HashMap<Font, IDWriteTextFormat>>, art: Option<Art>, cv: Option<Canvas>, pub s: f32 }

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe { Ok(Gfx { d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?, dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?, fonts: Default::default(), art: None, cv: None, s: 1.0 }) }
    }
    /// Frees every large buffer. Called when the window hides.
    pub fn release(&mut self) { self.cv = None; self.art = None; self.fonts.borrow_mut().clear(); }

    fn canvas(&mut self, w: usize, h: usize) -> Result<()> {
        if self.cv.as_ref().is_some_and(|c| c.px == (w, h)) { return Ok(()); }
        self.cv = None;
        unsafe {
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            let props = D2D1_RENDER_TARGET_PROPERTIES { r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE, pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0 * self.s, dpiY: 96.0 * self.s, ..Default::default() };
            let rt = self.d2d.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&col([0.0; 4]), None)?;
            self.cv = Some(Canvas { rt, brush, dc, bmp, old, bits: bits as *mut u32, px: (w, h), base: vec![], key: vec![] });
        }
        Ok(())
    }

    /// Lays the glass down and opens the frame. The glass is only recomputed when `panels` or the theme change.
    pub fn begin(&mut self, w: usize, h: usize, look: &Look, panels: &[Panel], solid: Option<u32>) -> Result<()> {
        self.canvas(w, h)?;
        let mut key = vec![look.wash[0], look.alpha, solid.map_or(-1.0, |c| c as f32)];
        for p in panels { key.extend([p.r.x, p.r.y, p.r.w, p.r.h, p.radius, p.body]); }
        if self.cv.as_ref().unwrap().key != key {
            let base = if let Some(c) = solid { vec![0xff00_0000 | c; w * h] } else {
                if self.art.is_none() { self.art = Some(load_art()?); }
                crate::glass::paint(self.art.as_ref().unwrap(), look, (w, h), Rect::new(0.0, 0.0, w as f32, h as f32), self.s, panels, look.alpha >= 1.0)
            };
            let cv = self.cv.as_mut().unwrap();
            (cv.base, cv.key) = (base, key);
        }
        let cv = self.cv.as_ref().unwrap();
        unsafe {
            let _ = GdiFlush();
            std::ptr::copy_nonoverlapping(cv.base.as_ptr(), cv.bits, w * h);
            cv.rt.BindDC(cv.dc, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 })?;
            cv.rt.BeginDraw();
        }
        Ok(())
    }
    pub fn end(&mut self, to: HDC) -> Result<()> {
        let Some(cv) = &self.cv else { return Ok(()) };
        unsafe {
            if let Err(x) = cv.rt.EndDraw(None, None) { self.cv = None; return Err(x); }
            BitBlt(to, 0, 0, cv.px.0 as i32, cv.px.1 as i32, Some(cv.dc), 0, 0, SRCCOPY)
        }
    }
    fn cv(&self) -> &Canvas { self.cv.as_ref().expect("drawing happens between begin and end") }
    fn ink(&self, c: Rgba) -> &ID2D1SolidColorBrush { let b = &self.cv().brush; unsafe { b.SetColor(&col(c)) }; b }

    pub fn fill(&self, r: Rect, q: f32, c: Rgba) { unsafe { self.cv().rt.FillRoundedRectangle(&rr(r, q), self.ink(c)) } }
    pub fn stroke(&self, r: Rect, q: f32, c: Rgba, w: f32) { unsafe { self.cv().rt.DrawRoundedRectangle(&rr(r.inset(w / 2.0), q - w / 2.0), self.ink(c), w, None) } }
    pub fn grad(&self, r: Rect, q: f32, a: Rgba, b: Rgba) {
        unsafe {
            let rt = &self.cv().rt;
            let st = [D2D1_GRADIENT_STOP { position: 0.0, color: col(a) }, D2D1_GRADIENT_STOP { position: 1.0, color: col(b) }];
            let Ok(c) = rt.CreateGradientStopCollection(&st, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { x: r.x, y: r.y }, endPoint: Vector2 { x: r.x + r.h * 0.4, y: r.bottom() } };
            if let Ok(g) = rt.CreateLinearGradientBrush(&p, None, &c) { rt.FillRoundedRectangle(&rr(r, q), &g); }
        }
    }
    pub fn shadow(&self, r: Rect, q: f32, strength: f32) {
        for i in 0..12 { let d = i as f32 * 1.6; self.fill(Rect::new(r.x - d, r.y - d + 6.0, r.w + 2.0 * d, r.h + 2.0 * d), q + d, [0.04, 0.1, 0.24, strength * 0.016 * (12 - i) as f32 / 6.0]); }
    }
    pub fn clip(&self, r: Rect) { unsafe { self.cv().rt.PushAxisAlignedClip(&rc(r), D2D1_ANTIALIAS_MODE_ALIASED) } }
    pub fn unclip(&self) { unsafe { self.cv().rt.PopAxisAlignedClip() } }

    fn format(&self, f: Font) -> Result<IDWriteTextFormat> {
        if let Some(x) = self.fonts.borrow().get(&f) { return Ok(x.clone()); }
        let name = match f.0 { Face::Text => w!("Segoe UI Variable Text"), Face::Mono => w!("Cascadia Mono"), Face::Icon => w!("Segoe Fluent Icons") };
        let x = unsafe { self.dw.CreateTextFormat(name, None, DWRITE_FONT_WEIGHT(f.2 as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.1 as f32 / 10.0, w!(""))? };
        self.fonts.borrow_mut().insert(f, x.clone());
        Ok(x)
    }
    /// `lines` 1 gives one trimmed line, 0 wraps freely.
    pub fn layout(&self, s: &str, f: Font, w: f32, h: f32, al: Al, lines: u8) -> Option<IDWriteTextLayout> {
        unsafe {
            let u: Vec<u16> = s.encode_utf16().collect();
            let fm = self.format(f).ok()?;
            let l = self.dw.CreateTextLayout(&u, &fm, w.max(0.0), h.max(0.0)).ok()?;
            let rtl = al == Al::Left && crate::text::is_rtl(s);
            if rtl { let _ = l.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT); }
            let _ = l.SetTextAlignment(match al { Al::Left => DWRITE_TEXT_ALIGNMENT_LEADING, Al::Center => DWRITE_TEXT_ALIGNMENT_CENTER, Al::Right => DWRITE_TEXT_ALIGNMENT_TRAILING, Al::Justify => DWRITE_TEXT_ALIGNMENT_JUSTIFIED });
            if lines == 1 {
                let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&fm) { let _ = l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign); }
            } else { let _ = l.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK); }
            Some(l)
        }
    }
    pub fn draw(&self, l: &IDWriteTextLayout, x: f32, y: f32, c: Rgba) { unsafe { self.cv().rt.DrawTextLayout(Vector2 { x, y }, l, self.ink(c), D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) } }
    pub fn text(&self, s: &str, r: Rect, f: Font, c: Rgba, al: Al) { if let Some(l) = self.layout(s, f, r.w, r.h, al, 1) { self.draw(&l, r.x, r.y, c); } }
    /// Text with search matches in bold and `mark` colour.
    pub fn marked(&self, s: &str, r: Rect, f: Font, c: Rgba, mark: Rgba, marks: &[(u32, u32)]) {
        let Some(l) = self.layout(s, f, r.w, r.h, Al::Left, 1) else { return };
        unsafe {
            if let (false, Ok(b)) = (marks.is_empty(), self.cv().rt.CreateSolidColorBrush(&col(mark), None)) {
                for m in marks {
                    let t = DWRITE_TEXT_RANGE { startPosition: m.0, length: m.1 };
                    let _ = l.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, t);
                    let _ = l.SetDrawingEffect(&b, t);
                }
            }
        }
        self.draw(&l, r.x, r.y, c);
    }
    pub fn icon(&self, g: char, r: Rect, c: Rgba) { self.text(g.encode_utf8(&mut [0; 4]), r, ICON, c, Al::Center); }
    pub fn size(&self, l: &IDWriteTextLayout) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { let _ = l.GetMetrics(&mut m); }
        (m.widthIncludingTrailingWhitespace, m.height)
    }
    pub fn width(&self, s: &str, f: Font) -> f32 { self.layout(s, f, 4000.0, 100.0, Al::Center, 1).map_or(0.0, |l| self.size(&l).0.ceil()) }

    pub fn bitmap(&self, bytes: &[u8], max_w: f32, max_h: f32) -> Option<ID2D1Bitmap> {
        let (c, ..) = crate::sys::decode(bytes, &GUID_WICPixelFormat32bppPBGRA, (max_w * self.s) as u32, (max_h * self.s) as u32).ok()?;
        unsafe { self.cv().rt.CreateBitmapFromWicBitmap(&c, None).ok() }
    }
    /// The icon of a program, from its exe.
    pub fn exe_icon(&self, exe: &str) -> Option<ID2D1Bitmap> {
        use windows::Win32::UI::{Shell::*, WindowsAndMessaging::DestroyIcon};
        let p = crate::sys::wide(exe);
        let mut i = SHFILEINFOW::default();
        unsafe {
            if !std::path::Path::new(exe).exists() || SHGetFileInfoW(PCWSTR(p.as_ptr()), Default::default(), Some(&mut i), size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON) == 0 { return None; }
            let f = crate::sys::wic().ok()?;
            let b = f.CreateBitmapFromHICON(i.hIcon);
            let _ = DestroyIcon(i.hIcon);
            let c = f.CreateFormatConverter().ok()?;
            use windows::Win32::Graphics::Imaging::*;
            c.Initialize(&b.ok()?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            self.cv().rt.CreateBitmapFromWicBitmap(&c, None).ok()
        }
    }
    pub fn image(&self, b: &ID2D1Bitmap, r: Rect) { unsafe { self.cv().rt.DrawBitmap(b, Some(&rc(r)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) } }
    /// Size in layout units.
    pub fn image_size(&self, b: &ID2D1Bitmap) -> (f32, f32) { let s = unsafe { b.GetPixelSize() }; (s.width as f32 / self.s, s.height as f32 / self.s) }
}

fn load_art() -> Result<Art> {
    let (c, w, h) = crate::sys::decode(include_bytes!("../assets/glass.jpg"), &GUID_WICPixelFormat24bppBGR, 640, 400)?;
    let mut b = vec![0u8; (w * h * 3) as usize];
    unsafe { c.CopyPixels(std::ptr::null(), w * 3, &mut b)?; }
    Ok(Art { px: b.chunks_exact(3).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect(), w: w as usize, h: h as usize })
}

/// Lets Windows place its live acrylic behind the window and round its corners.
pub fn dress(hwnd: HWND, dark: bool) {
    use windows::Win32::Graphics::Dwm::*;
    use windows::Win32::UI::Controls::MARGINS;
    unsafe {
        let set = |a: DWMWINDOWATTRIBUTE, v: i32| { let _ = DwmSetWindowAttribute(hwnd, a, &v as *const _ as *const _, 4); };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
        set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW.0);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
    }
}

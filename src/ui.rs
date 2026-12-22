//! The window's state, layout, drawing and input. Nothing here blocks or pumps messages:
//! work that does is queued in `fx` and run by `main.rs` once this state is no longer borrowed.
use crate::gfx::*;
use crate::glass::{Look, Panel, Rect};
use crate::store::{now, Clip, Filter, Kind, Res, Row, Settings, Store};
use crate::text::{self, Query};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::Graphics::Gdi::{InvalidateRect, HDC};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetCoalescableTimer, SetTimer};

pub const T_ANIM: usize = 1;
pub const T_TOAST: usize = 2;
pub const T_SECRET: usize = 3;
pub const MIN: (f32, f32) = (520.0, 360.0);
pub const START: (f32, f32) = (880.0, 640.0);
static JOBS: AtomicUsize = AtomicUsize::new(0); // background work that has the history open
const M: f32 = 16.0; // outer margin
const ROW: f32 = 52.0;
const HEAD: f32 = 32.0;
const SROW: f32 = 64.0;
const ITEM: f32 = 36.0;
const NAV: f32 = 28.0; // a line in the side panel
const TAG: [u32; 8] = [0x2f6fde, 0xc62f5b, 0x12805c, 0xa35a00, 0x7a45c9, 0x0b7f93, 0xb3402a, 0x5b6675];

pub struct Pal { ink: Rgba, ink2: Rgba, line: Rgba, accent: Rgba, sel_a: Rgba, sel_b: Rgba, sel_edge: Rgba, sel_ink: Rgba, hover: Rgba, pop_a: Rgba, pop_b: Rgba, rim: Rgba, star: Rgba, danger: Rgba, field: Rgba, look: Look, body: [f32; 2], solid: Option<u32>, dark: bool }

fn palette(theme: u8) -> Pal {
    if crate::sys::high_contrast() {
        use windows::Win32::Graphics::Gdi::*;
        let c = |i| { let v = unsafe { GetSysColor(i) }; (v & 255) << 16 | (v & 0xff00) | v >> 16 & 255 };
        let (bg, fg, hl, ht, hot) = (c(COLOR_WINDOW), c(COLOR_WINDOWTEXT), c(COLOR_HIGHLIGHT), c(COLOR_HIGHLIGHTTEXT), c(COLOR_HOTLIGHT));
        let look = Look { wash: [0.0; 3], wash_top: 1.0, wash_low: 1.0, tint: [0.0; 3], gain: 0.0, rim: 0.0, shadow: 0.0, alpha: 1.0 };
        return Pal { ink: hex(fg, 1.0), ink2: hex(fg, 1.0), line: hex(fg, 1.0), accent: hex(hot, 1.0), sel_a: hex(hl, 1.0), sel_b: hex(hl, 1.0), sel_edge: hex(fg, 1.0), sel_ink: hex(ht, 1.0), hover: hex(fg, 0.2),
            pop_a: hex(bg, 1.0), pop_b: hex(bg, 1.0), rim: hex(fg, 1.0), star: hex(hot, 1.0), danger: hex(fg, 1.0), field: hex(bg, 1.0), look, body: [1.0; 2], solid: Some(bg), dark: false };
    }
    let dark = match theme { 0 => !crate::sys::system_light(), 1 => false, _ => true };
    let clear = if crate::sys::transparency() { 1.0 } else { 0.0 };
    if dark {
        Pal { ink: hex(0xedf4ff, 1.0), ink2: hex(0xb8c8df, 1.0), line: hex(0x89abdf, 0.2), accent: hex(0x9cc3ff, 1.0), sel_a: hex(0x35558a, 1.0), sel_b: hex(0x263f64, 1.0), sel_edge: hex(0x5b7fb5, 1.0), sel_ink: hex(0xe3efff, 1.0), hover: hex(0x9cc3ff, 0.1),
            pop_a: hex(0x223655, 0.985), pop_b: hex(0x182841, 0.985), rim: hex(0x89abdf, 0.34), star: hex(0xffcb00, 1.0), danger: hex(0xff9db2, 1.0), field: hex(0x0d1729, 0.55),
            look: Look { wash: [36.0, 20.0, 11.0], wash_top: 0.34, wash_low: 0.72, tint: [58.0, 38.0, 23.0], gain: 0.62, rim: 0.34, shadow: 0.34, alpha: 1.0 - 0.14 * clear }, body: [0.66, 0.92], solid: None, dark }
    } else {
        Pal { ink: hex(0x172742, 1.0), ink2: hex(0x485a72, 1.0), line: hex(0x9fb6d6, 0.42), accent: hex(0x2056a9, 1.0), sel_a: hex(0xffffff, 1.0), sel_b: hex(0xd8e8ff, 1.0), sel_edge: hex(0xa9c9f5, 1.0), sel_ink: hex(0x1b4a94, 1.0), hover: hex(0x3462c4, 0.08),
            pop_a: hex(0xffffff, 0.985), pop_b: hex(0xf1f7ff, 0.985), rim: hex(0xc1d3ea, 1.0), star: hex(0x9a6700, 1.0), danger: hex(0xa51f3b, 1.0), field: hex(0xffffff, 0.75),
            look: Look { wash: [255.0, 249.0, 243.0], wash_top: 0.2, wash_low: 0.62, tint: [255.0, 252.0, 249.0], gain: 1.0, rim: 0.95, shadow: 0.17, alpha: 1.0 - 0.14 * clear }, body: [0.70, 0.93], solid: None, dark }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Opt { Autostart, CopyOnly, Plain, Follow, Mask, KeepFilter, AutoBackup }
#[derive(Clone, PartialEq, Debug)]
pub enum Act {
    Block, Close, Row(usize), Star(usize), Del(usize), Tab(usize), Clear, Focus, More, NewClip, AppsMenu, TagsMenu, Help, Pause, Pin, Settings, Back, Item(usize), Ctl(usize, usize),
    Paste, PastePlain, Copy, ToggleStar, EditTags, Note, Preview, Transform, OpenLink, OpenImage, ShowFile, Ocr, Exclude(String), Include(String), Delete,
    Tr(usize), App(Option<String>), Tag(Option<i64>), SetTag(i64), NewTag, MergeMenu, Merge(&'static str), Uncheck, Reveal, Zoom,
    ThemeMenu, Theme(u8), LimitMenu, Limit(u32), LimitNow(u32), LimitAsk, ChangeFolder, UseFolder(std::path::PathBuf), SecretMenu, SecretHours(u32), Toggle(Opt), Capture, RenameTag(i64), ColorTag(i64), DropTag(i64), DropTagNow(i64), AddTag, TagRow(usize), ManageTags,
    ExportJson, ExportCsv, Backup, Restore, ImportFile, ImportMenu, ImportFrom(usize), OpenFolder, Scrollbar, ClearMenu, ClearAll, Undo, Profile, Ok,
}
#[derive(Clone, PartialEq, Debug)]
pub enum File { Json, Csv, Backup, Restore, Import, Folder, Data }
pub enum Fx { Hide, Paste { hide: bool }, Dialog(File), Open(String), Reveal(String), Resize }

/// What a worker thread sends back.
#[derive(Default)]
pub struct Done { pub toast: String, pub settings: bool, pub text: Option<String> }

pub struct Item { icon: char, label: String, hint: String, on: Option<bool>, dot: Option<u32>, act: Act }
fn item(icon: char, label: impl Into<String>, hint: &str, act: Act) -> Item { Item { icon, label: label.into(), hint: hint.into(), on: None, dot: None, act } }
fn radio(label: impl Into<String>, on: bool, act: Act) -> Item { Item { on: Some(on), ..item(' ', label, "", act) } }

enum Pop { Menu { title: String, items: Vec<Item>, sel: usize, at: (f32, f32), top: f32 }, Prompt { title: String, hint: String, f: Field, then: Act }, Capture }
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum View { List, Preview, Settings, Help }
/// A line in the side panel: a capital heading, a kind of clip, a tag, an app or a settings page.
struct Nav { r: Rect, head: bool, icon: char, name: String, n: Option<i64>, dot: Option<u32>, app: Option<String>, on: bool, act: Act }
struct Ctl { label: String, on: Option<bool>, act: Act }
struct SRow { title: String, note: String, ctl: Vec<Ctl> }
struct Pv { id: i64, clip: Clip, lay: Option<(IDWriteTextLayout, f32, f32)>, img: Option<ID2D1Bitmap>, scroll: f32, zoom: Option<f32>, pan: (f32, f32) }

#[derive(Default)]
struct Field { s: String, at: usize, all: bool }
impl Field {
    fn new(s: &str) -> Field { Field { s: s.into(), at: s.len(), all: !s.is_empty() } }
    fn insert(&mut self, t: &str) { if self.all { self.s.clear(); self.at = 0; self.all = false; } self.s.insert_str(self.at, t); self.at += t.len(); }
    fn prev(&self, word: bool) -> usize {
        let h = &self.s[..self.at];
        if word { let t = h.trim_end(); return t.rfind(char::is_whitespace).map_or(0, |i| i + t[i..].chars().next().unwrap().len_utf8()); }
        h.char_indices().last().map_or(0, |c| c.0)
    }
    /// True when the key belonged to the field.
    fn key(&mut self, vk: VIRTUAL_KEY, ctrl: bool) -> bool {
        let all = std::mem::take(&mut self.all);
        match vk {
            VK_BACK => { if all { self.s.clear(); self.at = 0; } else { let p = self.prev(ctrl); self.s.replace_range(p..self.at, ""); self.at = p; } }
            VK_DELETE => { if all { self.s.clear(); self.at = 0; } else if let Some(c) = self.s[self.at..].chars().next() { self.s.replace_range(self.at..self.at + c.len_utf8(), ""); } }
            VK_LEFT => self.at = if all { 0 } else { self.prev(ctrl) },
            VK_RIGHT => self.at += self.s[self.at..].chars().next().map_or(0, char::len_utf8),
            VK_HOME => self.at = 0,
            VK_END => self.at = self.s.len(),
            VK_A if ctrl => self.all = !self.s.is_empty(),
            _ => { self.all = all; return false; }
        }
        true
    }
}

/// A value easing towards its target.
#[derive(Clone, Copy, Default)]
struct Ease { v: f32, to: f32 }
impl Ease {
    fn set(&mut self, t: f32) { self.v = t; self.to = t; }
    fn step(&mut self, k: f32) -> bool { self.v += (self.to - self.v) * k; if (self.to - self.v).abs() < 0.004 * self.to.abs().max(1.0).min(60.0) { self.v = self.to; } self.v != self.to }
}

pub struct App {
    pub hwnd: HWND, pub store: Store, pub home: std::path::PathBuf, pub set: Settings, pub gfx: Gfx, pub fx: Vec<Fx>, pub paused: bool, pub pinned: bool, pub visible: bool, pub autostart: bool,
    pub size: (f32, f32), pal: Pal, view: View, rows: Vec<Row>, counts: [i64; 7], tags: Vec<(i64, String, u8, i64)>, apps: Vec<(String, i64)>,
    lines: Vec<(f32, f32, Result<usize, String>)>, sel: usize, checked: Vec<i64>, search: Field, err: Option<String>, in_list: bool, app: Option<String>, tag: Option<i64>,
    pop: Option<Pop>, toast: Option<(String, bool)>, undo: Vec<i64>, reveal: HashSet<i64>, pv: Option<Pv>, stab: usize, ssel: (usize, usize),
    mouse: (f32, f32), hits: RefCell<Vec<(Rect, Act)>>, live: Cell<bool>, tip: RefCell<Option<&'static str>>, drag: Option<(f32, f32)>, grab: Option<f32>, hot: Option<Rect>,
    icons: RefCell<HashMap<String, Option<ID2D1Bitmap>>>, thumbs: RefCell<HashMap<i64, Option<ID2D1Bitmap>>>,
    scroll: Ease, e_sel: Ease, e_nav: Ease, e_pop: Ease, e_view: Ease, last: u64, ticking: bool, high: Option<u16>, pub hotkey: String,
}

impl App {
    pub fn new(hwnd: HWND, store: Store) -> Res<App> {
        let set = store.settings();
        Ok(App {
            hwnd, gfx: Gfx::new().map_err(crate::store::e)?, pal: palette(set.theme), home: store.dir.clone(), store, set, fx: vec![], paused: false, pinned: false, visible: false, autostart: false, size: START, view: View::List, rows: vec![],
            counts: [0; 7], tags: vec![], apps: vec![], lines: vec![], sel: 0, checked: vec![], search: Field::default(), err: None, in_list: false, app: None, tag: None, pop: None, toast: None, undo: vec![],
            reveal: HashSet::new(), pv: None, stab: 0, ssel: (0, 0), mouse: (-1.0, -1.0), hits: Default::default(), live: Cell::new(true), tip: Default::default(), drag: None, grab: None, hot: None, icons: Default::default(), thumbs: Default::default(),
            scroll: Ease::default(), e_sel: Ease::default(), e_nav: Ease::default(), e_pop: Ease::default(), e_view: Ease { v: 1.0, to: 1.0 }, last: 0, ticking: false, high: None, hotkey: String::new(),
        })
    }
    pub fn dirty(&self) { if self.visible { unsafe { let _ = InvalidateRect(Some(self.hwnd), None, false); } } }
    pub fn retheme(&mut self) { self.pal = palette(self.set.theme); dress(self.hwnd, self.pal.dark); self.dirty(); }
    pub fn save(&mut self) { if let Err(x) = self.store.save_settings(&self.set) { self.say(x); } }
    pub fn toast_over(&mut self) { self.toast = None; self.dirty(); }
    pub fn say(&mut self, t: impl Into<String>) {
        self.toast = Some((t.into(), false));
        self.announce(&self.toast.as_ref().unwrap().0.clone());
        unsafe { SetTimer(Some(self.hwnd), T_TOAST, 4500, None); }
        self.dirty();
    }
    fn announce(&self, t: &str) { if self.visible { crate::access::announce(self.hwnd, t); } }
    fn ok<T>(&mut self, r: Res<T>) -> Option<T> { match r { Ok(v) => Some(v), Err(x) => { self.say(x); None } } }

    // ------------------------------------------------------------ opening and closing

    pub fn opened(&mut self, settings: bool) {
        self.visible = true;
        self.retheme();
        self.autostart = crate::sys::autostart();
        if !self.set.keep_filter { self.set.filter = Filter::All; }
        (self.view, self.sel, self.in_list, self.app, self.tag, self.pop) = (View::List, 0, false, None, None, None);
        self.search = Field::default();
        self.checked.clear();
        self.scroll.set(0.0);
        self.refresh();
        self.snap();
        if settings { self.run(Act::Settings); }
        self.speak_row();
    }
    /// Drops everything that only serves an open window.
    pub fn closed(&mut self) {
        self.visible = false;
        (self.rows, self.lines, self.tags, self.apps, self.pv, self.pop, self.toast) = (vec![], vec![], vec![], vec![], None, None, None);
        self.reveal.clear();
        self.undo.clear();
        self.icons.borrow_mut().clear();
        self.thumbs.borrow_mut().clear();
        self.hits.replace(vec![]);
        self.gfx.release();
        for t in [T_ANIM, T_TOAST] { unsafe { let _ = KillTimer(Some(self.hwnd), t); } }
        self.ticking = false;
        let _ = self.store.purge_deleted();
        let _ = self.store.db.execute_batch("PRAGMA shrink_memory; PRAGMA optimize;");
        if self.set.keep_filter { self.save(); }
    }
    fn snap(&mut self) { for a in [&mut self.scroll, &mut self.e_sel, &mut self.e_nav, &mut self.e_view, &mut self.e_pop] { a.v = a.to; } self.last = 0; }

    /// Housekeeping after a capture and at start-up.
    pub fn upkeep(&mut self) {
        let r = self.store.prune(self.store.settings().limit, self.set.secret_hours); // stored value: an import may just have raised it
        self.ok(r);
        if self.set.secret_hours > 0 {
            // One timer for the next expiry, instead of looking every minute.
            if let Ok(Some(t)) = self.store.db.query_row("SELECT min(used) FROM clips WHERE secret=1 AND deleted IS NULL AND starred=0 AND note='' AND id NOT IN(SELECT clip FROM clip_tags)", [], |r| r.get::<_, Option<i64>>(0)) {
                let left = (t + self.set.secret_hours as i64 * 3600 - now()).clamp(1, 86_400) as u32;
                unsafe { SetCoalescableTimer(Some(self.hwnd), T_SECRET, left * 1000, None, 30_000); }
            }
        }
    }
    pub fn capture(&mut self) {
        if self.paused { return; }
        let Some((c, exe)) = crate::sys::read_clipboard(self.hwnd, &self.set.excluded) else { return };
        if !exe.is_empty() { self.store.set_exe(&c.app, &exe); }
        let r = self.store.add(&c);
        if self.ok(r).is_none() { return; }
        self.upkeep();
        if self.visible { self.refresh(); }
    }

    pub fn job(&self, f: impl FnOnce(&Store) -> Res<Done> + Send + 'static) {
        let (dir, hwnd) = (self.store.dir.clone(), self.hwnd.0 as isize);
        JOBS.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            let d = Store::open(&dir).and_then(|s| f(&s)).unwrap_or_else(|x| Done { toast: x, ..Default::default() });
            JOBS.fetch_sub(1, Ordering::SeqCst);
            crate::post_done(hwnd, d);
        });
    }
    pub fn done(&mut self, d: Done) {
        if d.settings { self.set = self.store.settings(); self.retheme(); self.fx.push(Fx::Resize); }
        if let Some(t) = d.text {
            let r = self.add_text(t, false);
            self.ok(r);
        }
        if self.visible { self.refresh(); }
        if !d.toast.is_empty() { self.say(d.toast); }
    }
    /// Moves the history to another folder, or asks first when that folder already has one.
    /// shortcut: the window waits during the copy so no new clip is missed, move it to a thread if histories reach gigabytes
    pub fn change_folder(&mut self, picked: std::path::PathBuf) {
        // Among other files, the history gets a folder of its own.
        let to = if crate::store::has_history(&picked) || std::fs::read_dir(&picked).is_ok_and(|mut d| d.next().is_none()) { picked } else { picked.join("Quiet Copy") };
        if JOBS.load(Ordering::SeqCst) > 0 { return self.say("Wait until the current task has finished, then try again"); }
        if std::fs::canonicalize(&to).is_ok_and(|a| std::fs::canonicalize(&self.store.dir).is_ok_and(|b| a == b)) { return self.say("The history is already in this folder"); }
        // The history file cannot be shared safely over a network.
        if crate::sys::is_network(&to) { return self.say("Choose a folder on a drive of this PC, not on a network"); }
        if crate::store::has_history(&to) {
            let at = self.mouse;
            return self.menu("This folder has a history", at, vec![item('\u{e8b7}', "Use it, and leave the current one where it is", "", Act::UseFolder(to)), item('\u{e711}', "Cancel", "", Act::Close)]);
        }
        let new = match self.store.copy_to(&to) { Ok(s) => s, Err(x) => return self.say(x) };
        if let Err(x) = crate::store::set_data_folder(&self.home, &to) { new.remove(); return self.say(x); }
        let gone = std::mem::replace(&mut self.store, new).remove();
        self.say(if gone { "The history is now in the new folder" } else { "Moved, but an old file could not be deleted" });
    }
    fn use_folder(&mut self, to: std::path::PathBuf) {
        let new = match Store::open_existing(&to) { Ok(s) => s, Err(x) => return self.say(x) };
        if let Err(x) = crate::store::set_data_folder(&self.home, &to) { return self.say(x); }
        self.store = new;
        self.undo.clear(); self.checked.clear(); self.reveal.clear(); self.thumbs.borrow_mut().clear();
        (self.pv, self.tag, self.app, self.sel) = (None, None, None, 0);
        self.done(Done { settings: true, toast: "Now using the history in this folder".into(), text: None });
    }
    fn add_text(&mut self, t: String, star: bool) -> Res<()> {
        let n = now();
        let (id, _) = self.store.add(&Clip { text: t, app: "Quiet Copy".into(), starred: star, created: n, used: n, ..Default::default() })?;
        if let Ok(exe) = std::env::current_exe() { self.store.set_exe("Quiet Copy", &exe.to_string_lossy()); }
        self.set_view(View::List);
        self.refresh();
        if let Some(i) = self.rows.iter().position(|r| r.id == id) { self.select(i); }
        Ok(())
    }

    // ------------------------------------------------------------ data and layout

    pub fn refresh(&mut self) {
        let keep = self.rows.get(self.sel).map(|r| r.id).filter(|_| self.sel > 0);
        self.counts = self.store.counts().unwrap_or_default();
        self.tags = self.store.tags().unwrap_or_default();
        self.apps = self.store.apps().unwrap_or_default();
        let (words, regex) = self.needle();
        match self.store.rows(self.set.filter, self.app.as_deref(), self.tag, words, regex) {
            Ok(r) => { self.rows = r; self.err = None; }
            Err(x) => { self.rows.clear(); self.err = Some(x); }
        }
        let live: HashSet<i64> = self.rows.iter().map(|r| r.id).collect();
        self.checked.retain(|i| live.contains(i));
        self.sel = keep.and_then(|id| self.rows.iter().position(|r| r.id == id)).unwrap_or(self.sel).min(self.rows.len().saturating_sub(1));
        self.arrange();
        self.dirty();
    }
    /// What to search for. `/text/` is a regular expression.
    fn needle(&self) -> (&str, bool) { match self.search.s.strip_prefix('/').and_then(|x| x.strip_suffix('/')) { Some(x) if !x.is_empty() => (x, true), _ => (&self.search.s, false) } }
    fn arrange(&mut self) {
        let (today, ..) = crate::sys::local(now());
        let dated = self.search.s.trim().is_empty();
        let mut y = 8.0;
        let mut day = i64::MIN;
        self.lines.clear();
        for (i, r) in self.rows.iter().enumerate() {
            let d = crate::sys::local(r.used).0;
            if dated && d != day { day = d; self.lines.push((y, HEAD, Err(day_name(d, today)))); y += HEAD; }
            self.lines.push((y, ROW, Ok(i)));
            y += ROW;
        }
        self.aim();
    }
    fn row_y(&self, i: usize) -> f32 { self.lines.iter().find(|l| l.2.as_ref() == Ok(&i)).map_or(8.0, |l| l.0) }
    fn content(&self) -> f32 {
        match self.view { View::Settings => self.lead() + self.srows().len() as f32 * SROW + 16.0, View::Help => HELP.len() as f32 * 32.0 + 24.0, _ => self.lines.last().map_or(0.0, |l| l.0 + l.1 + 8.0) }
    }
    fn aim(&mut self) {
        self.e_sel.to = self.row_y(self.sel);
        self.scroll.to = self.scroll.to.clamp(0.0, (self.content() - self.list().h).max(0.0));
    }
    fn select(&mut self, i: usize) {
        self.sel = i.min(self.rows.len().saturating_sub(1));
        self.keep_seen();
        if self.view == View::Preview { self.load_preview(); }
        self.speak_row();
        self.dirty();
    }
    /// Scrolls just enough to show the whole selected row.
    pub fn keep_seen(&mut self) {
        let (y, h) = (self.row_y(self.sel), self.list().h);
        let top = if self.sel == 0 { 0.0 } else { y - 8.0 };
        if top < self.scroll.to { self.scroll.to = top; }
        if y + ROW + 8.0 > self.scroll.to + h { self.scroll.to = y + ROW + 8.0 - h; }
        self.aim();
    }
    fn speak_row(&self) {
        if self.view == View::Settings || self.view == View::Help { return; }
        let t = match self.rows.get(self.sel) {
            Some(r) => format!("{}{}{}, {} of {}", self.label(r), if r.starred { ", starred" } else { "" }, if r.app.is_empty() { String::new() } else { format!(", from {}", r.app) }, self.sel + 1, self.rows.len()),
            None => "No clips".into(),
        };
        self.announce(&t);
    }
    fn masked(&self, r: &Row) -> bool { r.secret && self.set.mask && !self.reveal.contains(&r.id) }
    fn label(&self, r: &Row) -> String {
        if self.masked(r) { return "Sensitive content ••••••••".into(); }
        match r.kind {
            Kind::Image => format!("Image {} × {}", r.w, r.h),
            Kind::Files => r.text.clone(),
            Kind::Text => r.text.clone(),
        }
    }
    fn set_view(&mut self, v: View) {
        if self.view == v { return; }
        if v != View::Preview { self.pv = None; }
        if v == View::List || matches!(v, View::Settings | View::Help) { self.scroll.set(0.0); }
        self.view = v;
        self.e_view.v = 0.0;
        self.e_view.to = 1.0;
        self.aim();
        if v == View::List { self.select(self.sel); }
        self.dirty();
    }
    fn load_preview(&mut self) {
        let Some(id) = self.rows.get(self.sel).map(|r| r.id) else { self.set_view(View::List); return };
        if self.pv.as_ref().is_some_and(|p| p.id == id) { return; }
        let r = self.store.clip(id);
        if let Some(clip) = self.ok(r) { self.pv = Some(Pv { id, clip, lay: None, img: None, scroll: 0.0, zoom: None, pan: (0.0, 0.0) }); }
    }

    /// The full side panel needs room. Smaller windows show its icons only.
    fn wide(&self) -> bool { self.size.0 >= 680.0 && self.size.1 >= 480.0 }
    fn rail(&self) -> Rect { Rect::new(M, M, if self.wide() { 184.0 } else { 56.0 }, self.size.1 - 2.0 * M) }
    fn main(&self) -> (f32, f32) { let x = self.rail().right() + 8.0; (x, self.size.0 - M - x) }
    fn top(&self) -> Rect { let (x, w) = self.main(); Rect::new(x, M, w, 48.0) }
    fn list(&self) -> Rect { let ((x, w), y) = (self.main(), M + 56.0); Rect::new(x, y, w, (self.size.1 - y - M - 48.0).max(0.0)) }
    fn foot(&self) -> Rect { let (x, w) = self.main(); Rect::new(x, self.size.1 - M - 40.0, w, 40.0) }

    /// The parts of the window that move it when dragged: the name, the margins and the free glass.
    pub fn is_handle(&self, x: f32, y: f32) -> bool {
        if self.pop.is_some() { return false; }
        if self.hits.borrow().iter().any(|h| h.0.has(x, y)) { return false; }
        !self.list().has(x, y)
    }

    // ------------------------------------------------------------ actions

    fn targets(&self) -> Vec<i64> { if self.checked.is_empty() { self.rows.get(self.sel).map(|r| r.id).into_iter().collect() } else { self.checked.clone() } }
    fn put(&mut self, c: &Clip, plain: bool, paste: bool) {
        let r = crate::sys::write_clipboard(self.hwnd, c, plain);
        if self.ok(r).is_none() { return; }
        if paste && !self.set.copy_only { self.fx.push(Fx::Paste { hide: !self.pinned }); } else { self.say("Copied"); if paste && !self.pinned { self.fx.push(Fx::Hide); } }
    }
    fn use_clip(&mut self, plain: bool, paste: bool) {
        if self.checked.len() > 1 { return self.run(if paste { Act::MergeMenu } else { Act::Block }); }
        let Some(id) = self.targets().first().copied() else { return };
        let r = self.store.clip(id);
        let Some(c) = self.ok(r) else { return };
        self.put(&c, plain || self.set.plain, paste);
        let _ = self.store.touch(id);
        if self.pinned || !paste { self.refresh(); }
    }
    fn delete(&mut self, ids: Vec<i64>) {
        if ids.is_empty() { return; }
        let r = self.store.each(&ids, "UPDATE clips SET deleted=1 WHERE id=?1");
        if self.ok(r).is_none() { return; }
        self.say(if ids.len() == 1 { "Clip deleted".into() } else { format!("{} clips deleted", ids.len()) });
        if let Some(t) = &mut self.toast { t.1 = true; }
        self.undo = ids;
        self.checked.clear();
        self.refresh();
        if self.view == View::Preview { self.pv = None; self.load_preview(); }
    }
    fn menu(&mut self, title: &str, at: (f32, f32), items: Vec<Item>) {
        let sel = items.iter().position(|i| i.on == Some(true)).unwrap_or(0);
        self.announce(&format!("{title}, {}", items.get(sel).map_or("", |i| &i.label)));
        self.pop = Some(Pop::Menu { title: title.into(), items, sel, at, top: 0.0 });
        self.e_pop = Ease { v: 0.0, to: 1.0 };
        self.dirty();
    }
    fn ask(&mut self, title: &str, hint: &str, s: &str, then: Act) {
        self.pop = Some(Pop::Prompt { title: title.into(), hint: hint.into(), f: Field::new(s), then });
        self.e_pop = Ease { v: 0.0, to: 1.0 };
        self.announce(title);
        self.dirty();
    }
    fn at_row(&self) -> (f32, f32) { let l = self.list(); (l.x + 48.0, if self.view == View::Preview { l.y + 48.0 } else { l.y + self.row_y(self.sel) - self.scroll.to + 40.0 }) }

    fn context(&mut self, at: (f32, f32)) {
        let Some(r) = self.rows.get(self.sel).cloned() else { return };
        let mut v = vec![];
        if self.checked.len() > 1 {
            v = vec![item('\u{e77f}', format!("Paste {} together…", self.checked.len()), "", Act::MergeMenu), item('\u{e8ec}', "Tags…", "Alt+G", Act::EditTags), item('\u{e74d}', "Delete", "Alt+Del", Act::Delete)];
            return self.menu("Selection", at, v);
        }
        if !self.set.copy_only { v.push(item('\u{e77f}', "Paste", "Enter", Act::Paste)); }
        if r.kind != Kind::Image { v.push(item('\u{e8d2}', if r.kind == Kind::Files { "Paste paths as text" } else { "Paste without formatting" }, "Shift+Enter", Act::PastePlain)); }
        v.push(item('\u{e8c8}', "Copy", "Ctrl+C", Act::Copy));
        v.push(item(if r.starred { '\u{e735}' } else { '\u{e734}' }, if r.starred { "Remove star" } else { "Star" }, "Alt+S", Act::ToggleStar));
        v.push(item('\u{e8ec}', "Tags…", "Alt+G", Act::EditTags));
        v.push(item('\u{e70f}', "Note…", "Alt+N", Act::Note));
        if self.view != View::Preview { v.push(item('\u{e7b3}', "Preview", "Space", Act::Preview)); }
        if self.masked(&r) { v.push(item('\u{e7b3}', "Reveal", "", Act::Reveal)); }
        match r.kind {
            Kind::Text => { v.push(item('\u{e8ac}', "Transform…", "Alt+T", Act::Transform)); if r.ty == text::Kind::Url { v.push(item('\u{e774}', "Open in browser", "", Act::OpenLink)); } }
            Kind::Image => { v.push(item('\u{e8d3}', "Extract text (OCR)", "", Act::Ocr)); v.push(item('\u{e8a7}', "Open in viewer", "", Act::OpenImage)); }
            Kind::Files => v.push(item('\u{e8b7}', "Show in Explorer", "", Act::ShowFile)),
        }
        if !r.app.is_empty() && r.app != "Quiet Copy" { v.push(item('\u{e733}', format!("Don't save clips from {}", app_name(&r.app)), "", Act::Exclude(r.app.clone()))); }
        v.push(item('\u{e74d}', "Delete", "Alt+Del", Act::Delete));
        self.menu("Clip", at, v);
    }
    fn tag_menu(&mut self) {
        let ids = self.targets();
        if ids.is_empty() { return; }
        let have: Vec<Vec<String>> = ids.iter().filter_map(|i| self.store.clip(*i).ok()).map(|c| c.tags).collect();
        let mut v: Vec<Item> = self.tags.iter().map(|t| Item { dot: Some(TAG[t.2 as usize % 8]), ..radio(t.1.clone(), have.iter().all(|h| h.contains(&t.1)), Act::SetTag(t.0)) }).collect();
        for i in &mut v { if i.on == Some(true) { i.hint = "Remove".into(); } }
        v.push(item('\u{e710}', "New tag…", "", Act::NewTag));
        let old = match &self.pop { Some(Pop::Menu { title, sel, at, top, .. }) if title == "Tag this clip" => Some((*sel, *at, *top)), _ => None };
        let at = old.map_or(self.at_row(), |o| o.1);
        self.menu("Tag this clip", at, v);
        if let (Some(o), Some(Pop::Menu { sel, top, .. })) = (old, &mut self.pop) { (*sel, *top) = (o.0, o.2); self.e_pop.set(1.0); }
    }

    /// What can be done with a tag itself, from a right-click in the side panel.
    fn tag_options(&mut self, t: i64, at: (f32, f32)) {
        let Some(x) = self.tags.iter().find(|x| x.0 == t) else { return };
        let name = x.1.clone();
        self.menu(&name, at, vec![item('\u{e70f}', "Rename…", "", Act::RenameTag(t)), item('\u{e790}', "Change colour", "", Act::ColorTag(t)), item('\u{e74d}', "Remove tag", "", Act::DropTag(t))]);
    }

    pub fn run(&mut self, a: Act) {
        let keep = matches!(a, Act::SetTag(_) | Act::Item(_) | Act::Ok | Act::Block);
        let from = match &self.pop { Some(Pop::Menu { at, .. }) => Some(*at), _ => None };
        if !keep { self.pop = None; }
        let here = from.unwrap_or(self.mouse);
        match a {
            Act::Block | Act::Close | Act::Scrollbar => {}
            Act::Row(i) => self.select(i),
            Act::Star(i) => { self.select(i); self.checked.clear(); self.run(Act::ToggleStar); }
            Act::Del(i) => { if let Some(r) = self.rows.get(i) { let id = r.id; self.delete(vec![id]); } }
            Act::Tab(i) => {
                if matches!(self.view, View::Settings | View::Help) {
                    if i == 5 { self.set_view(View::Help); } else { self.stab = i; self.ssel = (0, 0); self.set_view(View::Settings); }
                    self.scroll.set(0.0);
                }
                else { self.set.filter = [Filter::All, Filter::Starred, Filter::Text, Filter::Links, Filter::Images, Filter::Files, Filter::Notes][i]; if i == 0 { self.app = None; self.tag = None; } self.set_view(View::List); self.sel = 0; self.scroll.set(0.0); self.refresh(); }
                self.announce(self.tab_names()[i]);
            }
            Act::Clear => { self.search = Field::default(); self.sel = 0; self.scroll.set(0.0); self.refresh(); }
            Act::Focus => self.in_list = false,
            Act::AppsMenu => {
                let mut v = vec![radio("All apps", self.app.is_none(), Act::App(None))];
                for (n, c) in &self.apps { v.push(Item { hint: c.to_string(), ..radio(app_name(n), self.app.as_ref() == Some(n), Act::App(Some(n.clone()))) }); }
                let l = self.list(); self.menu("Apps", (l.x + 8.0, l.y + 8.0), v);
            }
            Act::TagsMenu => {
                let mut v = vec![radio("All tags", self.tag.is_none(), Act::Tag(None))];
                for t in &self.tags { v.push(Item { hint: t.3.to_string(), dot: Some(TAG[t.2 as usize % 8]), ..radio(t.1.clone(), self.tag == Some(t.0), Act::Tag(Some(t.0))) }); }
                v.push(item('\u{e710}', "New tag…", "", Act::AddTag));
                v.push(item('\u{e713}', "Manage tags", "", Act::ManageTags));
                let l = self.list(); self.menu("Tags", (l.x + 8.0, l.y + 8.0), v);
            }
            Act::More => {
                let mut v = vec![];
                v.push(item('\u{e8ec}', "Tags…", "Ctrl+G", Act::TagsMenu));
                if !self.apps.is_empty() { v.push(item('\u{e71d}', "Apps…", "Ctrl+E", Act::AppsMenu)); }
                v.push(item(if self.paused { '\u{e768}' } else { '\u{e769}' }, if self.paused { "Resume saving copies" } else { "Pause saving copies" }, "", Act::Pause));
                v.push(item('\u{e718}', if self.pinned { "Unpin the window" } else { "Keep the window open" }, "Alt+P", Act::Pin));
                v.push(item('\u{e765}', "Keyboard shortcuts", "F1", Act::Help));
                v.push(item('\u{e713}', "Settings", "Ctrl+,", Act::Settings));
                let r = self.rail(); self.menu("Quiet Copy", (r.right() + 8.0, r.bottom()), v);
            }
            Act::NewClip => self.ask("New clip", "Something you paste often. It is starred, so it stays", "", Act::NewClip),
            Act::App(x) => { self.app = x; self.sel = 0; self.scroll.set(0.0); self.set_view(View::List); self.refresh(); }
            Act::Tag(x) => { self.tag = x; self.sel = 0; self.scroll.set(0.0); self.set_view(View::List); self.refresh(); }
            Act::Help => self.set_view(if self.view == View::Help { View::List } else { View::Help }),
            Act::Settings => { self.ssel = (0, 0); self.set_view(if self.view == View::Settings { View::List } else { View::Settings }); }
            Act::Back => { self.set_view(View::List); self.refresh(); }
            Act::Pause => { self.paused = !self.paused; self.say(if self.paused { "Paused. New copies are not saved" } else { "Saving new copies again" }); }
            Act::Pin => { self.pinned = !self.pinned; self.say(if self.pinned { "Pinned. The window stays open" } else { "Unpinned" }); }
            Act::Item(i) => { if let Some(Pop::Menu { items, .. }) = &self.pop { if let Some(it) = items.get(i) { let a = it.act.clone(); self.run(a); } } }
            Act::Ctl(r, c) => { self.ssel = (r, c); if let Some(a) = self.srows().get(r).and_then(|s| s.ctl.get(c)).map(|c| c.act.clone()) { self.mouse_anchor(); self.run(a); } }
            Act::Paste => self.use_clip(false, true),
            Act::PastePlain => self.use_clip(true, true),
            Act::Copy => self.use_clip(false, false),
            Act::ToggleStar => {
                let ids = self.targets();
                let r = self.store.each(&ids, "UPDATE clips SET starred=1-starred WHERE id=?1");
                self.ok(r); self.refresh();
                if let Some(r) = self.rows.get(self.sel) { self.announce(if r.starred { "Starred" } else { "Star removed" }); }
            }
            Act::EditTags => self.tag_menu(),
            Act::SetTag(t) => {
                if let Some(Pop::Menu { items, .. }) = &self.pop {
                    let on = !items.iter().any(|i| i.act == Act::SetTag(t) && i.on == Some(true));
                    for id in self.targets() { let r = self.store.set_tag(id, t, on); self.ok(r); }
                    self.refresh();
                    self.tag_menu();
                }
            }
            Act::NewTag => self.ask("New tag", "One word, for example invoices", "", Act::NewTag),
            Act::AddTag => self.ask("New tag", "One word, for example invoices", "", Act::AddTag),
            Act::TagRow(i) => { self.select(i); self.checked.clear(); self.tag_menu(); }
            Act::ManageTags => { self.run(Act::Settings); self.run(Act::Tab(2)); }
            Act::Note => { if let Some(r) = self.rows.get(self.sel) { let n = r.note.clone(); self.ask("Note", "Searchable, and keeps the clip from automatic cleanup", &n, Act::Note); } }
            Act::RenameTag(t) => { if let Some(x) = self.tags.iter().find(|x| x.0 == t) { let n = x.1.clone(); self.ask("Rename tag", "One word", &n, Act::RenameTag(t)); } }
            Act::Ok => self.answer(),
            Act::Preview => { self.set_view(View::Preview); self.load_preview(); }
            Act::Transform => {
                let Some(id) = self.rows.get(self.sel).filter(|r| r.kind == Kind::Text).map(|r| r.id) else { return };
                let r = self.store.clip(id);
                let Some(c) = self.ok(r) else { return };
                let hide = self.rows.get(self.sel).is_some_and(|r| self.masked(r));
                let v = text::TRANSFORMS.iter().enumerate().filter_map(|(i, n)| text::transform(i, &c.text).map(|t| item('\u{e8ac}', *n, &if hide { String::new() } else { text::excerpt(&t, None).chars().take(22).collect::<String>() }, Act::Tr(i)))).collect();
                let at = from.unwrap_or(self.at_row()); self.menu("Transform", at, v);
            }
            Act::Tr(i) => { if let Some(id) = self.rows.get(self.sel).map(|r| r.id) { if let Some(t) = self.store.clip(id).ok().and_then(|c| text::transform(i, &c.text)) { let r = self.add_text(t, false); if self.ok(r).is_some() { self.say("Saved as a new clip. Press Enter to paste it"); } } } }
            Act::OpenLink => { if let Some(id) = self.rows.get(self.sel).map(|r| r.id) { if let Ok(c) = self.store.clip(id) { if text::detect(&c.text) == text::Kind::Url { self.fx.push(Fx::Open(c.text.trim().into())); } } } }
            Act::OpenImage => {
                let Some(id) = self.rows.get(self.sel).map(|r| r.id) else { return };
                let p = std::env::temp_dir().join("quiet-copy-preview.png");
                let r = self.store.clip(id).and_then(|c| std::fs::write(&p, c.image.unwrap_or_default()).map_err(crate::store::e));
                if self.ok(r).is_some() { self.fx.push(Fx::Open(p.to_string_lossy().into())); }
            }
            Act::ShowFile => { if let Some(id) = self.rows.get(self.sel).map(|r| r.id) { if let Some(f) = self.store.clip(id).ok().and_then(|c| c.text.lines().next().map(String::from)) { self.fx.push(Fx::Reveal(f)); } } }
            Act::Ocr => {
                let Some(id) = self.rows.get(self.sel).map(|r| r.id) else { return };
                self.say("Reading the text in this image…");
                self.job(move |s| Ok(Done { text: Some(crate::sys::ocr(&s.clip(id)?.image.unwrap_or_default())?), toast: "Text extracted and saved as a new clip".into(), ..Default::default() }));
            }
            Act::Exclude(n) => { if !self.set.excluded.contains(&n) { self.set.excluded.push(n.clone()); } self.save(); self.say(format!("New clips from {n} are no longer saved")); }
            Act::Include(n) => { self.set.excluded.retain(|x| *x != n); self.save(); }
            Act::Delete => { let t = self.targets(); self.delete(t); }
            Act::Undo => { let ids = std::mem::take(&mut self.undo); if !ids.is_empty() { let r = self.store.each(&ids, "UPDATE clips SET deleted=NULL WHERE id=?1"); self.ok(r); self.toast = None; self.refresh(); } }
            Act::MergeMenu => { let v = [("New lines", "\r\n"), ("Commas", ", "), ("Spaces", " "), ("Tabs", "\t"), ("Nothing", "")].map(|(n, s)| item('\u{e77f}', n, "", Act::Merge(s))).into(); let f = self.foot(); self.menu("Join with", (f.x, f.y - 240.0), v); }
            Act::Merge(sep) => {
                let t: Vec<String> = self.checked.clone().iter().filter_map(|i| self.store.clip(*i).ok()).filter(|c| c.kind != Kind::Image).map(|c| c.text).collect();
                if t.is_empty() { return self.say("Images cannot be joined"); }
                self.checked.clear();
                self.put(&Clip { text: t.join(sep), ..Default::default() }, true, true);
            }
            Act::Uncheck => self.checked.clear(),
            Act::Reveal => { if let Some(r) = self.rows.get(self.sel) { let id = r.id; if !self.reveal.remove(&id) { self.reveal.insert(id); } if let Some(p) = &mut self.pv { p.lay = None; } } }
            Act::Zoom => { if let Some(p) = &mut self.pv { p.zoom = if p.zoom.is_some() { None } else { Some(1.0) }; p.pan = (0.0, 0.0); } }
            Act::ThemeMenu => { let t = self.set.theme; self.menu("Theme", here, vec![radio("Same as Windows", t == 0, Act::Theme(0)), radio("Porcelain (light)", t == 1, Act::Theme(1)), radio("Midnight (dark)", t == 2, Act::Theme(2))]); }
            Act::Theme(t) => { self.set.theme = t; self.save(); self.retheme(); }
            Act::LimitMenu => { let l = self.set.limit; self.menu("Keep", here, LIMITS.iter().map(|&n| radio(limit_name(n), l == n, Act::Limit(n))).chain([radio("Another number…", !LIMITS.contains(&l), Act::LimitAsk)]).collect()); }
            Act::LimitAsk => { let l = self.set.limit; self.ask("History size", "The number of clips to keep, from 1 to 1,000,000", &if l == 0 { String::new() } else { l.to_string() }, Act::LimitAsk); }
            Act::Limit(n) => match self.store.over(n) {
                Ok(0) => self.run(Act::LimitNow(n)),
                Ok(gone) => self.menu(&format!("Delete {gone} older clip{}?", if gone == 1 { "" } else { "s" }), here, vec![item('\u{e74d}', format!("Delete, and keep {}", limit_name(n)), "", Act::LimitNow(n)), item('\u{e711}', "Cancel", "", Act::Close)]),
                Err(x) => self.say(x),
            },
            Act::LimitNow(n) => { self.set.limit = n; self.save(); self.upkeep(); self.refresh(); }
            Act::SecretMenu => { let l = self.set.secret_hours; self.menu("Delete passwords", here, [0, 1, 24, 168].map(|n| radio(secret_name(n), l == n, Act::SecretHours(n))).into()); }
            Act::SecretHours(n) => { self.set.secret_hours = n; self.save(); self.upkeep(); self.refresh(); }
            Act::Toggle(o) => {
                let s = &mut self.set;
                match o {
                    Opt::Autostart => { let r = crate::sys::set_autostart(!self.autostart); self.ok(r); self.autostart = crate::sys::autostart(); }
                    Opt::CopyOnly => s.copy_only = !s.copy_only, Opt::Plain => s.plain = !s.plain, Opt::Follow => s.follow = !s.follow, Opt::Mask => s.mask = !s.mask,
                    Opt::KeepFilter => s.keep_filter = !s.keep_filter, Opt::AutoBackup => s.auto_backup = !s.auto_backup,
                }
                self.save();
            }
            Act::Capture => { self.pop = Some(Pop::Capture); self.e_pop = Ease { v: 0.0, to: 1.0 }; self.announce("Press the new shortcut"); }
            Act::ColorTag(t) => { let r = self.store.each(&[t], "UPDATE tags SET color=(color+1)%8 WHERE id=?1"); self.ok(r); self.refresh(); }
            Act::DropTag(t) => match self.tags.iter().find(|x| x.0 == t) {
                Some(x) if x.3 > 0 => { let q = format!("Remove “{}” from {} clip{}?", x.1, x.3, if x.3 == 1 { "" } else { "s" }); self.menu(&q, here, vec![item('\u{e74d}', "Remove tag, keep the clips", "", Act::DropTagNow(t)), item('\u{e711}', "Cancel", "", Act::Close)]); }
                _ => self.run(Act::DropTagNow(t)),
            },
            Act::DropTagNow(t) => { let r = self.store.each(&[t], "DELETE FROM tags WHERE id=?1"); self.ok(r); if self.tag == Some(t) { self.tag = None; } self.refresh(); }
            Act::ExportJson => self.fx.push(Fx::Dialog(File::Json)),
            Act::ExportCsv => self.fx.push(Fx::Dialog(File::Csv)),
            Act::Backup => self.fx.push(Fx::Dialog(File::Backup)),
            Act::Restore => self.fx.push(Fx::Dialog(File::Restore)),
            Act::ImportFile => self.fx.push(Fx::Dialog(File::Import)),
            Act::ImportMenu => {
                let v = crate::port::APPS.iter().enumerate().map(|(i, (n, h))| {
                    let hint = if h.is_empty() { if crate::port::find(i).is_some() { "Found" } else if i == 1 { "Not found" } else { "Choose file" } } else { h };
                    item(['\u{e81c}', '\u{e77f}', '\u{e77f}', '\u{e77f}', '\u{e8b7}', '\u{e8a5}'][i], *n, hint, Act::ImportFrom(i))
                }).collect();
                self.menu("Import from", here, v);
            }
            Act::ImportFrom(i) => match (i, crate::port::find(i)) {
                (0, _) => { self.say("Importing from Windows…"); self.job(|s| Ok(Done { toast: crate::port::windows(s)?.text(), settings: true, ..Default::default() })); }
                (4, _) => self.fx.push(Fx::Dialog(File::Folder)),
                (_, Some(p)) => { self.say(format!("Importing from {}…", crate::port::APPS[i].0)); self.job(move |s| Ok(Done { toast: if i == 1 { crate::port::copyq(s, &p)? } else { crate::port::import(s, &p)? }.text(), settings: true, ..Default::default() })); }
                (1, None) => self.say("CopyQ was not found. Start it, then try again"),
                _ => self.fx.push(Fx::Dialog(File::Import)),
            },
            Act::ChangeFolder => self.fx.push(Fx::Dialog(File::Data)),
            Act::UseFolder(p) => self.use_folder(p),
            Act::OpenFolder => { let d = self.store.dir.to_string_lossy().into_owned(); self.fx.push(Fx::Open(d)); }
            Act::Profile => self.fx.push(Fx::Open(PROFILE.into())),
            Act::ClearMenu => self.menu("Delete the history?", here, vec![item('\u{e74d}', "Delete, but keep starred, tagged and noted", "", Act::ClearAll), item('\u{e711}', "Cancel", "", Act::Close)]),
            Act::ClearAll => {
                let ids: Res<Vec<i64>> = (|| { let mut q = self.store.db.prepare("SELECT id FROM clips WHERE deleted IS NULL AND starred=0 AND note='' AND id NOT IN(SELECT clip FROM clip_tags)")?; let v: Result<Vec<i64>, _> = q.query_map([], |r| r.get(0))?.collect(); v })().map_err(|x: rusqlite::Error| x.to_string());
                if let Some(v) = self.ok(ids) { if v.is_empty() { self.say("Nothing to delete"); } else { self.delete(v); } }
            }
        }
        self.aim();
        self.dirty();
    }
    /// Menus opened from a settings button by keyboard appear next to that button.
    fn mouse_anchor(&mut self) { let l = self.list(); self.mouse = (l.right() - 332.0, l.y + 8.0 + self.lead() + (self.ssel.0 as f32 + 0.8) * SROW - self.scroll.v); }

    fn answer(&mut self) {
        let Some(Pop::Prompt { f, then, .. }) = self.pop.take() else { return };
        if matches!(then, Act::LimitAsk) {
            return match f.s.replace([' ', '\u{a0}', '\u{202f}', ','], "").parse() {
                Ok(n @ 1..=1_000_000) => self.run(Act::Limit(n)),
                _ => { self.ask("History size", "The number of clips to keep, from 1 to 1,000,000", &f.s, then); self.say("Write a number from 1 to 1,000,000"); }
            };
        }
        let r = match then {
            Act::NewClip => if f.s.trim().is_empty() { Ok(()) } else { self.add_text(f.s, true) },
            Act::AddTag => self.store.tag_id(&f.s, None).map(drop),
            Act::NewTag => self.store.tag_id(&f.s, None).and_then(|t| self.targets().iter().try_for_each(|c| self.store.set_tag(*c, t, true))),
            Act::Note => match self.rows.get(self.sel) { Some(r) => self.store.set_note(r.id, &f.s), None => Ok(()) },
            Act::RenameTag(t) => {
                let n = f.s.split_whitespace().collect::<Vec<_>>().join("-");
                if n.is_empty() { Err("A tag needs a name".into()) } else { self.store.db.execute("UPDATE tags SET name=?1,key=?2 WHERE id=?3", rusqlite::params![n, n.to_lowercase(), t]).map(drop).map_err(|_| "Another tag already has this name".into()) }
            }
            _ => Ok(()),
        };
        self.ok(r);
        self.refresh();
        if let Some(p) = &mut self.pv { p.id = 0; }
        if self.view == View::Preview { self.load_preview(); }
    }

    // ------------------------------------------------------------ keyboard

    pub fn typed(&mut self, u: u16) {
        let c = match (u, self.high.take()) {
            (0xd800..=0xdbff, _) => { self.high = Some(u); return; }
            (0xdc00..=0xdfff, Some(h)) => char::decode_utf16([h, u]).next().and_then(|r| r.ok()),
            _ => char::from_u32(u as u32),
        };
        let Some(c) = c.filter(|c| !c.is_control()) else { return };
        match &mut self.pop {
            Some(Pop::Prompt { f, .. }) => f.insert(c.encode_utf8(&mut [0; 4])),
            Some(Pop::Menu { items, sel, .. }) => {
                let k = text::fold_str(&c.to_string());
                if let Some(i) = (1..=items.len()).map(|d| (*sel + d) % items.len()).find(|i| text::fold_str(&items[*i].label).starts_with(&k)) { *sel = i; }
            }
            Some(Pop::Capture) => {}
            None => match self.view {
                View::Preview if c == ' ' => return self.run(Act::Back),
                View::List if c == ' ' && (self.search.s.is_empty() || self.in_list) => { if !self.rows.is_empty() { self.run(Act::Preview); } return; }
                View::List => { self.search.insert(c.encode_utf8(&mut [0; 4])); self.searched(); }
                _ => {}
            },
        }
        self.dirty();
    }
    fn searched(&mut self) { self.in_list = false; self.sel = 0; self.scroll.set(0.0); self.refresh(); self.announce(&format!("{} results", self.rows.len())); }

    pub fn escape(&mut self) {
        if self.pop.is_some() { self.pop = None; }
        else if self.view != View::List { return self.run(Act::Back); }
        else if !self.checked.is_empty() { self.checked.clear(); }
        else if !self.search.s.is_empty() { return self.run(Act::Clear); }
        else if self.app.is_some() || self.tag.is_some() { self.app = None; self.tag = None; self.refresh(); }
        else { self.fx.push(Fx::Hide); }
        self.dirty();
    }

    pub fn key(&mut self, vk: u16) -> bool {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift, alt, win) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU), down(VK_LWIN) || down(VK_RWIN));
        self.press(VIRTUAL_KEY(vk), ctrl, shift, alt, win)
    }
    pub fn press(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool, win: bool) -> bool {
        self.dirty();
        if matches!(self.pop, Some(Pop::Capture)) {
            if vk == VK_ESCAPE { self.pop = None; return true; }
            if [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].contains(&vk) { return true; }
            let m = ctrl as u32 * MOD_CONTROL.0 | shift as u32 * MOD_SHIFT.0 | alt as u32 * MOD_ALT.0 | win as u32 * MOD_WIN.0;
            if m & !MOD_SHIFT.0 == 0 && !(VK_F1.0..=VK_F24.0).contains(&vk.0) { return true; } // a plain letter would block typing everywhere
            self.pop = None;
            let old = self.set.hotkey;
            self.set.hotkey = (m, vk.0 as u32);
            if self.bind() { self.save(); self.say(format!("The shortcut is now {}", self.hotkey)); } else { self.set.hotkey = old; self.bind(); self.say("Another program already uses that shortcut"); }
            return true;
        }
        if vk == VK_ESCAPE { self.escape(); return true; }
        match &mut self.pop {
            Some(Pop::Menu { items, sel, .. }) => {
                let n = items.len();
                match vk { VK_DOWN => *sel = (*sel + 1) % n, VK_UP => *sel = (*sel + n - 1) % n, VK_HOME => *sel = 0, VK_END => *sel = n - 1, VK_RETURN => { let i = *sel; self.run(Act::Item(i)); return true; } _ => return false }
                let t = format!("{}{}", items[*sel].label, match items[*sel].on { Some(true) => ", on", _ => "" });
                self.show_item();
                self.announce(&t);
                return true;
            }
            Some(Pop::Prompt { f, .. }) => {
                if vk == VK_RETURN { self.answer(); return true; }
                if vk == VK_V && ctrl { if let Some((c, _)) = crate::sys::read_clipboard(self.hwnd, &[]) { let line = text::excerpt(&c.text, None); f.insert(&line); } return true; }
                return f.key(vk, ctrl);
            }
            _ => {}
        }
        if alt && !ctrl {
            let a = match vk { VK_S => Act::ToggleStar, VK_G => Act::EditTags, VK_N => Act::Note, VK_T => Act::Transform, VK_P => Act::Pin, VK_F => Act::Toggle(Opt::Follow), VK_DELETE => Act::Delete, _ => return false };
            if matches!(self.view, View::Settings | View::Help) { return true; }
            self.run(a);
            return true;
        }
        if vk == VK_F1 { self.run(Act::Help); return true; }
        if vk == VK_OEM_COMMA && ctrl { self.run(Act::Settings); return true; }
        if matches!(self.view, View::Settings | View::Help) { return self.settings_key(vk, shift); }
        let page = ((self.list().h / ROW) as usize).max(1);
        match vk {
            VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR => {
                self.in_list = true;
                let i = match vk { VK_DOWN => self.sel + 1, VK_UP => self.sel.saturating_sub(1), VK_NEXT => self.sel + page, _ => self.sel.saturating_sub(page) };
                self.select(i);
                if shift { if let Some(r) = self.rows.get(self.sel) { if !self.checked.contains(&r.id) { self.checked.push(r.id); } } }
            }
            VK_RETURN => self.run(if shift { Act::PastePlain } else { Act::Paste }),
            VK_TAB => { self.in_list = !self.in_list; }
            VK_C if ctrl => self.run(Act::Copy),
            VK_Z if ctrl => self.run(Act::Undo),
            VK_G if ctrl => self.run(Act::TagsMenu),
            VK_E if ctrl => self.run(Act::AppsMenu),
            VK_N if ctrl => self.run(Act::NewClip),
            VK_V if ctrl => { if let Some((c, _)) = crate::sys::read_clipboard(self.hwnd, &[]) { let l = text::excerpt(&c.text, None); self.search.insert(&l); self.searched(); } }
            VIRTUAL_KEY(0x31..=0x39) if ctrl => { let i = (vk.0 - VK_1.0) as usize; if i < self.rows.len() { self.checked.clear(); self.sel = i; self.run(Act::Paste); } }
            VK_LEFT | VK_RIGHT if self.search.s.is_empty() || self.in_list => { let i = self.set.filter as usize; self.run(Act::Tab(if vk == VK_RIGHT { (i + 1) % 7 } else { (i + 6) % 7 })); }
            VK_APPS => { let at = self.at_row(); self.context(at); }
            VK_F10 if shift => { let at = self.at_row(); self.context(at); }
            _ if self.view == View::List => { let old = self.search.s.clone(); if !self.search.key(vk, ctrl) { return false; } if old != self.search.s { self.searched(); } }
            _ => return false,
        }
        true
    }
    fn settings_key(&mut self, vk: VIRTUAL_KEY, shift: bool) -> bool {
        if vk == VK_TAB { let i = self.tab_index(); self.run(Act::Tab((i + if shift { 5 } else { 1 }) % 6)); return true; }
        if self.view == View::Help {
            match vk { VK_DOWN => self.scroll.to += 32.0, VK_UP => self.scroll.to -= 32.0, _ => return false }
            self.aim();
            return true;
        }
        let rows = self.srows();
        let n = rows.len().max(1);
        let (mut r, mut c) = self.ssel;
        match vk {
            VK_DOWN => { r = (r + 1).min(n - 1); c = 0; }
            VK_UP => { r = r.saturating_sub(1); c = 0; }
            VK_RIGHT => c = (c + 1).min(rows.get(r).map_or(0, |s| s.ctl.len().saturating_sub(1))),
            VK_LEFT => c = c.saturating_sub(1),
            VK_RETURN | VK_SPACE => { self.run(Act::Ctl(r, c)); self.speak_setting(); return true; }
            _ => return false,
        }
        self.ssel = (r, c);
        let (y, h) = (if r == 0 { 0.0 } else { self.lead() + r as f32 * SROW }, self.list().h);
        let y = if r == 0 && self.lead() + SROW + 16.0 > h { self.lead() } else { y };
        self.scroll.to = self.scroll.to.clamp((y + SROW + 16.0 - h).max(0.0), y.max((y + SROW + 16.0 - h).max(0.0)));
        self.aim();
        self.speak_setting();
        true
    }
    fn speak_setting(&self) { if let Some(s) = self.srows().get(self.ssel.0) { let c = s.ctl.get(self.ssel.1); self.announce(&format!("{}, {}, {}", s.title, s.note, c.map_or(String::new(), |c| match c.on { Some(true) => "on".into(), Some(false) => "off".into(), None => c.label.clone() }))); } }

    /// Registers the global shortcut. The default is Ctrl and the key left of 1, on any keyboard layout.
    pub fn bind(&mut self) -> bool {
        // The key left of 1 has another code in each keyboard layout, so all installed layouts are registered.
        let mut left: Vec<u32> = Vec::new();
        unsafe {
            let mut all = [HKL::default(); 32];
            all[0] = GetKeyboardLayout(0);
            let n = 1 + GetKeyboardLayoutList(Some(&mut all[1..])) as usize;
            for h in &all[..n] { let k = MapVirtualKeyExW(0x29, MAPVK_VSC_TO_VK, Some(*h)); if k != 0 && !left.contains(&k) { left.push(k); } }
        }
        let tries = if self.set.hotkey.1 != 0 { vec![(self.set.hotkey.0, vec![self.set.hotkey.1])] } else { vec![(MOD_CONTROL.0, left.clone()), (MOD_CONTROL.0 | MOD_SHIFT.0, left), (MOD_CONTROL.0 | MOD_ALT.0, vec![VK_V.0 as u32])] };
        for (m, keys) in tries {
            unsafe {
                for i in 1..=32 { let _ = UnregisterHotKey(Some(self.hwnd), i); }
                if !keys.is_empty() && keys.iter().zip(1..).all(|(k, i)| RegisterHotKey(Some(self.hwnd), i, HOT_KEY_MODIFIERS(m) | MOD_NOREPEAT, *k).is_ok()) { self.hotkey = key_name(m, keys[0]); return true; }
            }
        }
        unsafe { for i in 1..=32 { let _ = UnregisterHotKey(Some(self.hwnd), i); } }
        self.hotkey = "not set".into();
        false
    }

    // ------------------------------------------------------------ mouse

    fn hit(&self, x: f32, y: f32) -> Option<Act> { self.hits.borrow().iter().rev().find(|h| h.0.has(x, y)).map(|h| h.1.clone()) }
    pub fn moved(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if let Some(g) = self.grab { return self.drag_bar(y - g); }
        if let (Some(d), Some(p)) = (self.drag, &mut self.pv) { p.pan = (p.pan.0 + x - d.0, p.pan.1 + y - d.1); self.drag = Some((x, y)); return self.dirty(); }
        let hot = self.hits.borrow().iter().rev().find(|h| h.0.has(x, y)).map(|h| h.0);
        if hot != self.hot { self.hot = hot; self.dirty(); } // repaint only when something else is under the pointer
    }
    pub fn left(&mut self) { self.mouse = (-1.0, -1.0); self.hot = None; self.dirty(); }
    pub fn release_drag(&mut self) { self.drag = None; if self.grab.take().is_some() { self.dirty(); } }
    pub fn click(&mut self, x: f32, y: f32, right: bool) -> bool {
        self.mouse = (x, y);
        if right && self.pop.is_none() {
            let tag = self.nav().into_iter().find(|n| n.dot.is_some() && n.r.has(x, y)).and_then(|n| self.tags.iter().find(|t| t.1 == n.name).map(|t| t.0));
            if let Some(t) = tag { self.tag_options(t, (x, y)); return false; }
        }
        let (ctrl, shift) = unsafe { (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_SHIFT.0 as i32) < 0) };
        match self.hit(x, y) {
            Some(Act::Row(i)) if right => { self.sel = i; if !self.rows.get(i).is_some_and(|r| self.checked.contains(&r.id)) { self.checked.clear(); } self.select(i); self.context((x, y)); }
            Some(Act::Row(i)) if ctrl => { self.select(i); if let Some(r) = self.rows.get(i) { let id = r.id; if let Some(p) = self.checked.iter().position(|c| *c == id) { self.checked.remove(p); } else { self.checked.push(id); } } }
            Some(Act::Row(i)) if shift => { let (a, b) = (self.sel.min(i), self.sel.max(i)); for r in &self.rows[a..=b] { if !self.checked.contains(&r.id) { self.checked.push(r.id); } } self.select(i); }
            Some(Act::Row(i)) => { self.checked.clear(); self.select(i); self.run(Act::Paste); }
            Some(Act::Ctl(r, c)) => { self.ssel = (r, c); if let Some(a) = self.srows().get(r).and_then(|s| s.ctl.get(c)).map(|c| c.act.clone()) { self.run(a); } }
            Some(Act::Scrollbar) => {
                if right { return false; }
                let Some((t, _)) = self.thumb() else { return false };
                // Holding the thumb keeps it under the pointer; pressing beside it brings it there.
                let g = if y >= t.y && y <= t.bottom() { y - t.y } else { t.h / 2.0 };
                self.grab = Some(g);
                self.drag_bar(y - g);
                return true;
            }
            Some(Act::Block) if self.view == View::Preview && self.pop.is_none() => { if right { let at = (x, y); self.context(at); } else if self.pv.as_ref().is_some_and(|p| p.zoom.is_some()) { self.drag = Some((x, y)); return true; } }
            Some(a) if !right => self.run(a),
            _ => {}
        }
        false
    }
    pub fn wheel(&mut self, d: f32, ctrl: bool) {
        if let Some(Pop::Menu { top, items, .. }) = &mut self.pop { let n = items.len() as f32 * ITEM + 52.0; *top = (*top - d * 72.0).clamp(0.0, (n - (self.size.1 - 2.0 * M)).max(0.0)); return self.dirty(); }
        if self.pop.is_some() { return; }
        let h = self.list().h - 104.0;
        if let (View::Preview, Some(p)) = (self.view, &mut self.pv) {
            if p.clip.kind == Kind::Image { if ctrl || p.zoom.is_some() { p.zoom = Some((p.zoom.unwrap_or(1.0) * 1.2f32.powf(d)).clamp(0.1, 8.0)); } }
            else if let Some(l) = &p.lay { p.scroll = (p.scroll - d * 72.0).clamp(0.0, (l.2 - h).max(0.0)); }
        } else { self.scroll.to -= d * 104.0; self.aim(); }
        self.dirty();
    }

    // ------------------------------------------------------------ drawing

    pub fn paint(&mut self, dc: HDC) {
        let t = crate::sys::ticks();
        let k = if crate::sys::motion() && self.last > 0 { 1.0 - (-((t - self.last).clamp(8, 40) as f32) / 62.0).exp() } else if crate::sys::motion() { 0.0 } else { 1.0 };
        self.last = t;
        let at = self.nav().iter().find(|n| n.act == Act::Tab(self.tab_index())).map_or(0.0, |n| n.r.y);
        self.e_nav.to = at;
        if self.e_nav.v == 0.0 { self.e_nav.v = at; }
        let mut moving = false;
        for a in [&mut self.scroll, &mut self.e_sel, &mut self.e_nav, &mut self.e_view, &mut self.e_pop] { moving |= a.step(k); }
        // The timer exists only while something moves.
        if moving != self.ticking { self.ticking = moving; unsafe { if moving { SetTimer(Some(self.hwnd), T_ANIM, 15, None); } else { let _ = KillTimer(Some(self.hwnd), T_ANIM); } } }
        if !moving { self.last = 0; }

        let b = self.pal.body;
        let panels = [Panel { r: self.rail(), radius: 20.0, body: b[1] }, Panel { r: self.top(), radius: 24.0, body: b[0] }, Panel { r: self.list(), radius: 20.0, body: b[1] }, Panel { r: self.foot(), radius: 20.0, body: b[0] }];
        let (w, h) = ((self.size.0 * self.gfx.s).round() as usize, (self.size.1 * self.gfx.s).round() as usize);
        if w < 8 || h < 8 { return; }
        if self.gfx.begin(w, h, &self.pal.look, &panels, self.pal.solid).is_err() { return self.dirty(); }
        self.prepare_preview();
        self.hits.borrow_mut().clear();
        self.tip.replace(None);
        self.live.set(self.pop.is_none());
        self.draw_top();
        self.draw_rail();
        let l = self.list();
        self.gfx.clip(l);
        match self.view { View::List => self.draw_list(l), View::Preview => self.draw_preview(l), View::Settings => self.draw_settings(l), View::Help => self.draw_help(l) }
        self.gfx.unclip();
        self.draw_foot();
        self.draw_toast();
        self.live.set(true);
        self.draw_pop();
        if self.gfx.end(dc).is_err() { self.icons.borrow_mut().clear(); self.thumbs.borrow_mut().clear(); if let Some(p) = &mut self.pv { p.img = None; } self.dirty(); }
    }
    fn on(&self, r: Rect) -> bool { self.live.get() && r.has(self.mouse.0, self.mouse.1) }
    fn add(&self, r: Rect, a: Act) { self.hits.borrow_mut().push((r, a)); }
    /// A round icon button. Its name shows in the footer while the pointer is on it.
    fn button(&self, r: Rect, g: char, on: bool, tip: &'static str, a: Act) {
        let hot = self.on(r);
        if on { self.pill(r, r.h / 2.0); } else if hot { self.gfx.fill(r, r.h / 2.0, self.pal.hover); }
        if hot { self.tip.replace(Some(tip)); }
        self.gfx.icon(g, r, if on { self.pal.sel_ink } else if hot { self.pal.accent } else { self.pal.ink2 });
        self.add(r, a);
    }
    /// The raised glass bead behind a selected control.
    fn pill(&self, r: Rect, q: f32) { self.gfx.fill(Rect::new(r.x, r.y + 1.5, r.w, r.h), q, [0.1, 0.22, 0.42, 0.13]); self.gfx.grad(r, q, self.pal.sel_a, self.pal.sel_b); self.gfx.stroke(r, q, self.pal.sel_edge, 1.0); }

    fn field(&self, f: &Field, r: Rect, hint: &str, focus: bool) {
        let g = &self.gfx;
        if f.s.is_empty() { g.text(hint, r, BODY, self.pal.ink2, Al::Left); }
        let at = g.width(&f.s[..f.at], BODY);
        let full = g.width(&f.s, BODY);
        let off = (at - r.w + 8.0).max(0.0);
        let rtl = text::is_rtl(&f.s);
        g.clip(Rect::new(r.x - 2.0, r.y, r.w + 4.0, r.h));
        if f.all { g.fill(Rect::new(if rtl { r.right() - full } else { r.x - off }, r.mid() - 11.0, full, 22.0), 4.0, [self.pal.accent[0], self.pal.accent[1], self.pal.accent[2], 0.25]); }
        if !f.s.is_empty() { if let Some(l) = g.layout(&f.s, BODY, if rtl { r.w } else { full + 20.0 }, r.h, Al::Left, 1) { g.draw(&l, r.x - off, r.y, self.pal.ink); } }
        if focus { g.fill(Rect::new(if rtl { r.right() - at - 1.0 } else { r.x - off + at }, r.mid() - 10.0, 2.0, 20.0), 1.0, self.pal.accent); }
        g.unclip();
    }
    /// Where an input method should open its candidate window, in layout units.
    pub fn caret(&self) -> (f32, f32) { let t = self.top(); (t.x + 48.0 + self.gfx.width(&self.search.s[..self.search.at], BODY).min(t.w - 140.0), t.y + 34.0) }

    fn draw_top(&self) {
        let (g, p, t) = (&self.gfx, &self.pal, self.top());
        self.add(t, Act::Focus);
        g.icon('\u{e721}', Rect::new(t.x + 12.0, t.y + 8.0, 32.0, 32.0), p.accent);
        let mut right = t.right() - 40.0;
        self.button(Rect::new(right, t.y + 8.0, 32.0, 32.0), '\u{e710}', false, "Write a new clip (Ctrl+N)", Act::NewClip);
        if !self.search.s.is_empty() {
            right -= 36.0;
            self.button(Rect::new(right, t.y + 8.0, 32.0, 32.0), '\u{e711}', false, "Clear the search", Act::Clear);
            let n = format!("{}", self.rows.len());
            right -= g.width(&n, SMALL) + 12.0;
            g.text(&n, Rect::new(right, t.y, 60.0, t.h), SMALL, p.ink2, Al::Left);
        }
        self.field(&self.search, Rect::new(t.x + 48.0, t.y, right - t.x - 60.0, t.h), "", self.pop.is_none() && !self.in_list && self.view == View::List);
    }

    fn tab_names(&self) -> &'static [&'static str] { match self.view { View::Settings | View::Help => &["General", "Privacy", "Tags", "Data", "About", "Shortcuts"], _ => &["All", "Starred", "Text", "Links", "Images", "Files", "Notes"] } }
    fn tab_index(&self) -> usize { match self.view { View::Settings => self.stab, View::Help => 5, _ => self.set.filter as usize } }

    /// Every line of the side panel and where it is.
    fn nav(&self) -> Vec<Nav> {
        let (r, wide) = (self.rail(), self.wide());
        let mut y = r.y + 48.0;
        let mut v: Vec<Nav> = vec![];
        let line = |r: Rect, icon: char, name: &str, act: Act| Nav { r, head: false, icon, name: name.into(), n: None, dot: None, app: None, on: false, act };
        let mut put = |h: f32, gap: f32| { let b = Rect::new(r.x + 8.0, y + gap, r.w - 16.0, h); y += h + gap; b };
        let head = |b: Rect, name: &str, act: Act| Nav { head: true, ..line(b, ' ', name, act) };
        let settings = matches!(self.view, View::Settings | View::Help);
        if settings { v.push(line(put(NAV, 0.0), '\u{e72b}', "Back to clips", Act::Back)); }
        if wide { v.push(head(put(24.0, if settings { 8.0 } else { 0.0 }), if settings { "SETTINGS" } else { "CLIPS" }, Act::Block)); }
        let icons = if settings { &['\u{e713}', '\u{e72e}', '\u{e8ec}', '\u{e8b7}', '\u{e946}', '\u{e765}'][..] } else { &['\u{e81c}', '\u{e734}', '\u{e8e4}', '\u{e71b}', '\u{e91b}', '\u{e8a5}', '\u{e70b}'][..] };
        for (i, name) in self.tab_names().iter().enumerate() {
            v.push(Nav { n: (!settings).then(|| self.counts[i]), on: i == self.tab_index(), ..line(put(NAV, 0.0), icons[i], name, Act::Tab(i)) });
        }
        if settings || !wide { return v; }
        // Tags and apps share the space that is left. What does not fit is one click away.
        let (nt, na) = (self.tags.len(), self.apps.len());
        let used = v.last().map_or(0.0, |n| n.r.bottom()) + 32.0 * (1 + (na > 0) as u8) as f32;
        let slots = ((r.bottom() - 48.0 - used) / NAV).max(0.0) as usize;
        let t = nt.min(slots - na.min(slots / 2));
        let shown = |n: usize, room: usize, on: Option<usize>| -> Vec<usize> {
            let k = if room < n { room.saturating_sub(1).max((room > 0 && on.is_some()) as usize) } else { n };
            let mut s: Vec<usize> = (0..k).collect();
            if let (Some(o), Some(l)) = (on.filter(|o| *o >= k), s.last_mut()) { *l = o; } // the active filter is always visible
            s
        };
        {
            v.push(head(put(24.0, 8.0), "TAGS", Act::TagsMenu));
            let s = shown(nt, t, self.tags.iter().position(|x| self.tag == Some(x.0)));
            let more = s.len() < t;
            for i in s {
                let x = &self.tags[i];
                let on = self.tag == Some(x.0);
                v.push(Nav { n: Some(x.3), dot: Some(TAG[x.2 as usize % 8]), on, ..line(put(NAV, 0.0), ' ', &x.1, Act::Tag((!on).then_some(x.0))) });
            }
            if more { v.push(line(put(NAV, 0.0), '\u{e712}', &format!("All {nt} tags"), Act::TagsMenu)); }
        }
        if na > 0 {
            let room = na.min(slots - t);
            v.push(head(put(24.0, 8.0), "APPS", Act::AppsMenu));
            let s = shown(na, room, self.apps.iter().position(|x| self.app.as_ref() == Some(&x.0)));
            let more = s.len() < room;
            for i in s {
                let x = &self.apps[i];
                let on = self.app.as_ref() == Some(&x.0);
                v.push(Nav { n: Some(x.1), app: Some(x.0.clone()), on, ..line(put(NAV, 0.0), ' ', &app_name(&x.0), Act::App((!on).then(|| x.0.clone()))) });
            }
            if more { v.push(line(put(NAV, 0.0), '\u{e712}', &format!("All {na} apps"), Act::AppsMenu)); }
        }
        v
    }
    /// The program's icon, drawn at any size.
    fn mark(&self, r: Rect) {
        let k = r.w / 240.0;
        let b = |x: f32, y: f32, w: f32, h: f32| Rect::new(r.x + x * k, r.y + y * k, w * k, h * k);
        let (blue, white) = (hex(0x2f6fdf, 1.0), [1.0; 4]);
        self.gfx.fill(r, 60.0 * k, blue);
        self.gfx.stroke(b(44.0, 40.0, 112.0, 128.0), 28.0 * k, white, 16.0 * k);
        self.gfx.fill(b(84.0, 72.0, 120.0, 136.0), 28.0 * k, blue);
        self.gfx.fill(b(92.0, 80.0, 104.0, 120.0), 20.0 * k, white);
    }
    /// The side panel: the name, what to show, and the controls of the program itself.
    fn draw_rail(&self) {
        let (g, p, r, wide) = (&self.gfx, &self.pal, self.rail(), self.wide());
        self.mark(Rect::new(r.x + 16.0, r.y + 12.0, 24.0, 24.0));
        if wide { g.text("Quiet Copy", Rect::new(r.x + 48.0, r.y + 12.0, r.w - 56.0, 24.0), BOLD, p.ink, Al::Left); }
        self.pill(Rect::new(r.x + 8.0, self.e_nav.v, r.w - 16.0, NAV), 10.0);
        for n in self.nav() {
            let b = n.r;
            let hot = self.on(b);
            if n.head {
                let menu = n.act != Act::Block;
                g.text(&n.name, Rect::new(b.x + 8.0, b.y, b.w - 40.0, b.h), CAPS, if menu && hot { p.accent } else { p.ink2 }, Al::Left);
                if menu { if hot { if n.act != Act::TagsMenu { g.icon('\u{e712}', Rect::new(b.right() - 28.0, b.y, 24.0, b.h), p.accent); } self.tip.replace(Some(if n.act == Act::TagsMenu { "All tags (Ctrl+G)" } else { "All apps (Ctrl+E)" })); }
                    let tags = n.act == Act::TagsMenu;
                    self.add(b, n.act);
                    if tags { self.button(Rect::new(b.right() - 28.0, b.y, 24.0, 24.0), '\u{e710}', false, "Add a tag", Act::AddTag); }
                }
                continue;
            }
            let main = matches!(n.act, Act::Tab(_));
            if n.on && !main { self.pill(b, 10.0); } else if hot && !n.on { g.fill(b, 10.0, p.hover); }
            let c = if n.on { p.sel_ink } else if hot { p.accent } else { p.ink2 };
            let ic = Rect::new(b.x + 8.0, b.y + 2.0, 24.0, 24.0);
            if let Some(d) = n.dot { g.fill(Rect::new(ic.x + 7.0, ic.mid() - 5.0, 10.0, 10.0), 5.0, hex(d, 1.0)); }
            else if let Some(a) = &n.app { self.app_icon(a, ic.inset(3.0)); }
            else { g.icon(n.icon, ic, c); }
            if !wide { if hot { if let Act::Tab(i) = n.act { self.tip.replace(Some(self.tab_names()[i])); } else { self.tip.replace(Some("Back to clips (Esc)")); } } self.add(b, n.act); continue; }
            let mut right = b.right() - 8.0;
            if let Some(k) = n.n { let t = k.to_string(); let w = g.width(&t, SMALL); right -= w; g.text(&t, Rect::new(right, b.y, w + 1.0, b.h), SMALL, c, Al::Left); right -= 8.0; }
            g.text(&n.name, Rect::new(b.x + 40.0, b.y, right - b.x - 40.0, b.h), if n.on { SMALL_B } else { SMALL }, if n.on { c } else { p.ink }, Al::Left);
            self.add(b, n.act);
        }
        let y = r.bottom() - 40.0;
        if !wide { return self.button(Rect::new(r.x + 12.0, y, 32.0, 32.0), '\u{e712}', self.paused || self.pinned || self.tag.is_some() || self.app.is_some(), "Tags, apps, pause, pin and settings", Act::More); }
        g.fill(Rect::new(r.x + 16.0, y - 8.0, r.w - 32.0, 1.0), 0.0, p.line);
        let tools = [(if self.paused { '\u{e768}' } else { '\u{e769}' }, self.paused, if self.paused { "Resume saving copies" } else { "Pause saving copies" }, Act::Pause), ('\u{e718}', self.pinned, "Keep the window open (Alt+P)", Act::Pin),
            ('\u{e765}', self.view == View::Help, "Keyboard shortcuts (F1)", Act::Help), ('\u{e713}', self.view == View::Settings, "Settings (Ctrl+,)", Act::Settings)];
        for (i, (icon, on, tip, act)) in tools.into_iter().enumerate() { self.button(Rect::new(r.x + 16.0 + i as f32 * 40.0, y, 32.0, 32.0), icon, on, tip, act); }
    }

    fn app_icon(&self, app: &str, r: Rect) {
        if !self.icons.borrow().contains_key(app) {
            let b = self.store.exe(app).and_then(|e| self.gfx.exe_icon(&e));
            self.icons.borrow_mut().insert(app.into(), b);
        }
        if let Some(Some(b)) = self.icons.borrow().get(app) { return self.gfx.image(b, r); }
        self.gfx.fill(r, 7.0, self.pal.hover);
        self.gfx.text(&app.chars().next().map_or("?".into(), |c| c.to_uppercase().to_string()), r, SMALL_B, self.pal.accent, Al::Center);
    }
    fn chip(&self, name: &str, color: u8, right: f32, mid: f32) -> f32 {
        let w = self.gfx.width(name, SMALL).min(96.0) + 26.0;
        let r = Rect::new(right - w, mid - 12.0, w, 24.0);
        self.gfx.fill(r, 12.0, self.pal.hover);
        self.gfx.fill(Rect::new(r.x + 8.0, mid - 4.0, 8.0, 8.0), 4.0, hex(TAG[color as usize % 8], 1.0));
        self.gfx.text(name, Rect::new(r.x + 20.0, r.y, w - 26.0, r.h), SMALL, self.pal.ink2, Al::Left);
        w + 6.0
    }

    fn draw_list(&self, l: Rect) {
        let (g, p) = (&self.gfx, &self.pal);
        self.add(l, Act::Block);
        if self.rows.is_empty() {
            let (a, b) = if let Some(x) = &self.err { ("This expression is not valid", x.lines().last().unwrap_or("").to_string()) }
                else if !self.search.s.is_empty() || self.app.is_some() || self.tag.is_some() || self.set.filter != Filter::All { ("Nothing matches", "Press Esc to clear the search and filters".into()) }
                else { ("Nothing copied yet", format!("Copy something, then press {} to find it here", self.hotkey)) };
            let y = l.mid() - 48.0;
            g.icon('\u{e77f}', Rect::new(l.x, y, l.w, 32.0), p.accent);
            g.text(a, Rect::new(l.x, y + 36.0, l.w, 28.0), TITLE, p.ink, Al::Center);
            return g.text(&b, Rect::new(l.x + 16.0, y + 64.0, l.w - 32.0, 24.0), SMALL, p.ink2, Al::Center);
        }
        let slide = (1.0 - self.e_view.v) * 10.0;
        let top = l.y - self.scroll.v + slide;
        let (words, regex) = self.needle();
        let q = Query::new(&words.split_whitespace().filter(|w| regex || !w.starts_with('#')).collect::<Vec<_>>().join(" "), regex).ok().filter(|_| !words.trim().is_empty());
        let sel = Rect::new(l.x + 8.0, top + self.e_sel.v + 2.0, l.w - 16.0, ROW - 4.0);
        self.pill(sel, 12.0);
        let from = self.lines.partition_point(|x| top + x.0 + x.1 < l.y);
        for (y, h, what) in self.lines[from..].iter().take_while(|x| top + x.0 < l.bottom()) {
            let r = Rect::new(l.x + 8.0, top + y, l.w - 16.0, *h);
            match what {
                Err(name) => g.text(&name.to_uppercase(), Rect::new(r.x + 12.0, r.y + 2.0, r.w - 24.0, r.h), CAPS, p.ink2, Al::Left),
                Ok(i) => self.draw_row(*i, r, l, q.as_ref()),
            }
        }
        self.bar();
    }
    /// What the scrollbar covers: its area, the height of the content and the position in it.
    fn scrolled(&self) -> (Rect, f32, f32) {
        let l = self.list();
        if self.view != View::Preview { return (l, self.content(), self.scroll.v); }
        let r = self.body();
        self.pv.as_ref().and_then(|p| Some((Rect::new(l.x, r.y, l.w, r.h), p.lay.as_ref()?.2, p.scroll))).unwrap_or((l, 0.0, 0.0))
    }
    /// The part to hold, and how far the content moves for each unit it moves. None when everything fits.
    fn thumb(&self) -> Option<(Rect, f32)> {
        let (l, content, at) = self.scrolled();
        if content <= l.h { return None; }
        let track = l.h - 32.0;
        let h = (track * l.h / content).max(36.0).min(track);
        let k = (content - l.h) / (track - h).max(1.0);
        Some((Rect::new(l.right() - 16.0, l.y + 16.0 + at / k, 16.0, h), k))
    }
    fn drag_bar(&mut self, top: f32) {
        let Some((_, k)) = self.thumb() else { return };
        let (l, content, _) = self.scrolled();
        let to = ((top - l.y - 16.0) * k).clamp(0.0, content - l.h);
        if self.view == View::Preview { if let Some(p) = &mut self.pv { p.scroll = to; } } else { self.scroll.set(to); }
        self.dirty();
    }
    fn bar(&self) {
        let Some((t, _)) = self.thumb() else { return };
        let l = self.scrolled().0;
        let held = self.grab.is_some();
        let zone = Rect::new(t.x, l.y + 8.0, t.w, l.h - 16.0);
        let w = if held || self.on(zone) { 8.0 } else { 4.0 };
        self.gfx.fill(Rect::new(l.right() - 4.0 - w, t.y, w, t.h), w / 2.0, [self.pal.accent[0], self.pal.accent[1], self.pal.accent[2], if held { 0.9 } else { 0.5 }]);
        self.add(zone, Act::Scrollbar);
    }
    fn draw_row(&self, i: usize, r: Rect, l: Rect, q: Option<&Query>) {
        let (g, p, row) = (&self.gfx, &self.pal, &self.rows[i]);
        let sel = i == self.sel;
        let vis = Rect::new(r.x, r.y.max(l.y), r.w, r.bottom().min(l.bottom()) - r.y.max(l.y));
        let hot = self.on(vis);
        if hot && !sel { g.fill(Rect::new(r.x, r.y + 2.0, r.w, r.h - 4.0), 12.0, p.hover); }
        self.add(vis, Act::Row(i));
        let ink = if sel { p.sel_ink } else { p.ink };
        let ink2 = if sel { p.sel_ink } else { p.ink2 };
        let mid = r.mid();
        let ic = Rect::new(r.x + 12.0, mid - 12.0, 24.0, 24.0);
        if !self.checked.is_empty() {
            let on = self.checked.contains(&row.id);
            if on { g.fill(ic.inset(2.0), 10.0, p.accent); g.icon('\u{e73e}', ic, p.sel_a); } else { g.stroke(ic.inset(2.0), 10.0, p.ink2, 1.5); }
        } else { self.app_icon(&row.app, ic); }
        // Right side, from the edge inwards: star, time or delete, colour, tags.
        let mut x = r.right() - 8.0 - 32.0;
        let star = Rect::new(x, mid - 16.0, 32.0, 32.0);
        if row.starred || hot || sel { g.icon(if row.starred { '\u{e735}' } else { '\u{e734}' }, star, if row.starred { p.star } else { ink2 }); if self.on(star) { self.tip.replace(Some("Star (Alt+S)")); } self.add(star, Act::Star(i)); }
        x -= 44.0;
        if hot { let d = Rect::new(x + 8.0, mid - 16.0, 32.0, 32.0); self.button(d, '\u{e74d}', false, "Delete (Alt+Del)", Act::Del(i)); }
        else { g.text(&ago(row.used, !self.search.s.is_empty()), Rect::new(x - 8.0, r.y, 48.0, r.h), SMALL, ink2, Al::Right); }
        let slot = Rect::new(x - 28.0, mid - 12.0, 24.0, 24.0);
        if let text::Kind::Color(c) = row.ty { g.fill(slot.inset(2.0), 6.0, hex(c, 1.0)); g.stroke(slot.inset(2.0), 6.0, p.line, 1.0); x -= 32.0; }
        let edge = x;
        if hot && row.tags.is_empty() { x -= 32.0; self.button(Rect::new(x, mid - 16.0, 32.0, 32.0), '\u{e8ec}', false, "Add tags (Alt+G)", Act::TagRow(i)); }
        if l.w >= 520.0 { for t in row.tags.iter().take(2) { x -= self.chip(&t.0, t.1, x - 4.0, mid); } if row.tags.len() > 2 { x -= 28.0; g.text(&format!("+{}", row.tags.len() - 2), Rect::new(x, r.y, 24.0, r.h), SMALL, ink2, Al::Center); } }
        else if !row.tags.is_empty() { x -= 14.0; g.fill(Rect::new(x, mid - 4.0, 8.0, 8.0), 4.0, hex(TAG[row.tags[0].1 as usize % 8], 1.0)); }
        if !row.tags.is_empty() {
            let b = Rect::new(x - 4.0, mid - 12.0, edge - x, 24.0);
            if self.on(b) { self.tip.replace(Some("Add or remove tags (Alt+G)")); }
            self.add(b, Act::TagRow(i));
        }
        // Left side: content, and under it what it is, where it came from and the note.
        let mut tx = r.x + 48.0;
        let masked = self.masked(row);
        if row.kind == Kind::Image {
            if !self.thumbs.borrow().contains_key(&row.id) { let b = self.store.thumb(row.id).and_then(|t| g.bitmap(&t, 88.0, 56.0)); self.thumbs.borrow_mut().insert(row.id, b); }
            if let Some(Some(b)) = self.thumbs.borrow().get(&row.id) {
                let (w, h) = g.image_size(b);
                let k = (64.0 / w).min(36.0 / h).min(1.0);
                let t = Rect::new(tx, mid - h * k / 2.0, w * k, h * k);
                g.image(b, t);
                g.stroke(t, 2.0, p.line, 1.0);
            }
            tx += 76.0;
        }
        let s = self.label(row);
        let marks = q.filter(|_| !masked && row.kind != Kind::Image).map(|q| q.marks(&s)).unwrap_or_default();
        let f = if matches!(row.ty, text::Kind::Code | text::Kind::Json | text::Kind::Color(_)) && !masked { CODE } else { BODY };
        let w = (x - tx - 8.0).max(20.0);
        g.marked(&s, Rect::new(tx, r.y + 7.0, w, 20.0), f, ink, p.accent, &marks);
        let mut mx = tx;
        let mut put = |s: &str, f: Font, c: Rgba, marks: &[(u32, u32)]| { let n = g.width(s, f).min(tx + w - mx); if n > 8.0 { g.marked(s, Rect::new(mx, r.y + 27.0, n + 1.0, 18.0), f, c, p.accent, marks); mx += n + 8.0; } };
        let kind = badge(row);
        put(kind, CAPS, if sel { p.sel_ink } else if kind == "TEXT" { p.ink2 } else { p.accent }, &[]);
        if !row.app.is_empty() { put(&app_name(&row.app), SMALL, ink2, &[]); }
        if !row.note.is_empty() { put("NOTE", CAPS, p.star, &[]); put(&row.note, SMALL, ink2, &q.map(|q| q.marks(&row.note)).unwrap_or_default()); }
    }

    fn body(&self) -> Rect { let l = self.list(); Rect::new(l.x + 24.0, l.y + 56.0, l.w - 48.0, (l.h - 56.0 - 48.0).max(0.0)) }
    fn prepare_preview(&mut self) {
        let b = self.body();
        let hidden = self.rows.get(self.sel).is_some_and(|r| self.masked(r));
        let Some(p) = &mut self.pv else { return };
        if p.clip.kind == Kind::Image {
            // shortcut: decoded at most 2,000 units wide, raise it if tiny details in huge screenshots matter
            if p.img.is_none() { p.img = p.clip.image.as_deref().and_then(|i| self.gfx.bitmap(i, 2000.0, 2000.0)); }
        } else if p.lay.as_ref().is_none_or(|l| l.1 != b.w) {
            // shortcut: the preview shows the first 60,000 characters, copying always uses the whole clip
            let mut s: String = if hidden { "••••••••••••".into() } else { p.clip.text.chars().take(60_000).collect() };
            if !hidden && s.len() < p.clip.text.len() { s += "\n…"; }
            let f = if matches!(text::detect(&p.clip.text), text::Kind::Code | text::Kind::Json) { CODE } else { BODY };
            p.lay = self.gfx.layout(&s, f, b.w, 100_000.0, Al::Left, 0).map(|l| { let h = self.gfx.size(&l).1; (l, b.w, h) });
        }
    }
    fn draw_preview(&self, l: Rect) {
        let (g, pal) = (&self.gfx, &self.pal);
        self.add(l, Act::Block);
        let (Some(p), Some(row)) = (&self.pv, self.rows.get(self.sel)) else { return };
        self.app_icon(&row.app, Rect::new(l.x + 24.0, l.y + 16.0, 24.0, 24.0));
        let mut x = l.right() - 16.0;
        let mut b = |i: char, on: bool, tip: &'static str, a: Act| { x -= 32.0; self.button(Rect::new(x, l.y + 12.0, 32.0, 32.0), i, on, tip, a); x -= 4.0; };
        b('\u{e711}', false, "Close (Space)", Act::Back);
        b('\u{e74d}', false, "Delete (Alt+Del)", Act::Delete);
        b(if row.starred { '\u{e735}' } else { '\u{e734}' }, false, "Star (Alt+S)", Act::ToggleStar);
        b('\u{e8ec}', false, "Tags (Alt+G)", Act::EditTags);
        b('\u{e70f}', false, "Note (Alt+N)", Act::Note);
        b('\u{e8c8}', false, "Copy (Ctrl+C)", Act::Copy);
        if p.clip.kind == Kind::Image { b('\u{e71e}', p.zoom.is_some(), "Fit or actual size. The wheel zooms, dragging moves", Act::Zoom); }
        if row.secret && self.set.mask { b('\u{e7b3}', !self.masked(row), "Reveal or hide", Act::Reveal); }
        let n = p.clip.text.chars().count();
        let (w, s) = (p.clip.text.split_whitespace().count(), |n: usize| if n == 1 { "" } else { "s" });
        let info = match p.clip.kind { Kind::Image => format!("{} × {} · {}", p.clip.w, p.clip.h, bytes(p.clip.image.as_ref().map_or(0, |i| i.len()))), Kind::Files => { let f = p.clip.text.lines().count(); format!("{f} file{}", s(f)) }, Kind::Text => format!("{n} character{} · {w} word{}", s(n), s(w)) };
        let info = format!("{} · {info}", badge(row));
        let w = x - l.x - 60.0;
        g.text(&if row.app.is_empty() { "Clip".into() } else { app_name(&row.app) }, Rect::new(l.x + 58.0, l.y + 9.0, w, 20.0), BOLD, pal.ink, Al::Left);
        g.text(&info, Rect::new(l.x + 58.0, l.y + 28.0, w, 18.0), SMALL, pal.ink2, Al::Left);
        g.fill(Rect::new(l.x + 24.0, l.y + 55.0, l.w - 48.0, 1.0), 0.0, pal.line);
        let r = self.body();
        g.clip(r);
        if let Some(i) = &p.img {
            let (w, h) = g.image_size(i);
            let fit = (r.w / w).min((r.h - 16.0) / h).min(1.0);
            // "Actual size" is one image pixel per screen pixel, whatever the decoded size.
            let k = p.zoom.map_or(fit, |z| z * p.clip.w as f32 / g.s / w);
            let (dw, dh) = (w * k, h * k);
            g.image(i, Rect::new(r.x + (r.w - dw) / 2.0 + p.pan.0, r.y + 8.0 + (r.h - 16.0 - dh) / 2.0 + p.pan.1, dw, dh));
        } else if let Some((t, _, _)) = &p.lay { g.draw(t, r.x, r.y + 12.0 - p.scroll, pal.ink); }
        g.unclip();
        self.bar();
        // Note and tags
        let mid = l.bottom() - 24.0;
        let mut x = l.right() - 24.0;
        for t in &row.tags { if x > l.x + l.w * 0.5 { x -= self.chip(&t.0, t.1, x, mid); } }
        g.text(if row.note.is_empty() { &row.text[..0] } else { &row.note }, Rect::new(l.x + 24.0, mid - 12.0, (x - l.x - 32.0).max(0.0), 24.0), SMALL, pal.ink2, Al::Left);
        if row.note.is_empty() { let t = if p.clip.title.is_empty() { String::new() } else { format!("Window: {}", p.clip.title) }; g.text(&t, Rect::new(l.x + 24.0, mid - 12.0, (x - l.x - 32.0).max(0.0), 24.0), SMALL, pal.ink2, Al::Left); }
    }

    fn srows(&self) -> Vec<SRow> {
        let s = &self.set;
        let row = |t: &str, n: &str, ctl: Vec<Ctl>| SRow { title: t.into(), note: n.into(), ctl };
        let sw = |on: bool, o: Opt| vec![Ctl { label: String::new(), on: Some(on), act: Act::Toggle(o) }];
        let b = |l: &str, a: Act| Ctl { label: l.into(), on: None, act: a };
        match self.stab {
            0 => vec![
                row("Shortcut", "Opens and closes the window from any program", vec![b(&self.hotkey, Act::Capture)]),
                row("Start with Windows", "Runs in the notification area", sw(self.autostart, Opt::Autostart)),
                row("Theme", "Light and dark liquid glass", vec![b(["Same as Windows", "Porcelain", "Midnight"][s.theme.min(2) as usize], Act::ThemeMenu)]),
                row("Open near the pointer", "Otherwise it opens where you last left it", sw(s.follow, Opt::Follow)),
                row("Copy only", "Enter copies the clip and leaves pasting to you", sw(s.copy_only, Opt::CopyOnly)),
                row("Always paste plain text", "Leaves out fonts, colours and links", sw(s.plain, Opt::Plain)),
                row("Remember the filter", "Reopens on the last tab used", sw(s.keep_filter, Opt::KeepFilter)),
            ],
            1 => {
                let mut v = vec![
                    row("Hide passwords on screen", "Covers likely passwords, keys and card numbers", sw(s.mask, Opt::Mask)),
                    row("Delete passwords", "Removes them from the history after a while", vec![b(&secret_name(s.secret_hours), Act::SecretMenu)]),
                    row("Save new copies", "Pausing lasts until you resume or restart", vec![b(if self.paused { "Resume" } else { "Pause" }, Act::Pause)]),
                ];
                for x in &s.excluded { v.push(row(&app_name(x), "Clips from this app are not saved", vec![b("Allow again", Act::Include(x.clone()))])); }
                if s.excluded.is_empty() { v.push(row("Excluded apps", "None. Right-click a clip to exclude its app", vec![])); }
                v
            }
            2 => std::iter::once(row("New tag", "Then add it to a clip with Alt+G", vec![b("Add tag", Act::AddTag)])).chain(self.tags.iter().map(|t| row(&t.1, &format!("{} clip{}", t.3, if t.3 == 1 { "" } else { "s" }), vec![b("Colour", Act::ColorTag(t.0)), b("Rename", Act::RenameTag(t.0)), b("Remove", Act::DropTag(t.0))]))).collect(),
            3 => vec![
                row("Export", "JSON keeps everything. CSV leaves out images", vec![b("JSON", Act::ExportJson), b("CSV", Act::ExportCsv)]),
                row("Import from another app", "Copies its history and changes nothing there", vec![b("Choose app", Act::ImportMenu)]),
                row("Import a file", "JSON, CSV, plain text or a Quiet Copy backup", vec![b("Choose file", Act::ImportFile)]),
                row("Backup", "One file with clips, images, tags and settings", vec![b("Back up", Act::Backup), b("Restore", Act::Restore)]),
                row("Daily backup", "Keeps the last three in the data folder", sw(s.auto_backup, Opt::AutoBackup)),
                row("History size", "Starred, tagged and noted clips always stay", vec![b(&limit_name(s.limit), Act::LimitMenu)]),
                row("Data folder", &self.store.dir.to_string_lossy(), vec![b("Open", Act::OpenFolder), b("Change", Act::ChangeFolder)]),
                row("Delete history", "Not encrypted on this PC. Kept until you delete it", vec![b("Delete", Act::ClearMenu)]),
            ],
            _ => vec![
                row("Written in Rust", "One small native program. No browser runs inside it", vec![]),
                row("Made for Windows on ARM", "100% native ARM64, with no emulation", vec![]),
                row("Private", "No account, telemetry or internet connection", vec![]),
                row("Open source", "Apache License 2.0. Credits are in the NOTICE file", vec![]),
                row("Designer on GitHub", &PROFILE[8..], vec![b("Open GitHub", Act::Profile)]),
            ],
        }
    }
    /// The space above the rows. Only About has some, for the program's own description.
    fn lead(&self) -> f32 { if self.view == View::Settings && self.stab == 4 { if self.list().w < 560.0 { 192.0 } else { 152.0 } } else { 0.0 } }
    fn draw_about(&self, l: Rect) {
        let (g, p) = (&self.gfx, &self.pal);
        let y = l.y + 24.0 - self.scroll.v + (1.0 - self.e_view.v) * 10.0;
        self.mark(Rect::new(l.x + 24.0, y, 48.0, 48.0));
        g.text("Quiet Copy", Rect::new(l.x + 88.0, y, l.w - 112.0, 28.0), TITLE, p.ink, Al::Left);
        g.text(concat!("Version ", env!("CARGO_PKG_VERSION"), " · Built by Yamen Alshafai"), Rect::new(l.x + 88.0, y + 28.0, l.w - 112.0, 20.0), SMALL, p.ink2, Al::Left);
        if let Some(t) = g.layout("Quiet Copy remembers what you copy, so you can find it and paste it again. It keeps text, links, images and files in one searchable history, and lets you organise them with tags, notes and stars. Everything stays on your\u{a0}PC.", BODY, l.w - 48.0, 120.0, Al::Justify, 0) { g.draw(&t, l.x + 24.0, y + 64.0, p.ink); }
    }
    fn draw_settings(&self, l: Rect) {
        let (g, p) = (&self.gfx, &self.pal);
        self.add(l, Act::Block);
        let rows = self.srows();
        if self.stab == 4 { self.draw_about(l); }
        for (i, s) in rows.iter().enumerate() {
            let r = Rect::new(l.x + 8.0, l.y + 8.0 + self.lead() + i as f32 * SROW - self.scroll.v + (1.0 - self.e_view.v) * 10.0, l.w - 16.0, SROW);
            if r.bottom() < l.y || r.y > l.bottom() { continue; }
            if i == self.ssel.0 && !s.ctl.is_empty() { g.fill(r.inset(2.0), 12.0, p.hover); }
            if i + 1 < rows.len() { g.fill(Rect::new(r.x + 16.0, r.bottom() - 0.5, r.w - 32.0, 1.0), 0.0, p.line); }
            let mut x = r.right() - 16.0;
            for (c, t) in s.ctl.iter().enumerate().rev() {
                let focus = (i, c) == self.ssel;
                if let Some(on) = t.on {
                    x -= 48.0;
                    let b = Rect::new(x, r.mid() - 14.0, 48.0, 28.0);
                    if on { g.grad(b, 14.0, hex(0x5f9be8, 1.0), hex(0x245bac, 1.0)); } else { g.fill(b, 14.0, p.field); g.stroke(b, 14.0, p.ink2, 1.5); }
                    g.fill(Rect::new(if on { b.x + 23.0 } else { b.x + 5.0 }, b.y + if on { 3.0 } else { 5.0 }, if on { 22.0 } else { 18.0 }, if on { 22.0 } else { 18.0 }), 11.0, if on { [1.0; 4] } else { p.ink2 });
                    if focus { g.stroke(b.inset(-3.0), 17.0, p.accent, 1.5); }
                    self.add(b, Act::Ctl(i, c));
                } else {
                    let w = g.width(&t.label, SMALL_B).min(180.0) + 28.0;
                    x -= w;
                    let b = Rect::new(x, r.mid() - 16.0, w, 32.0);
                    self.pill(b, 16.0);
                    if self.on(b) { g.fill(b, 16.0, p.hover); }
                    if focus { g.stroke(b.inset(-3.0), 19.0, p.accent, 1.5); }
                    g.text(&t.label, b.inset(2.0), SMALL_B, p.sel_ink, Al::Center);
                    self.add(b, Act::Ctl(i, c));
                }
                x -= 8.0;
            }
            let mut tx = r.x + 16.0;
            if self.stab == 2 { if i == 0 { g.icon('\u{e710}', Rect::new(tx - 6.0, r.mid() - 12.0, 24.0, 24.0), p.ink2); } else { g.fill(Rect::new(tx, r.mid() - 6.0, 12.0, 12.0), 6.0, hex(TAG[self.tags[i - 1].2 as usize % 8], 1.0)); } tx += 24.0; }
            g.text(&s.title, Rect::new(tx, r.y + 11.0, x - tx - 8.0, 22.0), BOLD, p.ink, Al::Left);
            g.text(&s.note, Rect::new(tx, r.y + 33.0, x - tx - 8.0, 18.0), SMALL, p.ink2, Al::Left);
        }
        self.bar();
    }
    fn draw_help(&self, l: Rect) {
        let (g, p) = (&self.gfx, &self.pal);
        self.add(l, Act::Block);
        for (i, (k, t)) in HELP.iter().enumerate() {
            let y = l.y + 12.0 + i as f32 * 32.0 - self.scroll.v;
            if y + 32.0 < l.y || y > l.bottom() { continue; }
            let k = if i == 0 { self.hotkey.as_str() } else { k };
            let w = g.width(k, SMALL_B) + 20.0;
            let r = Rect::new(l.x + 24.0, y + 4.0, w, 24.0);
            g.fill(r, 8.0, p.hover);
            g.text(k, r, SMALL_B, p.accent, Al::Center);
            g.text(t, Rect::new(l.x + 208.0, y, l.w - 224.0, 32.0), BODY, p.ink, Al::Left);
        }
        self.bar();
    }

    fn draw_foot(&self) {
        let (g, p, f) = (&self.gfx, &self.pal, self.foot());
        let left = Rect::new(f.x + 16.0, f.y, f.w - 32.0, f.h);
        if let Some(t) = *self.tip.borrow() { return g.text(t, left, SMALL, p.ink, Al::Left); }
        if !self.checked.is_empty() {
            let mut x = f.x + 4.0;
            for (l, a) in [(format!("Paste {}", self.checked.len()), if self.checked.len() > 1 { Act::MergeMenu } else { Act::Paste }), ("Tags".into(), Act::EditTags), ("Delete".into(), Act::Delete), ("Cancel".into(), Act::Uncheck)] {
                let w = g.width(&l, SMALL_B) + 24.0;
                let r = Rect::new(x, f.y + 4.0, w, 32.0);
                if self.on(r) { g.fill(r, 16.0, p.hover); }
                g.text(&l, r, SMALL_B, if a == Act::Delete { p.danger } else { p.accent }, Al::Center);
                self.add(r, a);
                x += w;
            }
            return;
        }
        if self.paused { return g.text("Paused. New copies are not saved", left, SMALL_B, p.danger, Al::Left); }
        let hints: &[(&str, &str)] = match self.view {
            View::Settings => &[("↑↓", "Choose"), ("Enter", "Change"), ("Tab", "Next page"), ("Esc", "Back")],
            View::Help => &[("Esc", "Back")],
            View::Preview => &[("↑↓", "Next clip"), ("Enter", if self.set.copy_only { "Copy" } else { "Paste" }), ("Space", "Close")],
            View::List => &[("Enter", if self.set.copy_only { "Copy" } else { "Paste" }), ("Space", "Preview"), ("Shift+F10", "More"), ("Esc", if !self.search.s.is_empty() { "Clear search" } else if self.app.is_some() || self.tag.is_some() { "Clear filter" } else { "Close" })],
        };
        let mut hx = left.x;
        for (k, t) in hints {
            let (kw, tw) = (g.width(k, SMALL_B), g.width(t, SMALL));
            if hx + kw + tw + 8.0 > left.right() { break; }
            g.text(k, Rect::new(hx, f.y, kw + 1.0, f.h), SMALL_B, p.accent, Al::Left);
            g.text(t, Rect::new(hx + kw + 6.0, f.y, tw + 1.0, f.h), SMALL, p.ink2, Al::Left);
            hx += kw + tw + 22.0;
        }
    }
    fn draw_toast(&self) {
        let Some((t, undo)) = &self.toast else { return };
        let (g, p, l) = (&self.gfx, &self.pal, self.list());
        let u = if *undo { 72.0 } else { 0.0 };
        let w = (g.width(t, SMALL_B) + 40.0 + u).min(l.w - 32.0);
        let r = Rect::new(l.x + (l.w - w) / 2.0, l.bottom() - 56.0, w, 40.0);
        g.shadow(r, 20.0, 0.8);
        g.grad(r, 20.0, p.pop_a, p.pop_b);
        g.stroke(r, 20.0, p.rim, 1.0);
        self.add(r, Act::Block);
        g.text(t, Rect::new(r.x + 20.0, r.y, w - 40.0 - u, r.h), SMALL_B, p.ink, Al::Left);
        if *undo { let b = Rect::new(r.right() - 76.0, r.y + 4.0, 72.0, 32.0); self.pill(b, 16.0); g.text("Undo", b, SMALL_B, p.sel_ink, Al::Center); self.add(b, Act::Undo); }
    }

    fn menu_rect(&self, n: usize, at: (f32, f32)) -> Rect {
        let (w, h) = (312.0, (n as f32 * ITEM + 52.0).min(self.size.1 - 2.0 * M));
        Rect::new(at.0.clamp(M, (self.size.0 - M - w).max(M)), at.1.clamp(M, (self.size.1 - M - h).max(M)), w, h)
    }
    fn show_item(&mut self) {
        let h = self.size.1 - 2.0 * M - 52.0;
        if let Some(Pop::Menu { sel, top, items, .. }) = &mut self.pop {
            let y = *sel as f32 * ITEM;
            *top = top.min(y).max(y + ITEM - h).clamp(0.0, (items.len() as f32 * ITEM - h).max(0.0));
        }
    }
    fn panel(&self, r: Rect) { let g = &self.gfx; g.shadow(r, 20.0, 1.0); g.grad(r, 20.0, self.pal.pop_a, self.pal.pop_b); g.stroke(r, 20.0, self.pal.rim, 1.0); }
    fn draw_pop(&self) {
        let Some(pop) = &self.pop else { return };
        let (g, p) = (&self.gfx, &self.pal);
        let all = Rect::new(0.0, 0.0, self.size.0, self.size.1);
        g.fill(all, 0.0, [0.05, 0.1, 0.2, 0.1 * self.e_pop.v]);
        self.add(all, Act::Close);
        let rise = (1.0 - self.e_pop.v) * 8.0;
        match pop {
            Pop::Menu { title, items, sel, at, top } => {
                let mut r = self.menu_rect(items.len(), *at);
                r.y += rise;
                self.panel(r);
                self.add(r, Act::Block);
                g.text(title, Rect::new(r.x + 20.0, r.y + 10.0, r.w - 40.0, 28.0), SMALL_B, p.ink2, Al::Left);
                let c = Rect::new(r.x + 8.0, r.y + 40.0, r.w - 16.0, r.h - 52.0);
                g.clip(c);
                for (i, it) in items.iter().enumerate() {
                    let y = c.y + i as f32 * ITEM - top;
                    let b = Rect::new(c.x, y, c.w, ITEM);
                    if y + ITEM <= c.y || y >= c.bottom() { continue; }
                    let vis = Rect::new(b.x, y.max(c.y), b.w, (y + ITEM).min(c.bottom()) - y.max(c.y));
                    if i == *sel { self.pill(b.inset(1.0), 10.0); } else if self.on(vis) { g.fill(b.inset(1.0), 10.0, p.hover); }
                    let ink = if it.act == Act::Delete || it.act == Act::ClearAll { p.danger } else if i == *sel { p.sel_ink } else { p.ink };
                    let ic = Rect::new(b.x + 6.0, y, 32.0, ITEM);
                    if let Some(d) = it.dot { g.fill(Rect::new(b.x + 17.0, b.mid() - 5.0, 10.0, 10.0), 5.0, hex(d, 1.0)); } else if it.on.is_none() { g.icon(it.icon, ic, ink); }
                    let mut right = b.right() - 12.0;
                    if it.on == Some(true) { g.icon('\u{e73e}', Rect::new(right - 20.0, y, 20.0, ITEM), p.accent); right -= 28.0; }
                    let hw = g.width(&it.hint, SMALL).min(110.0);
                    g.text(&it.hint, Rect::new(right - hw, y, hw + 1.0, ITEM), SMALL, p.ink2, Al::Left);
                    let tx = if it.on.is_some() && it.dot.is_none() { b.x + 14.0 } else { b.x + 42.0 };
                    g.text(&it.label, Rect::new(tx, y, right - hw - tx - 8.0, ITEM), BODY, ink, Al::Left);
                    self.add(vis, Act::Item(i));
                }
                g.unclip();
            }
            Pop::Prompt { title, hint, f, .. } => {
                let w = 400.0f32.min(self.size.0 - 2.0 * M);
                let r = Rect::new((self.size.0 - w) / 2.0, (self.size.1 - 184.0) / 2.0 + rise, w, 184.0);
                self.panel(r);
                self.add(r, Act::Block);
                g.text(title, Rect::new(r.x + 24.0, r.y + 16.0, w - 48.0, 28.0), TITLE, p.ink, Al::Left);
                g.text(hint, Rect::new(r.x + 24.0, r.y + 44.0, w - 48.0, 20.0), SMALL, p.ink2, Al::Left);
                let b = Rect::new(r.x + 24.0, r.y + 72.0, w - 48.0, 40.0);
                g.fill(b, 12.0, p.field);
                g.stroke(b, 12.0, p.accent, 1.5);
                self.field(f, Rect::new(b.x + 12.0, b.y, b.w - 24.0, b.h), "", true);
                self.dialog_button(Rect::new(r.right() - 24.0 - 88.0, r.y + 128.0, 88.0, 36.0), "Save", true, Act::Ok);
                self.dialog_button(Rect::new(r.right() - 24.0 - 184.0, r.y + 128.0, 88.0, 36.0), "Cancel", false, Act::Close);
            }
            Pop::Capture => {
                let r = Rect::new((self.size.0 - 360.0) / 2.0, (self.size.1 - 120.0) / 2.0 + rise, 360.0, 120.0);
                self.panel(r);
                self.add(r, Act::Block);
                g.text("Press the new shortcut", Rect::new(r.x, r.y + 28.0, r.w, 32.0), TITLE, p.ink, Al::Center);
                g.text("With Ctrl, Alt or Win. Esc cancels", Rect::new(r.x, r.y + 64.0, r.w, 24.0), SMALL, p.ink2, Al::Center);
            }
        }
    }
    fn dialog_button(&self, r: Rect, t: &str, main: bool, a: Act) {
        let g = &self.gfx;
        if main { g.grad(r, 18.0, hex(0x4a86dc, 1.0), hex(0x245bac, 1.0)); } else { self.pill(r, 18.0); }
        if self.on(r) { g.fill(r, 18.0, [1.0, 1.0, 1.0, 0.14]); }
        g.text(t, r, BOLD, if main { [1.0; 4] } else { self.pal.sel_ink }, Al::Center);
        self.add(r, a);
    }
}

const LIMITS: [u32; 5] = [500, 1000, 5000, 10_000, 0];
const PROFILE: &str = "https://github.com/y-alshafai";
/// What a clip is, in capitals.
fn badge(r: &Row) -> &'static str {
    if r.secret { return "PASSWORD"; }
    match (r.kind, r.ty) { (Kind::Image, _) => "IMAGE", (Kind::Files, _) => "FILES", (_, text::Kind::Url) => "LINK", (_, text::Kind::Email) => "EMAIL", (_, text::Kind::Color(_)) => "COLOUR", (_, text::Kind::Json) => "JSON", (_, text::Kind::Code) => "CODE", _ => "TEXT" }
}
/// Clips store the name of the program file. This is the name people know.
fn app_name(s: &str) -> String {
    match s.to_lowercase().as_str() {
        "msedge" => "Edge".into(), "winword" => "Word".into(), "powerpnt" => "PowerPoint".into(), "code" => "VS Code".into(), "explorer" => "File Explorer".into(),
        "snippingtool" => "Snipping Tool".into(), "windowsterminal" => "Terminal".into(),
        _ => { let mut c = s.chars(); c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect()) }
    }
}
const HELP: [(&str, &str); 22] = [
    ("", "Open or close Quiet Copy"), ("↑  ↓", "Choose a clip"), ("←  →", "Switch filter when the search is empty"), ("Enter", "Paste"), ("Shift+Enter", "Paste without formatting"), ("Ctrl+C", "Copy without pasting"),
    ("Ctrl+1 … 9", "Paste one of the first nine clips"), ("Space", "Preview"), ("Ctrl+Click", "Select several clips"), ("Alt+S", "Star"), ("Alt+G", "Add or remove tags"), ("Ctrl+G", "Filter by tag"), ("Ctrl+E", "Filter by app"), ("Ctrl+N", "Write a new clip"), ("#tag", "Search inside a tag"), ("/text/", "Search with a regular expression"), ("Alt+N", "Edit the note"),
    ("Alt+T", "Transform text"), ("Shift+F10", "All actions for the clip"), ("Alt+Delete", "Delete"), ("Ctrl+Z", "Undo the last deletion"), ("Alt+P", "Keep the window open"),
];

fn limit_name(n: u32) -> String { if n == 0 { "Unlimited".into() } else { format!("{n} clip{}", if n == 1 { "" } else { "s" }) } }
fn secret_name(h: u32) -> String { match h { 0 => "Never".into(), 1 => "After 1 hour".into(), 24 => "After 1 day".into(), _ => format!("After {} days", h / 24) } }
fn bytes(n: usize) -> String { if n < 1_000_000 { format!("{} KB", n.div_ceil(1000)) } else { format!("{:.1} MB", n as f32 / 1e6) } }
/// `dated`: the list has no day headings, so older clips need their date.
fn ago(t: i64, dated: bool) -> String {
    let d = now() - t;
    let (day, h, m) = crate::sys::local(t);
    if d < 60 { "now".into() } else if d < 3600 { format!("{}m", d / 60) } else if day == crate::sys::local(now()).0 { format!("{}h", d / 3600) } else if dated { let (y, mo, d) = text::civil(day); if y == text::civil(crate::sys::local(now()).0).0 { format!("{d} {}", &MONTHS[(mo - 1) as usize][..3]) } else { format!("{mo:02}/{y}") } } else { format!("{h:02}:{m:02}") }
}
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
fn day_name(d: i64, today: i64) -> String {
    if d == today { return "Today".into(); }
    if d == today - 1 { return "Yesterday".into(); }
    let (y, m, day) = text::civil(d);
    let wd = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][(d + 4).rem_euclid(7) as usize];
    let mn = MONTHS[(m - 1) as usize];
    if y == text::civil(today).0 { format!("{wd} {day} {mn}") } else { format!("{day} {mn} {y}") }
}
fn key_name(m: u32, vk: u32) -> String {
    let mut s = String::new();
    for (b, n) in [(MOD_CONTROL, "Ctrl+"), (MOD_ALT, "Alt+"), (MOD_SHIFT, "Shift+"), (MOD_WIN, "Win+")] { if m & b.0 != 0 { s += n; } }
    unsafe {
        let c = MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) & 0x7fff_ffff;
        if let Some(c) = char::from_u32(c).filter(|c| *c > ' ') { return s + &c.to_uppercase().to_string(); }
        let mut b = [0u16; 32];
        let n = GetKeyNameTextW((MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) << 16) as i32, &mut b);
        s + &String::from_utf16_lossy(&b[..n.max(0) as usize])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Paints every screen at four sizes and measures what was drawn.
    #[test]
    fn layout_is_aligned() {
        let dir = std::env::temp_dir().join(format!("bg-layout-{}", std::process::id()));
        {
            let store = Store::open(&dir).unwrap();
            for i in 0..40 { store.add(&Clip { text: format!("https://example.com/a/rather/long/address/{i}"), app: "msedge".into(), tags: vec!["work".into(), "ideas".into()], note: if i % 3 == 0 { "A note".into() } else { String::new() }, created: i, used: i, ..Default::default() }).unwrap(); }
            let mut a = App::new(HWND::default(), store).unwrap();
            a.gfx.s = 1.5;
            a.opened(false);
            for size in [MIN, (680.0, 480.0), START, (1400.0, 900.0)] {
                a.size = size;
                for view in [View::List, View::Preview, View::Settings, View::Help] {
                    a.pop = None;
                    a.set_view(view);
                    for tab in 0..if view == View::Settings { 5 } else { 1 } {
                        a.stab = tab;
                        for menu in [false, true] {
                            if menu { if matches!(view, View::Settings | View::Help) { continue; } a.context((size.0, size.1)); }
                            a.snap();
                            a.paint(HDC::default());
                            let (t, r, l, f) = (a.top(), a.rail(), a.list(), a.foot());
                            assert!(t.x == l.x && l.x == f.x && r.y == t.y, "left and top edges");
                            assert!(t.right() == l.right() && l.right() == f.right() && r.bottom() == f.bottom(), "right and bottom edges");
                            assert!([t.x - r.right(), l.y - t.bottom(), f.y - l.bottom()].iter().all(|x| (x - 8.0).abs() < 0.01), "gaps");
                            assert!(a.nav().iter().all(|n| n.r.bottom() <= r.bottom() - 48.0 + 0.01), "the side panel overflows at {size:?}");
                            let hits = a.hits.borrow();
                            assert!(hits.len() > 5);
                            for (r, act) in hits.iter() { assert!(r.x >= -0.01 && r.y >= -0.01 && r.right() <= size.0 + 0.01 && r.bottom() <= size.1 + 0.01, "{act:?} leaves the window at {size:?}"); }
                            // Controls in one bar must not overlap.
                            for bar in [f, Rect::new(r.x, r.bottom() - 40.0, r.w, 32.0)] {
                                let mut c: Vec<_> = hits.iter().filter(|h| h.0.y >= bar.y && h.0.bottom() <= bar.bottom() && h.0.x >= bar.x && h.0.right() <= bar.right()).map(|h| h.0).collect();
                                c.sort_by(|a, b| a.x.total_cmp(&b.x));
                                if !menu { for w in c.windows(2) { assert!(w[1].x >= w[0].right() - 0.01, "controls overlap at {size:?}"); } }
                            }
                        }
                    }
                }
            }
            // Filters combine, "All" clears them, and an expression is written between slashes.
            a.pop = None;
            a.set_view(View::List);
            let work = a.tags.iter().find(|t| t.1 == "work").unwrap().0;
            a.run(Act::Tag(Some(work)));
            a.run(Act::App(Some("msedge".into())));
            a.run(Act::Tab(3));
            assert_eq!((a.rows.len(), a.counts[2], a.counts[3]), (40, 0, 40));
            a.size = (680.0, 480.0); // room for one tag and one app: the active ones
            assert_eq!(a.nav().iter().filter(|n| n.on).count(), 3);
            a.size = START;
            a.search = Field::new("/address.3\\d$/");
            a.refresh();
            assert_eq!(a.rows.len(), 10);
            a.run(Act::Clear);
            a.run(Act::Tab(0));
            assert!(a.tag.is_none() && a.app.is_none());
            // A written size asks before it deletes, and refuses what is not a number.
            let write = |a: &mut App, t: &str| { a.run(Act::LimitAsk); if let Some(Pop::Prompt { f, .. }) = &mut a.pop { *f = Field::new(t); } a.run(Act::Ok); };
            a.store.add(&Clip { text: "plain".into(), created: 50, used: 50, ..Default::default() }).unwrap();
            a.store.add(&Clip { text: "older".into(), created: 49, used: 49, ..Default::default() }).unwrap();
            for t in ["", "0", "12x", "9999999"] { write(&mut a, t); assert!(matches!(a.pop, Some(Pop::Prompt { .. })) && a.set.limit == 500, "{t}"); }
            write(&mut a, "1 234");
            assert!(a.pop.is_none() && a.set.limit == 1234);
            write(&mut a, "1");
            assert!(matches!(a.pop, Some(Pop::Menu { .. })) && a.set.limit == 1234 && a.store.ids().unwrap().len() == 42);
            a.run(Act::Item(0));
            assert_eq!((a.set.limit, a.store.ids().unwrap().len()), (1, 41));
            a.set.limit = 500;
            let plain = a.store.ids().unwrap()[0];
            a.store.each(&[plain], "DELETE FROM clips WHERE id=?1").unwrap();
            // The history follows to a chosen folder and keeps saving there.
            let to = dir.join("moved/Quiet Copy");
            std::fs::create_dir(dir.join("moved")).unwrap();
            std::fs::write(dir.join("moved/other.txt"), b"mine").unwrap();
            a.change_folder(dir.join("moved"));
            assert!(a.store.dir == to && !crate::store::has_history(&dir) && crate::store::data_folder(&dir) == to);
            assert_eq!(a.store.ids().unwrap().len(), 40);
            a.refresh();
            // A tag can be made without a clip, put on one, taken off, and removed only after a question.
            a.size = START;
            a.run(Act::AddTag);
            for c in "tax 2026".encode_utf16() { a.typed(c); }
            a.run(Act::Ok);
            let tax = a.tags.iter().find(|t| t.1 == "tax-2026").unwrap().clone();
            assert_eq!(tax.3, 0);
            let count = |a: &App| a.tags.iter().find(|t| t.0 == tax.0).map(|t| t.3);
            a.run(Act::TagRow(2));
            a.run(Act::SetTag(tax.0));
            assert_eq!(count(&a), Some(1));
            a.run(Act::SetTag(tax.0));
            assert_eq!(count(&a), Some(0));
            a.run(Act::SetTag(tax.0));
            a.pop = None;
            let b = a.nav().into_iter().find(|n| n.name == "tax-2026").unwrap().r;
            a.click(b.x + 20.0, b.mid(), true);
            assert!(matches!(&a.pop, Some(Pop::Menu { title, .. }) if title == "tax-2026"));
            a.run(Act::DropTag(tax.0));
            assert!(a.pop.is_some() && count(&a) == Some(1), "it asks first");
            a.run(Act::DropTagNow(tax.0));
            assert!(count(&a).is_none() && a.rows.len() == 40, "the clips stay");
            // The scrollbar can be held and pulled to the very end and back.
            a.pop = None;
            a.size = START;
            a.set_view(View::List);
            a.snap();
            a.paint(HDC::default());
            let t = a.thumb().unwrap().0;
            assert!(a.click(t.x + 8.0, t.y + 5.0, false), "the bar is held");
            a.moved(t.x - 200.0, 5000.0);
            assert_eq!(a.scroll.v, a.content() - a.list().h);
            assert!((a.thumb().unwrap().0.bottom() - (a.list().bottom() - 16.0)).abs() < 0.1);
            a.moved(t.x, t.y + 5.0);
            assert!(a.scroll.v.abs() < 0.1);
            a.release_drag();
            a.moved(t.x, 300.0);
            assert!(a.scroll.v.abs() < 0.1, "released");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

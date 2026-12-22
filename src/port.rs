//! Import, export and migration. Everything here runs on a worker thread with its own database connection.
use crate::store::{e, now, Clip, Kind, Res, Store};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const FORMAT: &str = "quiet-copy";

pub struct Report { pub added: usize, pub merged: usize, pub skipped: usize }
impl Report {
    pub fn text(&self) -> String {
        let mut s = format!("Imported {} clips", self.added);
        if self.merged > 0 { s += &format!(", {} already here", self.merged); }
        if self.skipped > 0 { s += &format!(", {} unreadable", self.skipped); }
        s
    }
}

pub fn export_json(s: &Store, to: &Path) -> Res<usize> {
    let ids = s.ids()?;
    write_file(to, |w| {
        write!(w, "{{\"format\":\"{FORMAT}\",\"version\":1,\"exported\":\"{}\",\"clips\":[", crate::text::iso(now())).map_err(e)?;
        for (i, id) in ids.iter().enumerate() { // one clip at a time, so a large history needs little memory
            let c = s.clip(*id)?;
            let v = json!({"kind": c.kind.name(), "text": c.text, "html": c.html.map(|h| String::from_utf8_lossy(&h).into_owned()), "image_png": c.image.map(|b| B64.encode(b)),
                "app": c.app, "title": c.title, "note": c.note, "starred": c.starred, "tags": c.tags, "created": crate::text::iso(c.created), "last_used": crate::text::iso(c.used)});
            write!(w, "{}\n{v}", if i > 0 { "," } else { "" }).map_err(e)?;
        }
        w.write_all(b"\n]}\n").map_err(e)
    })?;
    Ok(ids.len())
}

/// Text and file clips only. Returns (written, images left out).
pub fn export_csv(s: &Store, to: &Path) -> Res<(usize, usize)> {
    let (mut n, mut left) = (0, 0);
    write_file(to, |w| {
        w.write_all("\u{feff}".as_bytes()).map_err(e)?; // Excel reads UTF-8 only with this mark
        let mut out = csv::Writer::from_writer(w);
        out.write_record(["kind", "text", "app", "title", "note", "starred", "tags", "created", "last_used"]).map_err(e)?;
        for id in s.ids()? {
            let c = s.clip(id)?;
            if c.kind == Kind::Image { left += 1; continue; }
            out.write_record([c.kind.name(), &c.text, &c.app, &c.title, &c.note, if c.starred { "1" } else { "0" }, &c.tags.join(" "), &crate::text::iso(c.created), &crate::text::iso(c.used)]).map_err(e)?;
            n += 1;
        }
        out.flush().map_err(e)
    })?;
    Ok((n, left))
}

fn write_file(to: &Path, f: impl FnOnce(&mut BufWriter<std::fs::File>) -> Res<()>) -> Res<()> {
    let tmp = to.with_extension("part");
    let r = (|| { let mut w = BufWriter::new(std::fs::File::create(&tmp).map_err(e)?); f(&mut w)?; w.flush().map_err(e) })();
    if r.is_err() { let _ = std::fs::remove_file(&tmp); return r; }
    std::fs::rename(&tmp, to).map_err(e)
}

/// The clipboard apps in the import menu, with a hint. The last two ask for a folder and a file.
pub const APPS: [(&str, &str); 6] = [("Windows clipboard history", "Win+V"), ("CopyQ", ""), ("Ditto", ""), ("PasteBar", ""), ("ClipClip", "Folder"), ("Another app", "File")];
/// The history of one of `APPS`, if it is where that program normally keeps it.
pub fn find(app: usize) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("APPDATA")?);
    match app {
        1 => crate::sys::find_copyq(),
        2 => crate::sys::ditto_path().into_iter().chain([home.join("Ditto/Ditto.db")]).find(|p| p.is_file()),
        3 => {
            let home = home.join("app.anothervision.pasteBar");
            let moved = std::fs::read_to_string(home.join("pastebar_settings.yaml")).ok().and_then(|t| t.lines().find_map(|l| Some(PathBuf::from(l.strip_prefix("custom_db_path:")?.trim().trim_matches(['"', '\'']))))).filter(|p| p.is_absolute());
            moved.into_iter().chain([home]).map(|d| d.join("pastebar-db.data")).find(|p| p.is_file())
        }
        _ => None,
    }
}
pub fn windows(s: &Store) -> Res<Report> { add_all(s, crate::sys::windows_history()?.into_iter().map(Ok)) }

/// Reads a folder of text and picture files, which is how some apps save their clips.
pub fn folder(s: &Store, dir: &Path) -> Res<Report> {
    let (mut dirs, mut files) = (vec![dir.to_path_buf()], vec![]);
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(&d).map_err(e)?.flatten() {
            let Ok(t) = f.file_type() else { continue }; // links are not followed
            if t.is_dir() { dirs.push(f.path()); } else if t.is_file() { files.push(f); }
        }
        // shortcut: a clip folder holds far fewer files; this stops someone importing a whole drive
        if files.len() > 20_000 { return Err("This folder holds too many files to be a clip folder".into()); }
    }
    add_all(s, files.iter().map(|f| {
        let p = f.path();
        let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let (text, image) = (["txt", "md"].contains(&&*ext), ["png", "jpg", "jpeg", "bmp", "gif", "webp"].contains(&&*ext));
        let Ok(m) = f.metadata() else { return Ok(None) };
        if !(text || image) || m.len() > 64_000_000 { return Ok(None); }
        let Ok(b) = std::fs::read(&p) else { return Ok(None) };
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(now(), |d| d.as_secs() as i64);
        let c = Clip { title: p.file_stem().unwrap_or_default().to_string_lossy().into(), created: t, used: t, ..Default::default() };
        Ok(if text { Some(Clip { text: String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').into(), ..c }) } else { crate::sys::to_png(&b).map(|i| Clip { kind: Kind::Image, image: Some(i), ..c }) })
    }))
}

/// Reads any supported file: this app's JSON, CSV or backup, a JSON list, plain lines, or the database of another clipboard app.
pub fn import(s: &Store, from: &Path) -> Res<Report> {
    let mut head = [0u8; 16];
    let n = std::fs::File::open(from).and_then(|mut f| f.read(&mut head)).map_err(e)?;
    if head.starts_with(b"SQLite format 3") {
        let tmp = TempCopy::new(from)?;
        let db = Connection::open(&tmp.0).map_err(e)?;
        let has = |t: &str| db.query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1", [t], |_| Ok(())).is_ok();
        if has("clipboard_items") { return clipboard_items(s, &db, from.parent().unwrap_or(Path::new("."))); }
        if has("clipboard_history") && has("items") { return pastebar(s, &db, from.parent().unwrap_or(Path::new("."))); }
        if has("Main") && has("Data") { return ditto(s, &db); }
        if has("clips") && has("clip_tags") { drop(db); return own(s, &tmp.0); }
        return Err("This database is not from a clipboard app that Quiet Copy can read".into());
    }
    let first = head[..n].iter().find(|b| !b.is_ascii_whitespace() && ![0xef, 0xbb, 0xbf].contains(*b));
    let bytes = std::fs::read(from).map_err(e)?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    if matches!(first, Some(b'{' | b'[')) { return from_json(s, bytes); }
    from_csv(s, bytes)
}

struct TempCopy(PathBuf);
impl TempCopy {
    /// Copies a database with its write-ahead log, so a program that is still running is never disturbed.
    fn new(from: &Path) -> Res<Self> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let to = std::env::temp_dir().join(format!("bg-import-{}-{}.db", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let t = TempCopy(to);
        std::fs::copy(from, &t.0).map_err(e)?;
        let wal = with_suffix(from, "-wal");
        if wal.exists() { std::fs::copy(&wal, with_suffix(&t.0, "-wal")).map_err(e)?; }
        Ok(t)
    }
}
fn with_suffix(p: &Path, s: &str) -> PathBuf { let mut o = p.as_os_str().to_owned(); o.push(s); o.into() }
impl Drop for TempCopy {
    fn drop(&mut self) { for s in ["", "-wal", "-shm"] { let _ = std::fs::remove_file(with_suffix(&self.0, s)); } }
}

/// Adds the clips in one transaction: an import that fails half-way changes nothing.
fn add_all(s: &Store, it: impl Iterator<Item = Res<Option<Clip>>>) -> Res<Report> {
    let tx = s.db.unchecked_transaction().map_err(e)?;
    let mut r = Report { added: 0, merged: 0, skipped: 0 };
    for c in it {
        let Some(mut c) = c? else { r.skipped += 1; continue };
        if c.kind == Kind::Image {
            let Some((w, h)) = c.image.as_deref().and_then(crate::sys::png_size) else { r.skipped += 1; continue };
            (c.w, c.h) = (w, h);
        } else if c.text.trim().is_empty() { r.skipped += 1; continue; }
        if s.add(&c)?.1 { r.added += 1 } else { r.merged += 1 }
    }
    tx.commit().map_err(e)?;
    // Imported clips must survive the next automatic cleanup.
    let mut set = s.settings();
    if set.limit > 0 && s.count("SELECT count(*) FROM clips WHERE deleted IS NULL")? > set.limit as i64 { set.limit = 0; s.save_settings(&set)?; }
    Ok(r)
}

fn from_value(v: &Value) -> Option<Clip> {
    if let Some(t) = v.as_str() { return Some(Clip { text: t.into(), created: now(), used: now(), ..Default::default() }); }
    let o = v.as_object()?;
    let s = |ks: &[&str]| ks.iter().find_map(|k| o.get(*k)?.as_str()).unwrap_or("").to_string();
    let time = |ks: &[&str]| ks.iter().find_map(|k| { let v = o.get(*k)?; v.as_i64().or_else(|| crate::text::parse_time(v.as_str()?)) });
    let image = o.get("image_png").and_then(|i| i.as_str()).map(|b| B64.decode(b)).transpose().ok()?;
    let used = time(&["last_used", "created", "created_at"]).unwrap_or_else(now);
    Some(Clip {
        kind: if image.is_some() { Kind::Image } else if s(&["kind"]) == "files" { Kind::Files } else { Kind::Text },
        text: s(&["text", "content", "value"]), html: o.get("html").and_then(|h| h.as_str()).map(|h| h.as_bytes().to_vec()), image,
        app: s(&["app", "source_app"]), title: s(&["title", "source_title"]), note: s(&["note"]),
        starred: o.get("starred").or(o.get("pinned")).is_some_and(|b| b.as_bool().unwrap_or(b.as_i64() == Some(1))),
        tags: o.get("tags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default(),
        created: time(&["created", "created_at"]).unwrap_or(used), used, ..Default::default()
    })
}
fn from_json(s: &Store, bytes: &[u8]) -> Res<Report> {
    let v: Value = serde_json::from_slice(bytes).map_err(|x| format!("This JSON file cannot be read: {x}"))?;
    let list = v.as_array().or_else(|| ["clips", "items", "history"].iter().find_map(|k| v.get(*k)?.as_array())).ok_or("This JSON file holds no list of clips")?;
    add_all(s, list.iter().map(|v| Ok(from_value(v))))
}

fn from_csv(s: &Store, bytes: &[u8]) -> Res<Report> {
    let text = std::str::from_utf8(bytes).map_err(|_| "This file is not UTF-8 text, CSV, JSON or a known database")?;
    let first = text.lines().next().unwrap_or("");
    let sep = [b',', b';', b'\t'].into_iter().max_by_key(|c| first.bytes().filter(|b| b == c).count()).unwrap_or(b',');
    let mut r = csv::ReaderBuilder::new().flexible(true).has_headers(false).delimiter(sep).from_reader(text.as_bytes());
    let mut rows = r.records().peekable();
    let names: Vec<String> = match rows.peek() { Some(Ok(h)) => h.iter().map(|c| c.trim().to_lowercase()).collect(), _ => return Err("This CSV file is empty or damaged".into()) };
    let col = |ks: &[&str]| ks.iter().find_map(|k| names.iter().position(|n| n == k));
    let body = col(&["text", "content", "clip", "value"]);
    if body.is_some() { rows.next(); } // without a known header, the first column is the text and every line counts
    let get = |r: &csv::StringRecord, i: Option<usize>| i.and_then(|i| r.get(i)).unwrap_or("").to_string();
    add_all(s, rows.map(|r| {
        let r = r.map_err(|x| format!("This CSV file cannot be read: {x}"))?;
        let named = |ks: &[&str]| if body.is_some() { get(&r, col(ks)) } else { String::new() };
        let used = crate::text::parse_time(&named(&["last_used", "created", "date"])).unwrap_or_else(now);
        Ok(Some(Clip {
            kind: if named(&["kind"]) == "files" { Kind::Files } else { Kind::Text }, text: get(&r, body.or(Some(0))), app: named(&["app"]), title: named(&["title"]), note: named(&["note"]),
            starred: matches!(named(&["starred"]).as_str(), "1" | "true"), tags: named(&["tags"]).split_whitespace().map(String::from).collect(),
            created: crate::text::parse_time(&named(&["created"])).unwrap_or(used), used, ..Default::default()
        }))
    }))
}

fn own(s: &Store, path: &Path) -> Res<Report> {
    let src = Store { db: Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(e)?, dir: PathBuf::new() };
    let ids = src.ids()?;
    add_all(s, ids.into_iter().map(|id| src.clip(id).map(Some)))
}

/// Another common layout: `clipboard_items`, tags, and PNG files in the `images` folder beside the database.
fn clipboard_items(s: &Store, db: &Connection, dir: &Path) -> Res<Report> {
    let cols: Vec<String> = db.prepare("SELECT name FROM pragma_table_info('clipboard_items')").and_then(|mut q| q.query_map([], |r| r.get(0))?.collect()).map_err(e)?;
    let has = |c: &str| cols.iter().any(|x| x == c);
    let c = |n: &str| if has(n) { n.to_string() } else { "NULL".into() }; // older versions lack the later columns
    let tagged = db.prepare("SELECT 1 FROM clip_tags LIMIT 1").is_ok();
    let mut st = db.prepare(&format!("SELECT id,content,{},{},{},{},{},{},pinned,created_at,last_used FROM clipboard_items {}",
        c("content_type"), c("image_path"), c("html_content"), c("note"), c("source_app"), c("source_title"), if has("pending_delete") { "WHERE pending_delete IS NULL" } else { "" })).map_err(e)?;
    let it = st.query_map([], |r| {
        let id: i64 = r.get(0)?;
        let opt = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
        let image = opt(2)? == "image";
        let used = crate::text::parse_time(&r.get::<_, String>(10)?).unwrap_or_else(now);
        let tags = if tagged { db.prepare_cached("SELECT name FROM clip_tags JOIN tags ON tags.id=tag_id WHERE clip_id=?1")?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()? } else { vec![] };
        // Only the file name is used, so a crafted database cannot point at other files.
        let png = Path::new(&opt(3)?).file_name().and_then(|n| std::fs::read(dir.join("images").join(n)).ok());
        if image && png.is_none() { return Ok(None); }
        Ok(Some(Clip {
            kind: if image { Kind::Image } else { Kind::Text }, text: if image { String::new() } else { r.get(1)? }, image: if image { png } else { None },
            html: Some(opt(4)?).filter(|h| !h.is_empty()).map(|h| crate::sys::cf_html(&h)), note: opt(5)?, app: opt(6)?, title: opt(7)?, starred: r.get(8)?,
            created: crate::text::parse_time(&r.get::<_, String>(9)?).unwrap_or(used), used, tags, ..Default::default()
        }))
    }).map_err(e)?;
    add_all(s, it.map(|r| r.map_err(e)))
}

/// PasteBar: what was copied in `clipboard_history`, saved clips in `items`, pictures in a folder beside the database.
fn pastebar(s: &Store, db: &Connection, dir: &Path) -> Res<Report> {
    let mut st = db.prepare("SELECT value,image_path_full_res,copied_from_app,'',ifnull(is_favorite,0)+ifnull(is_pinned,0)>0,created_at,updated_at,ifnull(is_image,0) FROM clipboard_history
        UNION ALL SELECT value,image_path_full_res,NULL,name,1,created_at,updated_at,ifnull(is_image,0) FROM items WHERE is_clip=1 AND is_deleted=0 AND is_folder=0").map_err(e)?;
    let it = st.query_map([], |r| {
        let image: bool = r.get(7)?;
        let path = r.get::<_, Option<String>>(1)?.unwrap_or_default().replace('\\', "/");
        // Only the part inside PasteBar's own picture folders is used, so a crafted database cannot point elsewhere.
        let png = ["clipboard-images", "clip-images"].iter().find_map(|k| { let rest = Path::new(path.split_once(&format!("{k}/"))?.1); rest.components().all(|c| matches!(c, std::path::Component::Normal(_))).then(|| dir.join(k).join(rest)) }).filter(|_| image).and_then(|p| std::fs::read(p).ok()).and_then(|b| crate::sys::to_png(&b));
        if image && png.is_none() { return Ok(None); }
        Ok(Some(Clip {
            kind: if image { Kind::Image } else { Kind::Text }, text: if image { String::new() } else { r.get::<_, Option<String>>(0)?.unwrap_or_default() }, image: png,
            app: r.get::<_, Option<String>>(2)?.unwrap_or_default(), note: r.get(3)?, starred: r.get(4)?, created: r.get::<_, i64>(5)? / 1000, used: r.get::<_, i64>(6)? / 1000, ..Default::default()
        }))
    }).map_err(e)?;
    add_all(s, it.map(|r| r.map_err(e)))
}

/// Ditto: one row per clip in `Main`, one row per clipboard format in `Data`.
fn ditto(s: &Store, db: &Connection) -> Res<Report> {
    let mut st = db.prepare("SELECT lID,lDate,ifnull(lDontAutoDelete,0) FROM Main WHERE ifnull(bIsGroup,0)=0").map_err(e)?;
    let it = st.query_map([], |r| {
        let (id, date): (i64, i64) = (r.get(0)?, r.get(1)?);
        let mut c = Clip { created: date, used: date, starred: r.get::<_, i64>(2)? > 0, ..Default::default() };
        let mut q = db.prepare_cached("SELECT strClipBoardFormat,ooData FROM Data WHERE lParentID=?1")?;
        let mut rows = q.query([id])?;
        while let Some(d) = rows.next()? {
            let data: Vec<u8> = d.get(1)?;
            match d.get::<_, String>(0)?.as_str() {
                "CF_UNICODETEXT" => {
                    let u: Vec<u16> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
                    c.text = String::from_utf16_lossy(&u);
                }
                "HTML Format" => c.html = Some(data),
                "PNG" => c.image = Some(data),
                "CF_DIB" if c.image.is_none() => c.image = crate::sys::dib_to_png(&data).map(|p| p.0),
                _ => {}
            }
        }
        if c.text.is_empty() && c.image.is_some() { c.kind = Kind::Image; c.html = None; } else { c.image = None; }
        Ok(Some(c))
    }).map_err(e)?;
    add_all(s, it.map(|r| r.map_err(e)))
}

/// CopyQ has its own scripting command, so it can export its tabs whatever its file format or encryption.
pub fn copyq(s: &Store, exe: &Path) -> Res<Report> {
    const SCRIPT: &str = "var out=[];var tabs=tab();for(var t in tabs){tab(tabs[t]);var n=size();for(var i=0;i<n;++i){\
        var o={text:str(read('text/plain',i)),note:str(read('application/x-copyq-item-notes',i)),pinned:read('?',i).toString().indexOf('application/x-copyq-item-pinned')>=0};\
        var g=str(read('application/x-copyq-tags',i));o.tags=g?g.split(','):[];\
        if(!o.text){var p=read('image/png',i);if(p.size()>0)o.image_png=str(toBase64(p));}\
        out.push(o);}}print(JSON.stringify(out));";
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(exe).args(["eval", SCRIPT]).creation_flags(0x0800_0000).output().map_err(e)?;
    if !out.status.success() { return Err("CopyQ did not answer. Start CopyQ, then try again".into()); }
    let list: Vec<Value> = serde_json::from_slice(&out.stdout).map_err(|x| format!("CopyQ sent something unexpected: {x}"))?;
    let t = now();
    // CopyQ keeps an order but no dates: a second apart keeps the order, all just before now.
    add_all(s, list.iter().enumerate().map(|(i, v)| Ok(from_value(v).map(|mut c| { c.used = t - i as i64; c.created = c.used; c }))))
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Dir(PathBuf);
    impl Dir { fn new(n: &str) -> Dir { let d = std::env::temp_dir().join(format!("bg-test-{}-{n}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); Dir(d) } }
    impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    fn png() -> Vec<u8> { crate::sys::encode_png(&[0xff, 0, 0, 0xff, 0, 0xff, 0, 0xff], 2, 1).unwrap() }
    fn sample(s: &Store) {
        let c = |t: &str| Clip { text: t.into(), created: 1000, used: 2000, ..Default::default() };
        s.add(&Clip { note: "a \"note\"".into(), starred: true, tags: vec!["work".into(), "été".into()], html: Some(b"<b>x</b>".to_vec()), app: "Code".into(), title: "T".into(), ..c("one, \"two\"\r\nthree; مرحبا 🎉") }).unwrap();
        s.add(&Clip { kind: Kind::Files, ..c("C:\\a.txt\nC:\\b.txt") }).unwrap();
        s.add(&Clip { kind: Kind::Image, image: Some(png()), w: 2, h: 1, ..c("") }).unwrap();
    }
    fn all(s: &Store) -> Vec<Clip> { let mut v: Vec<Clip> = s.ids().unwrap().iter().map(|i| s.clip(*i).unwrap()).collect(); v.sort_by(|a, b| a.text.cmp(&b.text)); v }

    #[test]
    fn round_trips() {
        let d = Dir::new("rt");
        let a = Store::open(&d.0.join("a")).unwrap();
        sample(&a);
        let (j, c, b) = (d.0.join("x.json"), d.0.join("x.csv"), d.0.join("x.bgbackup"));
        assert_eq!(export_json(&a, &j).unwrap(), 3);
        assert_eq!(export_csv(&a, &c).unwrap(), (2, 1));
        a.backup(&b).unwrap();
        for (n, f) in [("j", &j), ("b", &b)] {
            let s = Store::open(&d.0.join(n)).unwrap();
            assert_eq!(import(&s, f).unwrap().added, 3);
            assert_eq!(all(&s), all(&a), "{n}");
            let again = import(&s, f).unwrap();
            assert_eq!((again.added, again.merged), (0, 3));
        }
        let s = Store::open(&d.0.join("c")).unwrap();
        assert_eq!(import(&s, &c).unwrap().added, 2);
        let (mut got, want) = (all(&s), all(&a));
        got[1].html = want[2].html.clone(); // CSV carries no formatting
        assert_eq!(got[..], want[1..]);
    }
    #[test]
    fn restore_replaces_and_rejects() {
        let d = Dir::new("rs");
        let a = Store::open(&d.0.join("a")).unwrap();
        sample(&a);
        let b = d.0.join("x.bgbackup");
        a.backup(&b).unwrap();
        a.add(&Clip { text: "later".into(), created: 1, used: 1, ..Default::default() }).unwrap();
        assert_eq!(a.restore(&b).unwrap(), 3);
        assert_eq!(std::fs::read_dir(d.0.join("a/backups")).unwrap().count(), 1);
        std::fs::write(d.0.join("bad"), b"SQLite format 3\0nonsense").unwrap();
        assert!(a.restore(&d.0.join("bad")).is_err());
        assert_eq!(a.ids().unwrap().len(), 3);
    }
    #[test]
    fn migrates_clipboard_items_and_ditto() {
        let d = Dir::new("mg");
        std::fs::create_dir_all(d.0.join("images")).unwrap();
        std::fs::write(d.0.join("images/p.png"), png()).unwrap();
        let b = Connection::open(d.0.join("clipboard.db")).unwrap();
        b.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE clipboard_items(id INTEGER PRIMARY KEY, content TEXT, pinned INTEGER, created_at TEXT, last_used TEXT, content_type TEXT, image_path TEXT, html_content TEXT, note TEXT, source_app TEXT, source_title TEXT, pending_delete TEXT);
            CREATE TABLE tags(id INTEGER PRIMARY KEY, name TEXT); CREATE TABLE clip_tags(clip_id INTEGER, tag_id INTEGER);
            INSERT INTO clipboard_items VALUES(1,'hello',1,'2026-12-01 08:00:00','2026-12-02 09:00:00','text',NULL,'<i>hello</i>','n','Code','t',NULL),
              (2,'img',0,'2026-12-01 08:00:00','2026-12-01 08:00:00','image','C:\\x\\images\\p.png',NULL,NULL,NULL,NULL,NULL),
              (3,'gone',0,'2026-12-01 08:00:00','2026-12-01 08:00:00','text',NULL,NULL,NULL,NULL,NULL,'2026-12-01');
            INSERT INTO tags VALUES(5,'Travel'); INSERT INTO clip_tags VALUES(1,5);").unwrap();
        let s = Store::open(&d.0.join("s")).unwrap();
        assert_eq!(import(&s, &d.0.join("clipboard.db")).unwrap().added, 2); // read while the other program has it open
        let v = all(&s);
        assert!(v[1].starred && v[1].tags == ["Travel"] && v[1].note == "n" && crate::text::iso(v[1].used) == "2026-12-02T09:00:00Z");
        assert_eq!((v[0].w, v[0].h), (2, 1));

        let t = Connection::open(d.0.join("Ditto.db")).unwrap();
        t.execute_batch("CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate INTEGER, lDontAutoDelete INTEGER, bIsGroup INTEGER); CREATE TABLE Data(lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
            INSERT INTO Main VALUES(1,1700000000,1,0),(2,1700000000,0,1); INSERT INTO Data VALUES(1,'CF_UNICODETEXT',x'6800690000000000');").unwrap();
        let s = Store::open(&d.0.join("s2")).unwrap();
        assert_eq!(import(&s, &d.0.join("Ditto.db")).unwrap().added, 1);
        assert_eq!((all(&s)[0].text.as_str(), all(&s)[0].used), ("hi", 1_700_000_000));
    }
    #[test]
    fn migrates_pastebar_and_folders() {
        let d = Dir::new("pb");
        std::fs::create_dir_all(d.0.join("clipboard-images/ab")).unwrap();
        std::fs::write(d.0.join("clipboard-images/ab/p.png"), png()).unwrap();
        std::fs::write(d.0.join("secret.png"), png()).unwrap();
        let b = Connection::open(d.0.join("pastebar-db.data")).unwrap();
        b.execute_batch("CREATE TABLE clipboard_history(value TEXT, image_path_full_res TEXT, copied_from_app TEXT, is_favorite INTEGER, is_pinned INTEGER, created_at INTEGER, updated_at INTEGER, is_image INTEGER);
            CREATE TABLE items(name TEXT, value TEXT, image_path_full_res TEXT, created_at INTEGER, updated_at INTEGER, is_image INTEGER, is_clip INTEGER, is_deleted INTEGER, is_folder INTEGER);
            INSERT INTO clipboard_history VALUES('hello',NULL,'Code',1,0,1700000000000,1700000001000,0),('','{{base_folder}}\\clipboard-images\\ab\\p.png',NULL,0,0,1700000000000,1700000000000,1),('','x/clipboard-images/../secret.png',NULL,0,0,1,1,1);
            INSERT INTO items VALUES('Address','1 Example Street',NULL,1700000000000,1700000000000,0,1,0,0),('Old','gone',NULL,1,1,0,1,1,0);").unwrap();
        let s = Store::open(&d.0.join("s")).unwrap();
        let r = import(&s, &d.0.join("pastebar-db.data")).unwrap();
        assert_eq!((r.added, r.skipped), (3, 1));
        let v = all(&s);
        assert!(v[0].kind == Kind::Image && v[1].note == "Address" && v[1].starred);
        assert_eq!((v[2].text.as_str(), v[2].app.as_str(), v[2].starred, v[2].used), ("hello", "Code", true, 1_700_000_001));

        let f = d.0.join("clips/sub");
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("Greeting.txt"), "\u{feff}Good morning").unwrap();
        std::fs::write(f.join("p.png"), png()).unwrap();
        std::fs::write(f.join("tool.exe"), "MZ").unwrap();
        let s = Store::open(&d.0.join("s2")).unwrap();
        let r = folder(&s, &d.0.join("clips")).unwrap();
        assert_eq!((r.added, r.skipped), (2, 1));
        assert_eq!((all(&s)[1].text.as_str(), all(&s)[1].title.as_str()), ("Good morning", "Greeting"));
    }
    #[test]
    fn foreign_text_and_limits() {
        let d = Dir::new("ft");
        let s = Store::open(&d.0).unwrap();
        let f = d.0.join("f");
        std::fs::write(&f, "[\"a\",{\"content\":\"b\"}]").unwrap();
        assert_eq!(import(&s, &f).unwrap().added, 2);
        std::fs::write(&f, "content;note\n\"x;y\";hey\n").unwrap();
        assert_eq!(import(&s, &f).unwrap().added, 1);
        std::fs::write(&f, (0..600).map(|i| format!("line {i}\n")).collect::<String>()).unwrap();
        assert_eq!(import(&s, &f).unwrap().added, 600);
        assert_eq!(s.settings().limit, 0);
        s.prune(10, 0).unwrap();
        assert_eq!(s.ids().unwrap().len(), 11); // the ten newest, and the one with a note
        std::fs::write(&f, [0xff, 0xfe, 0x00]).unwrap();
        assert!(import(&s, &f).is_err());
    }
    /// Fills the folder in BG_DEMO with invented clips: BG_DEMO=<folder> cargo test demo -- --ignored
    #[test]
    #[ignore]
    fn demo() {
        let s = Store::open(Path::new(&std::env::var("BG_DEMO").unwrap())).unwrap();
        let t = now();
        for (n, p) in [("msedge", r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"), ("notepad", r"C:\Windows\System32\notepad.exe"), ("explorer", r"C:\Windows\explorer.exe"), ("SnippingTool", r"C:\Windows\System32\SnippingTool.exe")] { s.set_exe(n, p); }
        let art = include_bytes!("../assets/glass.jpg");
        let (c, w, h) = crate::sys::decode(art, &windows::Win32::Graphics::Imaging::GUID_WICPixelFormat32bppBGRA, 640, 400).unwrap();
        let mut px = vec![0; (w * h * 4) as usize];
        unsafe { c.CopyPixels(std::ptr::null(), w * 4, &mut px).unwrap(); }
        let add = |text: &str, app: &str, ago: i64, note: &str, star: bool, tags: &[&str]| { s.add(&Clip { text: text.into(), app: app.into(), note: note.into(), starred: star, tags: tags.iter().map(|t| t.to_string()).collect(), created: t - ago, used: t - ago, kind: if text.starts_with("C:\\") { Kind::Files } else { Kind::Text }, ..Default::default() }).unwrap(); };
        s.db.execute("DELETE FROM tags", []).unwrap();
        add("Tomato soup: 1 kg tomatoes, 1 onion, 2 cloves of garlic, basil, olive oil", "notepad", 20, "Serves four", true, &["recipes"]);
        add("https://www.rust-lang.org/learn", "msedge", 200, "", true, &["reading"]);
        s.add(&Clip { kind: Kind::Image, image: Some(crate::sys::encode_png(&px, w, h).unwrap()), w: w as i32, h: h as i32, app: "SnippingTool".into(), tags: vec!["design".into()], created: t - 400, used: t - 400, ..Default::default() }).unwrap();
        add("fn main() { println!(\"Hello, world!\"); }", "notepad", 900, "", false, &["reading"]);
        add("#2F6FDF", "msedge", 1500, "", false, &["design"]);
        add("Water the herbs every two days and the cactus once a month", "notepad", 2400, "", false, &["garden"]);
        add("https://en.wikipedia.org/wiki/Clipboard_(computing)", "msedge", 3300, "", false, &["reading"]);
        add("C:\\Samples\\Garden plan.pdf\nC:\\Samples\\Seed list.xlsx", "explorer", 91_000, "", false, &["garden"]);
        add("Pancakes: 250 g flour, 3 eggs, half a litre of milk", "notepad", 95_000, "", false, &["recipes"]);
        for (i, x) in ["Rounded corners: 12 px for rows, 20 px for panels", "Plant the tulips in October", "https://doc.rust-lang.org/book/", "Lemon cake: 4 eggs, 200 g sugar, 2 lemons", "The quick brown fox jumps over the lazy dog"].iter().enumerate() { add(x, if i == 2 { "msedge" } else { "notepad" }, 200_000 + i as i64 * 9000, "", false, &[]); }
        for i in 0..std::env::var("BG_COUNT").map_or(0, |n| n.parse().unwrap()) { add(&format!("Sample clip number {i}"), "notepad", 300_000 + i * 9000, "", false, &[]); }
    }
    /// Reads the clipboard apps installed on this PC into a throwaway folder and prints counts only.
    #[test]
    #[ignore]
    fn this_pc() {
        let dir = std::env::temp_dir().join(format!("bg-this-pc-{}", std::process::id()));
        {
            let s = Store::open(&dir).unwrap();
            let t = std::time::Instant::now();
            println!("CopyQ: {:?} in {:?}", crate::sys::find_copyq().map(|p| copyq(&s, &p).map(|r| r.text())), t.elapsed());
            println!("CopyQ again: {:?}", crate::sys::find_copyq().map(|p| copyq(&s, &p).map(|r| r.text())));
            let j = dir.join("all.json");
            println!("Exported {:?}", export_json(&s, &j));
            let other = Store::open(&dir.join("b")).unwrap();
            println!("Read back: {:?}", import(&other, &j).map(|r| r.text()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        if let Ok(p) = std::env::var("BG_OCR") { println!("OCR: {:?}", crate::sys::ocr(&std::fs::read(p).unwrap())); }
    }
    /// Counts what Windows keeps, printing no content. Windows may refuse while another program is in front.
    #[test]
    #[ignore]
    fn windows_here() {
        let r = crate::sys::windows_history();
        println!("Windows history: {:?}", r.map(|v| (v.len(), v.iter().flatten().filter(|c| c.kind == Kind::Text).count(), v.iter().flatten().filter(|c| c.kind == Kind::Image).count(), v.iter().flatten().all(|c| (now() - c.used).abs() < 86_400 * 60))));
    }
    #[test]
    fn moves_to_another_folder() {
        use crate::store::{data_folder, set_data_folder};
        let d = Dir::new("mv");
        let (home, to) = (d.0.join("home"), d.0.join("new"));
        let s = Store::open(&home).unwrap();
        sample(&s);
        s.daily_backup().unwrap();
        let want = all(&s);
        let new = s.copy_to(&to).unwrap();
        assert!(s.copy_to(&to).is_err(), "an existing history is never replaced");
        assert!(crate::store::has_history(&home), "the first one stays until it is removed");
        set_data_folder(&home, &to).unwrap();
        assert!(s.remove());
        assert_eq!(data_folder(&home), to);
        assert_eq!(all(&new), want);
        assert_eq!(std::fs::read_dir(to.join("backups")).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1, "only the pointer is left");
        // A backup with the same name stops the move and leaves both sides as they were.
        std::fs::create_dir_all(home.join("backups")).unwrap();
        let name = std::fs::read_dir(to.join("backups")).unwrap().next().unwrap().unwrap().file_name();
        std::fs::write(home.join("backups").join(&name), b"mine").unwrap();
        assert!(new.copy_to(&home).is_err() && !crate::store::has_history(&home));
        assert_eq!(std::fs::read(home.join("backups").join(&name)).unwrap(), b"mine");
        set_data_folder(&home, &home).unwrap();
        assert_eq!(data_folder(&home), home);
        assert!(Store::open_existing(&d.0.join("unplugged")).is_err());
    }
    #[test]
    fn list_and_undo() {
        let d = Dir::new("ls");
        let s = Store::open(&d.0).unwrap();
        sample(&s);
        use crate::store::Filter::*;
        assert_eq!(s.counts().unwrap(), [3, 1, 1, 0, 1, 1, 1]);
        assert_eq!(s.rows(All, None, None, "#work thre", false).unwrap().len(), 1);
        assert_eq!(s.rows(Images, None, None, "", false).unwrap().len(), 1);
        assert_eq!(s.rows(All, Some("Code"), None, "", false).unwrap().len(), 1);
        assert!(s.rows(All, None, None, "(", true).is_err());
        let id = s.ids().unwrap()[0];
        s.each(&[id], "UPDATE clips SET deleted=1 WHERE id=?1").unwrap();
        assert_eq!(s.ids().unwrap().len(), 2);
        s.each(&[id], "UPDATE clips SET deleted=NULL WHERE id=?1").unwrap();
        assert_eq!(s.ids().unwrap().len(), 3);
        s.add(&Clip { text: "Tr0ub4dor&3x".into(), created: 5, used: 5, ..Default::default() }).unwrap();
        s.prune(0, 1).unwrap();
        assert_eq!(s.ids().unwrap().len(), 3);
    }
}

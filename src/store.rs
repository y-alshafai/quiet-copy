//! The history database. One SQLite file holds clips, images, tags and settings, so a backup is one file.
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type Res<T> = Result<T, String>;
pub fn e(x: impl std::fmt::Display) -> String { x.to_string() }

pub const APP_ID: i32 = 0x4247_4C53;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS clips(
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN('text','image','files')), hash BLOB NOT NULL UNIQUE,
  app TEXT NOT NULL DEFAULT '', title TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '',
  starred INTEGER NOT NULL DEFAULT 0, secret INTEGER NOT NULL DEFAULT 0, w INTEGER NOT NULL DEFAULT 0, h INTEGER NOT NULL DEFAULT 0,
  created INTEGER NOT NULL, used INTEGER NOT NULL, deleted INTEGER, thumb BLOB, text TEXT NOT NULL DEFAULT '', html BLOB, image BLOB);
CREATE INDEX IF NOT EXISTS clips_used ON clips(used DESC);
CREATE TABLE IF NOT EXISTS tags(id INTEGER PRIMARY KEY, name TEXT NOT NULL, key TEXT NOT NULL UNIQUE, color INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS clip_tags(clip INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE, tag INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE, PRIMARY KEY(clip,tag)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS apps(name TEXT PRIMARY KEY, exe TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY CHECK(id=1), json TEXT NOT NULL);";

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind { #[default] Text, Image, Files }
impl Kind {
    pub fn name(self) -> &'static str { match self { Kind::Text => "text", Kind::Image => "image", Kind::Files => "files" } }
    pub fn from(s: &str) -> Kind { match s { "image" => Kind::Image, "files" => Kind::Files, _ => Kind::Text } }
}

/// A complete clip, as captured, pasted, imported or exported. File clips keep one path per line in `text`.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Clip {
    pub kind: Kind, pub text: String, pub html: Option<Vec<u8>>, pub image: Option<Vec<u8>>, pub w: i32, pub h: i32,
    pub app: String, pub title: String, pub note: String, pub starred: bool, pub created: i64, pub used: i64, pub tags: Vec<String>,
}

/// What the list shows. The full text stays in the database.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: i64, pub kind: Kind, pub text: String, pub ty: crate::text::Kind, pub w: i32, pub h: i32, pub app: String,
    pub note: String, pub starred: bool, pub secret: bool, pub used: i64, pub tags: Vec<(String, u8)>,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize, Default)]
pub enum Filter { #[default] All, Starred, Text, Links, Images, Files, Notes }
/// A clip that is one web address. The same rule as `text::detect`, for counting without reading every clip.
const LINK: &str = "(kind='text' AND ltrim(substr(text,1,40),char(9,10,13,32)) LIKE 'http%://%' AND trim(text,char(9,10,13,32)) NOT GLOB '*['||char(9,10,13,32)||']*')";

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: u8, pub limit: u32, pub copy_only: bool, pub plain: bool, pub follow: bool, pub mask: bool, pub secret_hours: u32,
    pub keep_filter: bool, pub filter: Filter, pub auto_backup: bool, pub hotkey: (u32, u32), pub excluded: Vec<String>,
    pub rect: Option<(i32, i32, i32, i32)>,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { theme: 0, limit: 500, copy_only: false, plain: false, follow: false, mask: true, secret_hours: 0, keep_filter: false,
            filter: Filter::All, auto_backup: true, hotkey: (0, 0), excluded: vec![], rect: None }
    }
}

pub fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) }

/// Clips that may be removed to save room.
const KEEP: &str = "starred=0 AND note='' AND id NOT IN(SELECT clip FROM clip_tags)";
const DB: &str = "history.db";
const POINTER: &str = "data-folder.txt";

/// The folder with the history: the standard one, or the one its pointer file names.
pub fn data_folder(home: &Path) -> PathBuf {
    std::fs::read_to_string(home.join(POINTER)).ok().map(|t| PathBuf::from(t.trim())).filter(|p| p.is_absolute()).unwrap_or(home.into())
}
pub fn set_data_folder(home: &Path, dir: &Path) -> Res<()> {
    let p = home.join(POINTER);
    if dir == home { return match std::fs::remove_file(&p) { Err(x) if x.kind() != std::io::ErrorKind::NotFound => Err(e(x)), _ => Ok(()) }; }
    std::fs::create_dir_all(home).map_err(e)?;
    let tmp = p.with_extension("part");
    std::fs::write(&tmp, dir.to_str().ok_or("Windows cannot store this folder name")?).map_err(e)?;
    std::fs::rename(&tmp, &p).map_err(e)
}
pub fn has_history(dir: &Path) -> bool { dir.join(DB).exists() }

/// Refuses anything that is not an undamaged Quiet Copy history.
fn check(file: &Path) -> Res<()> {
    let src = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(e)?;
    let id: i32 = src.query_row("PRAGMA application_id", [], |r| r.get(0)).map_err(|_| "This is not a Quiet Copy history")?;
    let v: i32 = src.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(e)?;
    if id != APP_ID || v != 1 { return Err("This is not a Quiet Copy history".into()); }
    let ok: String = src.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map_err(e)?;
    if ok == "ok" { Ok(()) } else { Err("The history file is damaged, nothing was changed".into()) }
}

pub struct Store { pub db: Connection, pub dir: PathBuf }

impl Store {
    pub fn open(dir: &Path) -> Res<Store> {
        std::fs::create_dir_all(dir).map_err(e)?;
        let db = Connection::open(dir.join(DB)).map_err(e)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(e)?;
        // A small page cache: the history is read when the window opens, not kept in memory.
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA cache_size=-512;").map_err(e)?;
        db.execute_batch(SCHEMA).map_err(e)?;
        db.execute_batch(&format!("PRAGMA application_id={APP_ID}; PRAGMA user_version=1;")).map_err(e)?;
        let s = Store { db, dir: dir.into() };
        if s.count("SELECT count(*) FROM settings")? == 0 {
            s.save_settings(&Settings::default())?;
            for (i, t) in ["work", "personal", "code", "ideas"].iter().enumerate() { s.tag_id(t, Some(i as u8))?; }
        }
        Ok(s)
    }
    /// Opens a history that is already there, never an empty new one.
    pub fn open_existing(dir: &Path) -> Res<Store> {
        if !has_history(dir) { return Err("The folder or its drive is not available".into()); }
        check(&dir.join(DB))?;
        Store::open(dir)
    }
    pub fn count(&self, sql: &str) -> Res<i64> { self.db.query_row(sql, [], |r| r.get(0)).map_err(e) }

    pub fn settings(&self) -> Settings {
        self.db.query_row("SELECT json FROM settings", [], |r| r.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
    }
    pub fn save_settings(&self, s: &Settings) -> Res<()> {
        self.db.execute("INSERT OR REPLACE INTO settings VALUES(1,?1)", [serde_json::to_string(s).map_err(e)?]).map(drop).map_err(e)
    }

    /// Adds a clip, or refreshes the one with the same content. Existing notes, stars and tags are never lost.
    pub fn add(&self, c: &Clip) -> Res<(i64, bool)> {
        let hash = crate::sys::sha256(&[c.kind.name().as_bytes(), c.text.as_bytes(), c.image.as_deref().unwrap_or(&[])]);
        let old: Option<i64> = self.db.query_row("SELECT id FROM clips WHERE hash=?1 AND deleted IS NULL", [&hash[..]], |r| r.get(0)).optional().map_err(e)?;
        let thumb = c.image.as_deref().and_then(crate::sys::thumb);
        let secret = c.kind == Kind::Text && crate::text::is_secret(&c.text);
        let id: i64 = self.db.prepare_cached(
            "INSERT INTO clips(kind,hash,app,title,note,starred,secret,w,h,created,used,text,html,image,thumb) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT(hash) DO UPDATE SET used=max(used,excluded.used), created=min(created,excluded.created), deleted=NULL,
               app=CASE WHEN excluded.app='' THEN app ELSE excluded.app END, title=CASE WHEN excluded.title='' THEN title ELSE excluded.title END,
               note=CASE WHEN note='' THEN excluded.note ELSE note END, starred=max(starred,excluded.starred), html=coalesce(excluded.html,html)
             RETURNING id").and_then(|mut q| q.query_row(params![c.kind.name(), &hash[..], c.app, c.title, c.note, c.starred, secret, c.w, c.h, c.created, c.used, c.text, c.html, c.image, thumb], |r| r.get(0))).map_err(e)?;
        for t in &c.tags { let tag = self.tag_id(t, None)?; self.set_tag(id, tag, true)?; }
        Ok((id, old.is_none()))
    }

    pub fn rows(&self, f: Filter, app: Option<&str>, tag: Option<i64>, search: &str, regex: bool) -> Res<Vec<Row>> {
        let mut words = Vec::new();
        let mut tags: Vec<i64> = tag.into_iter().collect();
        for w in search.split_whitespace() {
            let id = (!regex).then(|| w.strip_prefix('#')).flatten().filter(|t| !t.is_empty()).map(|t| self.find_tag(t)).transpose()?.flatten();
            match id { Some(id) => tags.push(id), None => words.push(w) }
        }
        let joined = words.join(" ");
        let text = if regex { search } else { &joined };
        let q = if text.is_empty() { None } else { Some(crate::text::Query::new(text, regex)?) };
        let cond = match f {
            Filter::All => "1", Filter::Starred => "starred=1", Filter::Text => &format!("kind='text' AND NOT {LINK}"), Filter::Links => LINK, Filter::Images => "kind='image'",
            Filter::Files => "kind='files'", Filter::Notes => "note<>''",
        };
        let mut st = self.db.prepare(&format!(
            "SELECT id,kind,w,h,app,title,note,starred,secret,used,{} FROM clips WHERE deleted IS NULL AND {cond} AND (?1 IS NULL OR app=?1) ORDER BY used DESC, id DESC",
            if q.is_some() { "text" } else { "substr(text,1,4000)" })).map_err(e)?;
        let all_tags = self.clip_tags()?;
        let mut it = st.query([app]).map_err(e)?;
        let mut out: Vec<(u8, Row)> = Vec::new();
        while let Some(r) = it.next().map_err(e)? {
            let id: i64 = r.get(0).map_err(e)?;
            let mine = all_tags.get(&id);
            if !tags.iter().all(|t| mine.is_some_and(|m| m.iter().any(|x| x.0 == *t))) { continue; }
            let text: String = r.get(10).map_err(e)?;
            let (app, title, note): (String, String, String) = (r.get(4).map_err(e)?, r.get(5).map_err(e)?, r.get(6).map_err(e)?);
            let rank = match &q {
                None => 0,
                Some(q) => { let Some(x) = q.rank(&format!("{text}\n{note}\n{app}\n{title}")) else { continue }; x }
            };
            let kind = Kind::from(&r.get::<_, String>(1).map_err(e)?);
            out.push((rank, Row {
                id, kind, w: r.get(2).map_err(e)?, h: r.get(3).map_err(e)?, app, note, starred: r.get(7).map_err(e)?, secret: r.get(8).map_err(e)?,
                used: r.get(9).map_err(e)?, ty: if kind == Kind::Text { crate::text::detect(&text) } else { crate::text::Kind::Plain },
                text: if kind == Kind::Files { file_names(&text) } else { crate::text::excerpt(&text, q.as_ref()) }, tags: mine.map(|m| m.iter().map(|t| (t.1.clone(), t.2)).collect()).unwrap_or_default(),
            }));
        }
        out.sort_by_key(|r| r.0); // stable, so equal ranks stay newest first
        Ok(out.into_iter().map(|r| r.1).collect())
    }

    #[allow(clippy::type_complexity)]
    fn clip_tags(&self) -> Res<std::collections::HashMap<i64, Vec<(i64, String, u8)>>> {
        let mut m = std::collections::HashMap::<_, Vec<_>>::new();
        let mut st = self.db.prepare_cached("SELECT clip,tag,name,color FROM clip_tags JOIN tags ON tags.id=tag ORDER BY name").map_err(e)?;
        let it = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(e)?;
        for x in it { let (c, t) = x.map_err(e)?; m.entry(c).or_default().push(t); }
        Ok(m)
    }

    pub fn clip(&self, id: i64) -> Res<Clip> {
        let mut c = self.db.query_row("SELECT kind,text,html,image,w,h,app,title,note,starred,created,used FROM clips WHERE id=?1", [id], |r| Ok(Clip {
            kind: Kind::from(&r.get::<_, String>(0)?), text: r.get(1)?, html: r.get(2)?, image: r.get(3)?, w: r.get(4)?, h: r.get(5)?, app: r.get(6)?,
            title: r.get(7)?, note: r.get(8)?, starred: r.get(9)?, created: r.get(10)?, used: r.get(11)?, tags: vec![] })).map_err(e)?;
        let mut st = self.db.prepare_cached("SELECT name FROM clip_tags JOIN tags ON tags.id=tag WHERE clip=?1 ORDER BY name").map_err(e)?;
        c.tags = st.query_map([id], |r| r.get(0)).map_err(e)?.collect::<Result<_, _>>().map_err(e)?;
        Ok(c)
    }
    pub fn thumb(&self, id: i64) -> Option<Vec<u8>> { self.db.query_row("SELECT thumb FROM clips WHERE id=?1", [id], |r| r.get(0)).ok()? }
    pub fn ids(&self) -> Res<Vec<i64>> {
        let mut st = self.db.prepare("SELECT id FROM clips WHERE deleted IS NULL ORDER BY used DESC, id DESC").map_err(e)?;
        let v = st.query_map([], |r| r.get(0)).map_err(e)?.collect::<Result<_, _>>().map_err(e); v
    }
    /// Counts per filter tab, in `Filter` order.
    pub fn counts(&self) -> Res<[i64; 7]> {
        self.db.query_row(&format!("SELECT count(*),ifnull(sum(starred),0),ifnull(sum(kind='text' AND NOT {LINK}),0),ifnull(sum({LINK}),0),ifnull(sum(kind='image'),0),ifnull(sum(kind='files'),0),ifnull(sum(note<>''),0) FROM clips WHERE deleted IS NULL"), [],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?])).map_err(e)
    }
    pub fn each(&self, ids: &[i64], sql: &str) -> Res<()> {
        let tx = self.db.unchecked_transaction().map_err(e)?;
        for id in ids { tx.execute(sql, [id]).map_err(e)?; }
        tx.commit().map_err(e)
    }
    pub fn touch(&self, id: i64) -> Res<()> { self.db.execute("UPDATE clips SET used=?1 WHERE id=?2", [now(), id]).map(drop).map_err(e) }
    pub fn set_note(&self, id: i64, note: &str) -> Res<()> { self.db.execute("UPDATE clips SET note=?1 WHERE id=?2", params![note.trim(), id]).map(drop).map_err(e) }

    pub fn tags(&self) -> Res<Vec<(i64, String, u8, i64)>> {
        let mut st = self.db.prepare_cached("SELECT id,name,color,(SELECT count(*) FROM clip_tags JOIN clips ON clips.id=clip WHERE tag=tags.id AND deleted IS NULL) FROM tags ORDER BY name").map_err(e)?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(e)?.collect::<Result<_, _>>().map_err(e); v
    }
    fn find_tag(&self, name: &str) -> Res<Option<i64>> {
        self.db.query_row("SELECT id FROM tags WHERE key=?1", [name.trim().to_lowercase()], |r| r.get(0)).optional().map_err(e)
    }
    pub fn tag_id(&self, name: &str, color: Option<u8>) -> Res<i64> {
        // A tag is one word, so `#tag` in the search box can always name it.
        let name = name.trim().trim_start_matches('#').split_whitespace().collect::<Vec<_>>().join("-");
        if name.is_empty() || name.chars().count() > 40 { return Err("A tag needs 1 to 40 characters".into()); }
        if let Some(id) = self.find_tag(&name)? { return Ok(id); }
        let c = color.unwrap_or((self.count("SELECT count(*) FROM tags")? % 8) as u8);
        self.db.query_row("INSERT INTO tags(name,key,color) VALUES(?1,?2,?3) RETURNING id", params![name, name.to_lowercase(), c.min(7)], |r| r.get(0)).map_err(e)
    }
    pub fn set_tag(&self, clip: i64, tag: i64, on: bool) -> Res<()> {
        self.db.execute(if on { "INSERT OR IGNORE INTO clip_tags VALUES(?1,?2)" } else { "DELETE FROM clip_tags WHERE clip=?1 AND tag=?2" }, [clip, tag]).map(drop).map_err(e)
    }

    pub fn apps(&self) -> Res<Vec<(String, i64)>> {
        let mut st = self.db.prepare_cached("SELECT app,count(*) FROM clips WHERE deleted IS NULL AND app<>'' GROUP BY app ORDER BY max(used) DESC").map_err(e)?;
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?.collect::<Result<_, _>>().map_err(e); v
    }
    pub fn set_exe(&self, app: &str, exe: &str) { let _ = self.db.execute("INSERT OR REPLACE INTO apps VALUES(?1,?2)", [app, exe]); }
    pub fn exe(&self, app: &str) -> Option<String> { self.db.query_row("SELECT exe FROM apps WHERE name=?1", [app], |r| r.get(0)).ok() }

    /// How many clips a limit would remove now.
    pub fn over(&self, limit: u32) -> Res<i64> {
        if limit == 0 { return Ok(0); }
        self.count(&format!("SELECT max(0,count(*)-{limit}) FROM clips WHERE {KEEP} AND deleted IS NULL"))
    }
    /// Removes the oldest clips over the limit. Starred, tagged and annotated clips always stay.
    pub fn prune(&self, limit: u32, secret_hours: u32) -> Res<()> {
        if limit > 0 {
            self.db.execute(&format!("DELETE FROM clips WHERE {KEEP} AND id IN(SELECT id FROM clips WHERE {KEEP} AND deleted IS NULL ORDER BY used DESC, id DESC LIMIT -1 OFFSET ?1)"), [limit]).map_err(e)?;
        }
        if secret_hours > 0 {
            self.db.execute(&format!("DELETE FROM clips WHERE secret=1 AND {KEEP} AND used<=?1"), [now() - secret_hours as i64 * 3600]).map_err(e)?;
        }
        Ok(())
    }
    pub fn purge_deleted(&self) -> Res<()> { self.db.execute("DELETE FROM clips WHERE deleted IS NOT NULL", []).map(drop).map_err(e) }

    pub fn backup(&self, to: &Path) -> Res<()> {
        let tmp = to.with_extension("part");
        let _ = std::fs::remove_file(&tmp);
        self.db.execute("VACUUM INTO ?1", [tmp.to_string_lossy()]).map_err(e)?;
        std::fs::rename(&tmp, to).map_err(e)
    }
    /// One backup a day, the last three kept.
    pub fn daily_backup(&self) -> Res<()> {
        let dir = self.dir.join("backups");
        std::fs::create_dir_all(&dir).map_err(e)?;
        let to = dir.join(format!("auto-{}.bgbackup", &crate::text::iso(now())[..10]));
        if to.exists() || self.count("SELECT count(*) FROM clips")? == 0 { return Ok(()); }
        self.backup(&to)?;
        let mut old: Vec<PathBuf> = std::fs::read_dir(&dir).map_err(e)?.flatten().map(|f| f.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("auto-"))).collect();
        old.sort();
        for p in old.iter().rev().skip(3) { let _ = std::fs::remove_file(p); }
        Ok(())
    }
    /// Copies the history and its backups to an empty place and checks the copy. Nothing is removed here.
    pub fn copy_to(&self, to: &Path) -> Res<Store> {
        std::fs::create_dir_all(to).map_err(e)?;
        if has_history(to) { return Err("This folder already has a history".into()); }
        let mut made = vec![to.join(DB)];
        let r = (|| {
            self.backup(&made[0])?;
            check(&made[0])?;
            let new = Store::open(to)?;
            for t in ["clips", "tags", "clip_tags", "apps", "settings"] {
                let q = format!("SELECT count(*) FROM {t}");
                if self.count(&q)? != new.count(&q)? { return Err("The copy was not complete, so nothing was moved".into()); }
            }
            for from in self.backups() {
                let dir = to.join("backups");
                std::fs::create_dir_all(&dir).map_err(e)?;
                let p = dir.join(from.file_name().unwrap_or_default());
                if p.exists() { return Err(format!("{} already exists", p.display())); }
                made.push(p.clone());
                std::fs::copy(&from, &p).map_err(e)?;
            }
            Ok(new)
        })();
        if r.is_err() { for p in &made { remove(p); } }
        r
    }
    fn backups(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.dir.join("backups")).map(|d| d.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|x| x == "bgbackup")).collect()).unwrap_or_default()
    }
    /// Deletes this history after it was copied elsewhere. False if something could not be deleted.
    pub fn remove(self) -> bool {
        let (dir, files) = (self.dir.clone(), self.backups());
        drop(self);
        for p in files.iter().chain([&dir.join(DB)]) { remove(p); }
        let _ = std::fs::remove_dir(dir.join("backups")); // only if nothing else is in it
        !has_history(&dir) && files.iter().all(|p| !p.exists())
    }
    /// Replaces everything with the backup in one transaction, after saving the current history next to it.
    pub fn restore(&self, from: &Path) -> Res<i64> {
        check(from)?;
        let dir = self.dir.join("backups");
        std::fs::create_dir_all(&dir).map_err(e)?;
        self.backup(&dir.join(format!("before-restore-{}.bgbackup", now())))?;
        self.db.execute("ATTACH ?1 AS src", [from.to_string_lossy()]).map_err(e)?;
        let r = (|| {
            let tx = self.db.unchecked_transaction()?;
            for t in ["clip_tags", "clips", "tags", "apps", "settings"] { tx.execute_batch(&format!("DELETE FROM main.{t}"))?; }
            for t in ["clips", "tags", "clip_tags", "apps", "settings"] { tx.execute_batch(&format!("INSERT INTO main.{t} SELECT * FROM src.{t}"))?; }
            tx.commit()
        })().map_err(e);
        let _ = self.db.execute_batch("DETACH src");
        r?;
        self.count("SELECT count(*) FROM clips WHERE deleted IS NULL")
    }
}

fn remove(p: &Path) { for x in ["", "-wal", "-shm"] { let _ = std::fs::remove_file(format!("{}{x}", p.display())); } }

fn file_names(paths: &str) -> String {
    let n: Vec<&str> = paths.lines().map(|p| p.trim_end_matches('\\').rsplit('\\').next().unwrap_or(p)).collect();
    let more = if n.len() > 3 { format!(" and {} more", n.len() - 3) } else { String::new() };
    n[..n.len().min(3)].join(", ") + &more
}

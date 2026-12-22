//! Pure text logic: content detection, secrets, transforms, search and dates.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Plain, Url, Email, Color(u32), Json, Code }

pub fn detect(s: &str) -> Kind {
    let t = s.trim();
    let one = !t.contains(char::is_whitespace);
    if one && (t.starts_with("http://") || t.starts_with("https://")) && t.len() > 10 { return Kind::Url; }
    if one && t.len() < 255 {
        if let Some((a, b)) = t.split_once('@') {
            let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "._%+-".contains(c));
            if ok(a) && ok(b) && b.contains('.') && !b.ends_with('.') { return Kind::Email; }
        }
    }
    if let Some(c) = color(t) { return Kind::Color(c); }
    if (t.starts_with('{') || t.starts_with('[')) && t.len() < 1_000_000 && serde_json::from_str::<serde_json::Value>(t).is_ok() { return Kind::Json; }
    let head: String = t.chars().take(4000).collect();
    let words = ["fn ", "function ", "const ", "let ", "var ", "def ", "class ", "import ", "#include", "public ", "return ", "SELECT ", "=> ", "</", "sudo ", "npm ", "git ", "<?php"];
    let hits = words.iter().filter(|w| head.contains(**w)).count()
        + ["{", "};", ");", "()", "==", "->", "::"].iter().filter(|w| head.contains(**w)).count();
    if hits >= 3 { Kind::Code } else { Kind::Plain }
}

/// `#rgb`, `#rrggbb` or `rgb(r, g, b)` as 0xRRGGBB.
fn color(t: &str) -> Option<u32> {
    if let Some(h) = t.strip_prefix('#') {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
        return match h.len() {
            3 => u32::from_str_radix(&h.chars().flat_map(|c| [c, c]).collect::<String>(), 16).ok(),
            6 => u32::from_str_radix(h, 16).ok(),
            _ => None,
        };
    }
    let inner = t.strip_prefix("rgb(")?.strip_suffix(')')?;
    let v: Vec<u8> = inner.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    (v.len() == 3).then(|| (v[0] as u32) << 16 | (v[1] as u32) << 8 | v[2] as u32)
}

/// Likely password, key, token or card number. Only used to mask it on screen and to expire it early.
pub fn is_secret(s: &str) -> bool {
    let t = s.trim();
    if t.contains("PRIVATE KEY-----") { return true; }
    let digits: Vec<u32> = t.chars().filter_map(|c| c.to_digit(10)).collect();
    if (13..=19).contains(&digits.len()) && t.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-') {
        let sum: u32 = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { let x = d * 2; if x > 9 { x - 9 } else { x } } else { *d }).sum();
        return sum % 10 == 0 && digits.iter().any(|d| *d != 0);
    }
    if t.contains(char::is_whitespace) || !(8..=512).contains(&t.chars().count()) { return false; }
    if ["sk-", "ghp_", "gho_", "ghs_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "AKIA", "AIza", "hf_", "npm_", "sk_live_"].iter().any(|p| t.starts_with(p)) && t.len() >= 16 { return true; }
    if t.starts_with("eyJ") && t.matches('.').count() == 2 { return true; }
    if t.len() > 64 || t.contains("://") || t.contains('\\') || t.contains('/') || t.starts_with("www.") || detect(t) != Kind::Plain { return false; }
    let has = |f: fn(&char) -> bool| t.chars().any(|c| f(&c));
    let symbol = t.chars().any(|c| "!@#$%^&*+=?~|".contains(c));
    has(|c| c.is_ascii_lowercase()) && has(|c| c.is_ascii_uppercase()) && has(|c| c.is_ascii_digit()) && symbol
}

pub const TRANSFORMS: [&str; 9] = ["UPPERCASE", "lowercase", "Title Case", "Trim whitespace", "Remove spaces", "Single line", "Sort lines", "Remove repeats", "Format JSON"];

pub fn transform(i: usize, s: &str) -> Option<String> {
    Some(match i {
        0 => s.to_uppercase(),
        1 => s.to_lowercase(),
        2 => {
            let mut start = true;
            s.chars().flat_map(|c| {
                let r: Vec<char> = if start { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
                start = !(c.is_alphanumeric() || c == '\'' || c == '’');
                r
            }).collect()
        }
        3 => s.trim().lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\r\n"),
        4 => s.replace([' ', '\u{a0}', '\u{202f}'], ""),
        5 => s.split_whitespace().collect::<Vec<_>>().join(" "),
        6 => { let mut l: Vec<&str> = s.lines().collect(); l.sort_by_cached_key(|x| (x.to_lowercase(), x.to_string())); l.join("\r\n") }
        7 => { let mut seen = std::collections::HashSet::new(); s.lines().filter(|l| seen.insert(*l)).collect::<Vec<_>>().join("\r\n") }
        8 => serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(s.trim()).ok()?).ok()?,
        _ => return None,
    })
}

/// One character folded for search: case, common accents, Arabic vowel signs and alef forms.
fn fold(c: char) -> Option<char> {
    let c = c.to_lowercase().next().unwrap_or(c);
    Some(match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' | 'ı' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' | 'ş' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
        'ى' => 'ي',
        'ة' => 'ه',
        '\u{300}'..='\u{36f}' | '\u{64b}'..='\u{652}' | '\u{640}' | '\u{670}' => return None,
        _ => c,
    })
}
pub fn fold_str(s: &str) -> String { s.chars().filter_map(fold).collect() }

/// Damerau-Levenshtein distance capped at `max`.
fn near(a: &[char], b: &[char], max: usize) -> bool {
    if a.len().abs_diff(b.len()) > max { return false; }
    let w = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * w];
    for i in 0..=a.len() { d[i * w] = i; }
    for j in 0..w { d[j] = j; }
    for i in 1..=a.len() {
        let mut best = usize::MAX;
        for j in 1..w {
            let cost = (a[i - 1] != b[j - 1]) as usize;
            let mut v = (d[(i - 1) * w + j] + 1).min(d[i * w + j - 1] + 1).min(d[(i - 1) * w + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] { v = v.min(d[(i - 2) * w + j - 2] + 1); }
            d[i * w + j] = v;
            best = best.min(v);
        }
        if best > max { return false; }
    }
    d[a.len() * w + b.len()] <= max
}

pub enum Query { Words(Vec<String>), Regex(regex_lite::Regex) }

impl Query {
    pub fn new(q: &str, regex: bool) -> Result<Self, String> {
        if regex {
            return regex_lite::RegexBuilder::new(q).case_insensitive(true).multi_line(true).build().map(Query::Regex).map_err(|e| e.to_string());
        }
        Ok(Query::Words(q.split_whitespace().map(fold_str).filter(|w| !w.is_empty()).collect()))
    }

    /// 0 = every word found as typed, 1 = found allowing a typo, None = no match.
    pub fn rank(&self, hay: &str) -> Option<u8> {
        let words = match self { Query::Regex(r) => return r.is_match(hay).then_some(0), Query::Words(w) => w };
        let f = fold_str(hay);
        let mut rank = 0;
        for w in words {
            if f.contains(w.as_str()) { continue; }
            let q: Vec<char> = w.chars().collect();
            let max = match q.len() { 0..=3 => return None, 4..=7 => 1, _ => 2 };
            // shortcut: typos are only looked for in the first 1,500 words of a clip, raise it if long clips are missed
            let hit = f.split(|c: char| !c.is_alphanumeric()).filter(|x| !x.is_empty()).take(1500).any(|x| near(&q, &x.chars().collect::<Vec<_>>(), max));
            if !hit { return None; }
            rank = 1;
        }
        Some(rank)
    }

    /// UTF-16 (start, length) ranges to highlight in `s`.
    pub fn marks(&self, s: &str) -> Vec<(u32, u32)> {
        let u16at = |b: usize| s[..b].encode_utf16().count() as u32;
        match self {
            Query::Regex(r) => r.find_iter(s).filter(|m| !m.is_empty()).take(20).map(|m| (u16at(m.start()), u16at(m.end()) - u16at(m.start()))).collect(),
            Query::Words(words) => {
                let mut chars = Vec::new();
                let mut pos = Vec::new();
                let mut at = 0u32;
                for c in s.chars() {
                    if let Some(f) = fold(c) { chars.push(f); pos.push(at); }
                    at += c.len_utf16() as u32;
                }
                pos.push(at);
                let mut out = Vec::new();
                for w in words {
                    let w: Vec<char> = w.chars().collect();
                    let mut i = 0;
                    while i + w.len() <= chars.len() && out.len() < 40 {
                        if chars[i..i + w.len()] == w[..] { out.push((pos[i], pos[i + w.len()] - pos[i])); i += w.len(); } else { i += 1; }
                    }
                }
                out
            }
        }
    }
}

/// A single-line excerpt, starting near the first match when there is one further in.
pub fn excerpt(s: &str, q: Option<&Query>) -> String {
    let flat = |s: &str, n: usize| -> String {
        let mut out = String::new();
        let mut gap = false;
        for c in s.chars() {
            if c.is_whitespace() || c.is_control() { gap = !out.is_empty(); continue; }
            if gap { out.push(' '); gap = false; }
            out.push(c);
            if out.len() >= n { break; }
        }
        out
    };
    let head = flat(s, 260);
    let Some(q) = q else { return head };
    if !q.marks(&head).is_empty() { return head; }
    let body: String = flat(s, 100_000);
    let Some((at, _)) = q.marks(&body).first().copied() else { return head };
    let units: Vec<u16> = body.encode_utf16().collect();
    let from = (at as usize).saturating_sub(24);
    format!("…{}", String::from_utf16_lossy(&units[from..units.len().min(from + 240)]).trim_matches('\u{fffd}'))
}

pub fn is_rtl(s: &str) -> bool {
    s.chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff))
}

pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}
pub fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}
pub fn iso(t: i64) -> String {
    let (y, m, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}
/// Reads `2026-12-22T10:00:00Z` and SQLite's `2026-12-22 10:00:00`, both UTC, or Unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    if let Ok(n) = s.trim().parse::<i64>() { return Some(n); }
    let n: Vec<i64> = s.trim().split(|c: char| !c.is_ascii_digit()).take(6).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (n.len() == 6 && (1..=12).contains(&n[1]) && (1..=31).contains(&n[2])).then(|| days(n[0], n[1], n[2]) * 86_400 + n[3] * 3600 + n[4] * 60 + n[5])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects() {
        assert_eq!(detect(" https://a.fr/x "), Kind::Url);
        assert_eq!(detect("demo@example.com"), Kind::Email);
        assert_eq!(detect("#E4572E"), Kind::Color(0xE4572E));
        assert_eq!(detect("rgb(1, 2, 3)"), Kind::Color(0x010203));
        assert_eq!(detect("{\"a\":1}"), Kind::Json);
        assert_eq!(detect("fn main() { let x = 1; foo(); }"), Kind::Code);
        assert_eq!(detect("Bonjour, à demain."), Kind::Plain);
    }
    #[test]
    fn secrets() {
        for s in ["Tr0ub4dor&3x", "ghp_0123456789abcdefABCDEF", "4242 4242 4242 4242", "-----BEGIN PRIVATE KEY-----"] { assert!(is_secret(s), "{s}"); }
        for s in ["hello world", "https://x.com/A1!b", "C:\\Users\\A1!", "2026-12-22", "demo@example.com", "Chapter12"] { assert!(!is_secret(s), "{s}"); }
    }
    #[test]
    fn search() {
        let q = |s| Query::new(s, false).unwrap();
        assert_eq!(q("invoice paris").rank("Paris: Invoice 12"), Some(0));
        assert_eq!(q("invioce").rank("the invoice"), Some(1));
        assert_eq!(q("cat").rank("the car"), None);
        assert_eq!(q("théorème").rank("THEOREME"), Some(0));
        assert_eq!(q("مرحبا").rank("مَرْحَبًا بك"), Some(0));
        assert_eq!(q("été").marks("L'Été"), vec![(2, 3)]);
        assert_eq!(Query::new(r"\d{3}", true).unwrap().rank("ab 123"), Some(0));
        assert!(Query::new("(", true).is_err());
        let long = format!("{} needle here", "word ".repeat(200));
        assert!(excerpt(&long, Some(&q("needle"))).contains("needle"));
        assert_eq!(excerpt(" a\r\n\t b ", None), "a b");
    }
    #[test]
    fn transforms() {
        assert_eq!(transform(2, "hELLO d'or").unwrap(), "Hello D'or");
        assert_eq!(transform(3, "  a   b \n c ").unwrap(), "a b\r\nc");
        assert_eq!(transform(7, "b\na\nb").unwrap(), "b\r\na");
        assert_eq!(transform(8, "{\"b\":1,\"a\":2}").unwrap(), "{\n  \"b\": 1,\n  \"a\": 2\n}");
        assert!(transform(8, "nope").is_none());
    }
    #[test]
    fn dates() {
        for t in [0, 951_782_400, 1_797_897_600, 4_102_444_799] { assert_eq!(parse_time(&iso(t)), Some(t)); }
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(parse_time("2026-12-22 10:00:00").map(iso).unwrap(), "2026-12-22T10:00:00Z");
    }
}

//! Query language: whitespace-separated terms, all of which must match (AND).
//!
//! ```text
//! foo bar            name contains foo and bar
//! "my file"          quoted term with spaces
//! *.rs  te?t*        wildcards (whole-name match)
//! src\main           contains a path separator: matches against the full path
//! !tmp               negation
//! ext:rs;toml        extension list
//! size:>10mb         size:<=1kb   size:1mb..5mb
//! dm:2024-05-01      dm:>2024-01-01   dm:<2023-06-30   dm:7d  (last 7 days)  dm:<30d (older)
//! file: folder:      restrict kind
//! path:projects      substring of the full path
//! regex:^v\d+        regular expression on the name
//! ```

use crate::shard::Shard;
use crate::timeutil;
use memchr::memmem::Finder;
use regex::{Regex, RegexBuilder};
use std::fmt;

#[derive(Debug)]
pub struct QueryError(pub String);

impl fmt::Display for QueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for QueryError {}

/// Human/agent readable summary of the query language (used by `fyndr syntax` and the MCP tool description).
pub const SYNTAX: &str = "\
Query syntax: space-separated terms, ALL must match (AND). Matches file/folder NAMES, not contents.
  foo              name contains foo (case-insensitive)
  \"two words\"      quoted phrase
  *.rs  te?t*      wildcards, matched against the whole name
  src\\main         a term containing \\ or / matches the full path
  !term            negate any term
  ext:rs;toml      extension list
  size:>10mb       size:<=1kb  size:1mb..5mb   (units b kb mb gb tb)
  dm:2024-05-01    dm:>2024-01-01  dm:<2023-06-30  (date modified)
  dm:7d            modified in the last 7 days (also 12h, 2w); dm:<30d = older than 30 days
  file:  folder:   restrict to files / folders
  path:text        substring of the full path
  regex:^v\\d+      regular expression on the name
Examples: `ext:pdf dm:30d`, `folder: node_modules`, `*.log size:>100mb`, `path:projects !ext:tmp`";

#[derive(Clone, Copy, Debug, Default)]
pub struct QueryOpts {
    pub case_sensitive: bool,
    /// Treat every plain term as a regular expression.
    pub regex: bool,
}

enum Pat {
    Sub(Finder<'static>),
    Re(Regex),
}

impl Pat {
    fn is_match(&self, hay: &str) -> bool {
        match self {
            Pat::Sub(f) => f.find(hay.as_bytes()).is_some(),
            Pat::Re(r) => r.is_match(hay),
        }
    }
}

enum Pred {
    File,
    Dir,
    Size(u64, u64),
    Mtime(i64, i64),
    Ext(Vec<String>),
    Name(Pat),
    Path(Pat),
    Not(Box<Pred>),
}

impl Pred {
    fn cost(&self) -> u8 {
        match self {
            Pred::File | Pred::Dir => 0,
            Pred::Size(..) | Pred::Mtime(..) => 1,
            Pred::Ext(_) => 2,
            Pred::Name(Pat::Sub(_)) => 3,
            Pred::Name(Pat::Re(_)) => 4,
            Pred::Path(_) => 5,
            Pred::Not(inner) => inner.cost(),
        }
    }
}

pub struct Query {
    preds: Vec<Pred>,
    case_sensitive: bool,
}

fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut started = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quote = !in_quote;
                started = true;
            }
            c if c.is_whitespace() && !in_quote => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

fn build_regex(p: &str, case_sensitive: bool) -> Result<Regex, QueryError> {
    RegexBuilder::new(p)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| QueryError(format!("invalid regex '{p}': {e}")))
}

fn glob_to_regex(g: &str) -> String {
    let mut out = String::from("^");
    for c in g.chars() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => out.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out.push('$');
    out
}

fn make_pat(s: &str, regex: bool, is_path: bool, cs: bool) -> Result<Pat, QueryError> {
    if regex {
        return Ok(Pat::Re(build_regex(s, cs)?));
    }
    if s.contains(['*', '?']) {
        return Ok(Pat::Re(build_regex(&glob_to_regex(s), cs)?));
    }
    let mut needle = if cs { s.to_owned() } else { s.to_lowercase() };
    if is_path && cfg!(windows) {
        needle = needle.replace('/', "\\");
    }
    Ok(Pat::Sub(Finder::new(needle.as_bytes()).into_owned()))
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mult: u64 = match unit.trim() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return None,
    };
    Some((n * mult as f64) as u64)
}

fn size_range(v: &str) -> Result<(u64, u64), QueryError> {
    let bad = || QueryError(format!("invalid size '{v}'"));
    if let Some((a, b)) = v.split_once("..") {
        let lo = if a.is_empty() { 0 } else { parse_size(a).ok_or_else(bad)? };
        let hi = if b.is_empty() { u64::MAX } else { parse_size(b).ok_or_else(bad)? };
        return Ok((lo, hi));
    }
    for (op, f) in [
        (">=", 0u8),
        ("<=", 1),
        (">", 2),
        ("<", 3),
        ("=", 4),
    ] {
        if let Some(rest) = v.strip_prefix(op) {
            let n = parse_size(rest).ok_or_else(bad)?;
            return Ok(match f {
                0 => (n, u64::MAX),
                1 => (0, n),
                2 => (n.saturating_add(1), u64::MAX),
                3 => (0, n.saturating_sub(1)),
                _ => (n, n),
            });
        }
    }
    let n = parse_size(v).ok_or_else(bad)?;
    Ok((n, n))
}

fn parse_relative(s: &str) -> Option<i64> {
    let unit = s.chars().last()?;
    let n: i64 = s[..s.len() - unit.len_utf8()].parse().ok()?;
    let mult = match unit.to_ascii_lowercase() {
        'h' => 3600,
        'd' => 86_400,
        'w' => 7 * 86_400,
        _ => return None,
    };
    Some(n * mult)
}

fn mtime_range(v: &str, now: i64) -> Result<(i64, i64), QueryError> {
    let bad = || QueryError(format!("invalid date '{v}' (use YYYY-MM-DD, A..B, or 7d/12h/2w)"));
    const DAY: i64 = 86_400;
    if let Some((a, b)) = v.split_once("..") {
        let lo = timeutil::parse_date(a).ok_or_else(bad)?;
        let hi = timeutil::parse_date(b).ok_or_else(bad)?;
        return Ok((lo, hi + DAY - 1));
    }
    let (op, rest) = ["<=", ">=", "<", ">", "="]
        .iter()
        .find_map(|op| v.strip_prefix(op).map(|r| (*op, r)))
        .unwrap_or(("", v));
    if let Some(secs) = parse_relative(rest) {
        return Ok(if op == "<" { (i64::MIN, now - secs) } else { (now - secs, i64::MAX) });
    }
    let d = timeutil::parse_date(rest).ok_or_else(bad)?;
    Ok(match op {
        ">=" => (d, i64::MAX),
        ">" => (d + DAY, i64::MAX),
        "<=" => (i64::MIN, d + DAY - 1),
        "<" => (i64::MIN, d - 1),
        _ => (d, d + DAY - 1),
    })
}

fn parse_token(tok: &str, o: QueryOpts, now: i64) -> Result<Option<Pred>, QueryError> {
    let (neg, body) = match tok.strip_prefix('!') {
        Some(r) => (true, r),
        None => (false, tok),
    };
    if body.is_empty() {
        return Ok(None);
    }
    let mut pred = None;
    if let Some((k, v)) = body.split_once(':') {
        pred = match k.to_ascii_lowercase().as_str() {
            "ext" => Some(Pred::Ext(
                v.split(';')
                    .map(|e| e.trim_start_matches('.').to_lowercase())
                    .filter(|e| !e.is_empty())
                    .collect(),
            )),
            "size" => {
                let (lo, hi) = size_range(v)?;
                Some(Pred::Size(lo, hi))
            }
            "dm" | "modified" => {
                let (lo, hi) = mtime_range(v, now)?;
                Some(Pred::Mtime(lo, hi))
            }
            "file" | "files" => Some(Pred::File),
            "folder" | "folders" | "dir" => Some(Pred::Dir),
            "path" => Some(Pred::Path(make_pat(v, o.regex, true, o.case_sensitive)?)),
            "regex" => Some(Pred::Name(Pat::Re(build_regex(v, o.case_sensitive)?))),
            "name" => Some(Pred::Name(make_pat(v, o.regex, false, o.case_sensitive)?)),
            _ => None,
        };
    }
    let pred = match pred {
        Some(p) => p,
        None if body.contains(['\\', '/']) => {
            Pred::Path(make_pat(body, o.regex, true, o.case_sensitive)?)
        }
        None => Pred::Name(make_pat(body, o.regex, false, o.case_sensitive)?),
    };
    Ok(Some(if neg { Pred::Not(Box::new(pred)) } else { pred }))
}

impl Query {
    pub fn parse(input: &str, opts: QueryOpts) -> Result<Query, QueryError> {
        let now = timeutil::now_unix();
        let mut preds = Vec::new();
        for tok in tokenize(input) {
            if let Some(p) = parse_token(&tok, opts, now)? {
                preds.push(p);
            }
        }
        preds.sort_by_key(Pred::cost);
        Ok(Query { preds, case_sensitive: opts.case_sensitive })
    }

    pub fn is_empty(&self) -> bool {
        self.preds.is_empty()
    }

    pub fn matches(&self, shard: &Shard, id: u32) -> bool {
        self.preds.iter().all(|p| self.eval(p, shard, id))
    }

    fn eval(&self, p: &Pred, s: &Shard, id: u32) -> bool {
        match p {
            Pred::File => !s.is_dir(id),
            Pred::Dir => s.is_dir(id),
            Pred::Size(lo, hi) => !s.is_dir(id) && (*lo..=*hi).contains(&s.size(id)),
            Pred::Mtime(lo, hi) => (*lo..=*hi).contains(&s.mtime(id)),
            Pred::Ext(list) => {
                if s.is_dir(id) {
                    return false;
                }
                let lower = s.lower(id);
                let ext = lower.rfind('.').map_or("", |i| &lower[i + 1..]);
                list.iter().any(|e| e == ext)
            }
            Pred::Name(pat) => {
                let hay = match pat {
                    Pat::Sub(_) if !self.case_sensitive => s.lower(id),
                    _ => s.name(id),
                };
                pat.is_match(hay)
            }
            Pred::Path(pat) => {
                let path = s.path_string(id);
                match pat {
                    Pat::Sub(_) if !self.case_sensitive => pat.is_match(&path.to_lowercase()),
                    _ => pat.is_match(&path),
                }
            }
            Pred::Not(inner) => !self.eval(inner, s, id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shard::{Excludes, Shard};
    use std::fs;
    use std::sync::atomic::AtomicU64;

    fn hits(shard: &Shard, q: &str) -> Vec<String> {
        let q = Query::parse(q, QueryOpts::default()).unwrap();
        let mut v: Vec<String> = (0..shard.len() as u32)
            .filter(|&i| q.matches(shard, i))
            .map(|i| shard.name(i).to_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn query_semantics() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        fs::create_dir_all(r.join("proj/src")).unwrap();
        fs::write(r.join("proj/src/Main.RS"), vec![0u8; 2048]).unwrap();
        fs::write(r.join("proj/readme.md"), "hi").unwrap();
        fs::write(r.join("proj/İstanbul.txt"), "x").unwrap();
        let s = Shard::scan(r, &Excludes::default(), &AtomicU64::new(0)).unwrap();

        assert_eq!(hits(&s, "main"), ["Main.RS"]); // case-insensitive
        assert_eq!(hits(&s, "ext:rs"), ["Main.RS"]);
        assert_eq!(hits(&s, "*.md"), ["readme.md"]); // wildcard is anchored
        assert_eq!(hits(&s, "file: !ext:rs !ext:md"), ["İstanbul.txt"]);
        assert_eq!(hits(&s, "folder: proj"), ["proj"]);
        assert_eq!(hits(&s, "size:>1kb"), ["Main.RS"]);
        assert_eq!(hits(&s, "size:1kb..4kb"), ["Main.RS"]);
        assert_eq!(hits(&s, "proj/src main"), ["Main.RS"]); // separator => path match
        assert_eq!(hits(&s, "regex:^read"), ["readme.md"]);
        assert_eq!(hits(&s, "dm:1d ext:md"), ["readme.md"]);
        assert!(hits(&s, "dm:<2000-01-01").is_empty());
        assert!(Query::parse("size:big", QueryOpts::default()).is_err());
        assert!(Query::parse("regex:(", QueryOpts::default()).is_err());
        let cs = QueryOpts { case_sensitive: true, regex: false };
        let q = Query::parse("main", cs).unwrap();
        assert!(!(0..s.len() as u32).any(|i| q.matches(&s, i)));
    }
}

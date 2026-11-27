//! One indexed root: a flat, parent-linked arena of entries.
//!
//! Invariant: an entry's `parent` index is always lower than its own index, so
//! forward passes can propagate deletion to descendants and compaction can
//! remap parents in a single sweep.

use crate::timeutil::now_unix;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

pub const NO_PARENT: u32 = u32::MAX;
const DIR: u8 = 1;
const DEAD: u8 = 2;

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
struct Entry {
    parent: u32,
    name_off: u32,
    lower_off: u32,
    name_len: u16,
    lower_len: u16,
    flags: u8,
    size: u64,
    mtime: i64,
}

/// Names that are skipped while scanning (compared case-insensitively).
#[derive(Clone, Debug, Default)]
pub struct Excludes(HashSet<String>);

impl Excludes {
    pub fn new(names: &[String]) -> Self {
        Self(names.iter().map(|n| n.to_lowercase()).collect())
    }

    pub fn skip(&self, name: &str) -> bool {
        !self.0.is_empty() && self.0.contains(&name.to_lowercase())
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Shard {
    pub root: PathBuf,
    pub scanned_at: i64,
    names: String,
    lower: String,
    entries: Vec<Entry>,
    dead: usize,
    #[serde(skip)]
    lookup: Option<HashMap<u64, u32>>,
}

struct Node {
    name: String,
    is_dir: bool,
    recurse: bool,
    size: u64,
    mtime: i64,
    children: Vec<Node>,
}

static POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .stack_size(16 << 20)
        .thread_name(|i| format!("fyndr-scan-{i}"))
        .build()
        .expect("failed to build scan thread pool")
});

fn is_reparse(md: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        md.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        md.file_type().is_symlink()
    }
}

fn mtime_of(md: &fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn read_dir_nodes(dir: &Path, ex: &Excludes, progress: &AtomicU64) -> Vec<Node> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if ex.skip(&name) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        let is_dir = md.is_dir();
        nodes.push(Node {
            recurse: is_dir && !is_reparse(&md),
            is_dir,
            size: if is_dir { 0 } else { md.len() },
            mtime: mtime_of(&md),
            name,
            children: Vec::new(),
        });
    }
    progress.fetch_add(nodes.len() as u64, Ordering::Relaxed);
    nodes.par_iter_mut().filter(|n| n.recurse).for_each(|n| {
        n.children = read_dir_nodes(&dir.join(&n.name), ex, progress);
    });
    nodes
}

fn key(parent: u32, lower: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (parent as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for b in lower.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

impl Shard {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            scanned_at: 0,
            names: String::new(),
            lower: String::new(),
            entries: Vec::new(),
            dead: 0,
            lookup: None,
        }
    }

    /// Scan `root` in parallel. Junctions and symlinks are listed but not followed.
    pub fn scan(root: &Path, ex: &Excludes, progress: &AtomicU64) -> io::Result<Shard> {
        let md = fs::metadata(root)?;
        if !md.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{} is not a directory", root.display()),
            ));
        }
        let nodes = POOL.install(|| read_dir_nodes(root, ex, progress));
        let mut shard = Shard::new(root.to_path_buf());
        let rid = shard.push(NO_PARENT, &root.to_string_lossy(), true, 0, mtime_of(&md));
        shard.attach(rid, nodes);
        shard.scanned_at = now_unix();
        Ok(shard)
    }

    fn attach(&mut self, parent: u32, nodes: Vec<Node>) {
        let mut stack = vec![(parent, nodes)];
        while let Some((pid, nodes)) = stack.pop() {
            for n in nodes {
                let id = self.push(pid, &n.name, n.is_dir, n.size, n.mtime);
                if !n.children.is_empty() {
                    stack.push((id, n.children));
                }
            }
        }
    }

    fn push(&mut self, parent: u32, name: &str, is_dir: bool, size: u64, mtime: i64) -> u32 {
        let lower = name.to_lowercase();
        self.push_raw(parent, name, &lower, is_dir, size, mtime)
    }

    fn push_raw(
        &mut self,
        parent: u32,
        name: &str,
        lower: &str,
        is_dir: bool,
        size: u64,
        mtime: i64,
    ) -> u32 {
        let off = |s: &String| u32::try_from(s.len()).expect("index name arena exceeds 4 GiB");
        let entry = Entry {
            parent,
            name_off: off(&self.names),
            lower_off: off(&self.lower),
            name_len: u16::try_from(name.len()).unwrap_or(u16::MAX),
            lower_len: u16::try_from(lower.len()).unwrap_or(u16::MAX),
            flags: if is_dir { DIR } else { 0 },
            size,
            mtime,
        };
        // Names beyond u16::MAX bytes cannot exist on supported filesystems; clamp defensively on a char boundary.
        let name = clamp(name, entry.name_len as usize);
        let lower = clamp(lower, entry.lower_len as usize);
        self.names.push_str(name);
        self.lower.push_str(lower);
        let id = u32::try_from(self.entries.len()).expect("index exceeds u32 entries");
        self.entries.push(entry);
        id
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn live_count(&self) -> usize {
        self.entries.len() - self.dead
    }

    pub fn alive(&self, id: u32) -> bool {
        self.entries[id as usize].flags & DEAD == 0
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.entries[id as usize].flags & DIR != 0
    }

    pub fn size(&self, id: u32) -> u64 {
        self.entries[id as usize].size
    }

    pub fn mtime(&self, id: u32) -> i64 {
        self.entries[id as usize].mtime
    }

    pub fn name(&self, id: u32) -> &str {
        let e = &self.entries[id as usize];
        &self.names[e.name_off as usize..e.name_off as usize + e.name_len as usize]
    }

    pub fn lower(&self, id: u32) -> &str {
        let e = &self.entries[id as usize];
        &self.lower[e.lower_off as usize..e.lower_off as usize + e.lower_len as usize]
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let mut parts = Vec::new();
        let mut cur = id;
        loop {
            parts.push(cur);
            let p = self.entries[cur as usize].parent;
            if p == NO_PARENT {
                break;
            }
            cur = p;
        }
        let mut out = PathBuf::new();
        for &i in parts.iter().rev() {
            out.push(self.name(i));
        }
        out
    }

    pub fn path_string(&self, id: u32) -> String {
        self.path(id).to_string_lossy().into_owned()
    }

    fn root_lower(&self) -> String {
        self.root
            .to_string_lossy()
            .to_lowercase()
            .trim_end_matches(is_sep)
            .to_owned()
    }

    /// Lower-cased components of `path` below the root, or `None` if outside it.
    fn relative_lower(&self, path: &Path) -> Option<Vec<String>> {
        let p = path.to_string_lossy().to_lowercase();
        let r = self.root_lower();
        let rest = p.strip_prefix(&r)?;
        if !rest.is_empty() && !rest.starts_with(is_sep) {
            return None;
        }
        Some(
            rest.split(is_sep)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        )
    }

    pub fn owns(&self, path: &Path) -> bool {
        self.relative_lower(path).is_some()
    }

    fn ensure_lookup(&mut self) {
        if self.lookup.is_some() {
            return;
        }
        let mut map = HashMap::with_capacity(self.entries.len());
        for id in 1..self.entries.len() as u32 {
            let e = self.entries[id as usize];
            let mut k = key(e.parent, self.lower(id));
            while map.contains_key(&k) {
                k = k.wrapping_add(1);
            }
            map.insert(k, id);
        }
        self.lookup = Some(map);
    }

    fn find_child(&self, parent: u32, lower: &str) -> Option<u32> {
        let map = self.lookup.as_ref()?;
        let mut k = key(parent, lower);
        while let Some(&id) = map.get(&k) {
            if self.entries[id as usize].parent == parent && self.lower(id) == lower && self.alive(id) {
                return Some(id);
            }
            k = k.wrapping_add(1);
        }
        None
    }

    fn register(&mut self, id: u32) {
        let e = self.entries[id as usize];
        let mut k = key(e.parent, self.lower(id));
        let map = self.lookup.as_mut().expect("lookup built before register");
        while map.contains_key(&k) {
            k = k.wrapping_add(1);
        }
        map.insert(k, id);
    }

    fn mark_dead(&mut self, id: u32) {
        self.entries[id as usize].flags |= DEAD;
        self.dead += 1;
        for i in id as usize + 1..self.entries.len() {
            let p = self.entries[i].parent;
            if self.entries[i].flags & DEAD == 0
                && p != NO_PARENT
                && self.entries[p as usize].flags & DEAD != 0
            {
                self.entries[i].flags |= DEAD;
                self.dead += 1;
            }
        }
    }

    /// Bring the index in line with the filesystem for a single changed path.
    /// Returns true if the index changed. Paths whose parent is not indexed are ignored.
    pub fn reconcile(&mut self, path: &Path, ex: &Excludes) -> bool {
        let Some(rel) = self.relative_lower(path) else {
            return false;
        };
        let Some((last, dirs)) = rel.split_last() else {
            return false;
        };
        self.ensure_lookup();
        let mut parent = 0u32;
        for comp in dirs {
            match self.find_child(parent, comp) {
                Some(id) => parent = id,
                None => return false,
            }
        }
        let existing = self.find_child(parent, last);
        let md = fs::symlink_metadata(path).ok();

        let Some(md) = md else {
            return match existing {
                Some(id) => {
                    self.mark_dead(id);
                    true
                }
                None => false,
            };
        };
        let name = match path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => return false,
        };
        if ex.skip(&name) {
            return false;
        }
        let is_dir = md.is_dir();
        let size = if is_dir { 0 } else { md.len() };
        let mtime = mtime_of(&md);

        if let Some(id) = existing {
            if self.is_dir(id) == is_dir {
                let e = &mut self.entries[id as usize];
                let changed = e.size != size || e.mtime != mtime;
                e.size = size;
                e.mtime = mtime;
                return changed;
            }
            self.mark_dead(id);
        }
        let id = self.push(parent, &name, is_dir, size, mtime);
        self.register(id);
        if is_dir && !is_reparse(&md) {
            let nodes = read_dir_nodes(path, ex, &AtomicU64::new(0));
            let first_new = self.entries.len() as u32;
            self.attach(id, nodes);
            for child in first_new..self.entries.len() as u32 {
                self.register(child);
            }
        }
        true
    }

    /// True when enough tombstones accumulated that rebuilding pays off.
    pub fn needs_compaction(&self) -> bool {
        self.dead > 1024 && self.dead * 4 > self.entries.len()
    }

    pub fn compact(&mut self) {
        if self.dead == 0 {
            return;
        }
        let mut fresh = Shard::new(self.root.clone());
        fresh.scanned_at = self.scanned_at;
        let mut remap = vec![NO_PARENT; self.entries.len()];
        for i in 0..self.entries.len() as u32 {
            if !self.alive(i) {
                continue;
            }
            let e = self.entries[i as usize];
            let parent = if e.parent == NO_PARENT { NO_PARENT } else { remap[e.parent as usize] };
            remap[i as usize] =
                fresh.push_raw(parent, self.name(i), self.lower(i), e.flags & DIR != 0, e.size, e.mtime);
        }
        *self = fresh;
    }
}

fn clamp(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scan(dir: &Path) -> Shard {
        Shard::scan(dir, &Excludes::default(), &AtomicU64::new(0)).unwrap()
    }

    fn paths(s: &Shard) -> Vec<String> {
        let mut v: Vec<String> = (0..s.len() as u32)
            .filter(|&i| s.alive(i))
            .map(|i| {
                s.path(i)
                    .strip_prefix(&s.root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn scan_and_reconcile_create_modify_delete_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/one.txt"), "1").unwrap();
        fs::write(root.join("a/b/two.txt"), "22").unwrap();

        let mut s = scan(root);
        assert_eq!(paths(&s), ["", "a", "a/b", "a/b/two.txt", "a/one.txt"]);
        let ex = Excludes::default();

        // create a file and a whole new directory tree
        fs::write(root.join("a/new.txt"), "x").unwrap();
        fs::create_dir_all(root.join("c/d")).unwrap();
        fs::write(root.join("c/d/deep.txt"), "x").unwrap();
        assert!(s.reconcile(&root.join("a/new.txt"), &ex));
        assert!(s.reconcile(&root.join("c"), &ex));
        assert!(paths(&s).contains(&"c/d/deep.txt".to_string()));
        assert!(paths(&s).contains(&"a/new.txt".to_string()));

        // rename a directory: old path vanishes with descendants, new one appears with them
        fs::rename(root.join("a"), root.join("z")).unwrap();
        assert!(s.reconcile(&root.join("a"), &ex));
        assert!(s.reconcile(&root.join("z"), &ex));
        let p = paths(&s);
        assert!(!p.iter().any(|x| x.starts_with("a/") || x == "a"), "{p:?}");
        assert!(p.contains(&"z/b/two.txt".to_string()), "{p:?}");

        // deleting a file, then compaction preserves the rest with valid parents
        fs::remove_file(root.join("z/one.txt")).unwrap();
        assert!(s.reconcile(&root.join("z/one.txt"), &ex));
        let before = paths(&s);
        s.compact();
        assert_eq!(s.dead, 0);
        assert_eq!(paths(&s), before);

        // paths outside the root or with unknown parents are ignored
        assert!(!s.reconcile(&root.join("nope/x.txt"), &ex));
    }
}

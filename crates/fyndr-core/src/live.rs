//! A shared, optionally self-updating index: scanning, filesystem watching, persistence.

use crate::db::Database;
use crate::paths;
use crate::shard::{Excludes, Shard};
use anyhow::Result;
use notify::{EventKind, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::time::{Duration, Instant};

const SAVE_INTERVAL: Duration = Duration::from_secs(30);
const QUIET: Duration = Duration::from_millis(400);
const MAX_BATCH_AGE: Duration = Duration::from_secs(3);

struct Inner {
    db: RwLock<Database>,
    index_path: PathBuf,
    generation: AtomicU64,
    scanning: AtomicBool,
    scanned: AtomicU64,
    dirty: AtomicBool,
}

/// Cheap-to-clone handle. Background watcher threads stop once every handle is dropped.
#[derive(Clone)]
pub struct Live(Arc<Inner>);

pub struct IndexReport {
    pub entries: usize,
    pub errors: Vec<String>,
    pub elapsed: Duration,
}

impl Live {
    /// Load the index at `index_path` if present; otherwise start empty.
    pub fn open(index_path: PathBuf) -> Live {
        let db = Database::load(&index_path).unwrap_or_default();
        Live(Arc::new(Inner {
            db: RwLock::new(db),
            index_path,
            generation: AtomicU64::new(1),
            scanning: AtomicBool::new(false),
            scanned: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
        }))
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Database> {
        self.0.db.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Database> {
        self.0.db.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Increments whenever search results may have changed.
    pub fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::Relaxed)
    }

    pub fn is_scanning(&self) -> bool {
        self.0.scanning.load(Ordering::Relaxed)
    }

    /// Entries seen by the scan in progress (or the last one).
    pub fn scanned(&self) -> u64 {
        self.0.scanned.load(Ordering::Relaxed)
    }

    pub fn index_path(&self) -> &std::path::Path {
        &self.0.index_path
    }

    fn bump(&self) {
        self.0.generation.fetch_add(1, Ordering::Relaxed);
        self.0.dirty.store(true, Ordering::Relaxed);
    }

    /// Scan `roots` (blocking), replacing the configured set, then persist.
    /// `None` keeps the current roots, falling back to the default drives.
    pub fn index(&self, roots: Option<Vec<PathBuf>>, excludes: Option<Vec<String>>) -> Result<IndexReport> {
        let start = Instant::now();
        let roots = match roots {
            Some(r) => r,
            None => {
                let current = self.read().roots();
                if current.is_empty() { paths::default_roots() } else { current }
            }
        };
        let roots = roots
            .iter()
            .map(|r| paths::normalize_root(r))
            .collect::<std::io::Result<Vec<_>>>()?;
        let ex_list = {
            let mut db = self.write();
            if let Some(e) = excludes {
                db.excludes = e;
            }
            db.excludes.clone()
        };
        let ex = Excludes::new(&ex_list);

        self.0.scanned.store(0, Ordering::Relaxed);
        self.0.scanning.store(true, Ordering::Relaxed);
        let mut errors = Vec::new();
        let mut ok_roots = Vec::new();
        for root in &roots {
            match Shard::scan(root, &ex, &self.0.scanned) {
                Ok(shard) => {
                    ok_roots.push(root.clone());
                    self.write().put_shard(shard);
                    self.bump();
                }
                Err(e) => errors.push(format!("{}: {e}", root.display())),
            }
        }
        self.0.scanning.store(false, Ordering::Relaxed);
        self.write().retain_roots(&ok_roots);
        self.bump();
        self.save()?;
        Ok(IndexReport { entries: self.read().entry_count(), errors, elapsed: start.elapsed() })
    }

    pub fn save(&self) -> Result<()> {
        self.0.dirty.store(false, Ordering::Relaxed);
        self.read().save(&self.0.index_path)
    }

    /// Keep the index current by watching every root. Returns immediately.
    pub fn watch(&self) {
        let roots = self.read().roots();
        let weak = Arc::downgrade(&self.0);
        std::thread::Builder::new()
            .name("fyndr-watch".into())
            .spawn(move || watch_loop(weak, roots))
            .expect("failed to spawn watcher thread");
    }
}

fn watch_loop(weak: Weak<Inner>, roots: Vec<PathBuf>) {
    let (tx, rx) = channel();
    let mut watcher = match notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    }) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("fyndr: filesystem watching unavailable: {e}");
            return;
        }
    };
    for root in &roots {
        if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
            eprintln!("fyndr: cannot watch {}: {e}", root.display());
        }
    }
    let data_dir = paths::data_dir();
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut first_pending: Option<Instant> = None;
    let mut rescan = false;
    let mut last_save = Instant::now();

    loop {
        let quiet = match rx.recv_timeout(QUIET) {
            Ok(Ok(ev)) => {
                rescan |= ev.need_rescan();
                if !matches!(ev.kind, EventKind::Access(_)) {
                    for p in ev.paths {
                        if !p.starts_with(&data_dir) {
                            pending.insert(p);
                            first_pending.get_or_insert_with(Instant::now);
                        }
                    }
                }
                false
            }
            Ok(Err(_)) => false,
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(inner) = weak.upgrade() else { return };
        let live = Live(inner);

        let overdue = first_pending.is_some_and(|t| t.elapsed() >= MAX_BATCH_AGE);
        if rescan && (quiet || overdue) {
            rescan = false;
            pending.clear();
            first_pending = None;
            let _ = live.index(None, None);
        } else if !pending.is_empty() && (quiet || overdue) {
            let mut changed = false;
            {
                let mut db = live.write();
                let ex = Excludes::new(&db.excludes);
                for p in pending.drain() {
                    if let Some(shard) = db.shards.iter_mut().find(|s| s.owns(&p)) {
                        changed |= shard.reconcile(&p, &ex);
                    }
                }
                for shard in db.shards.iter_mut().filter(|s| s.needs_compaction()) {
                    shard.compact();
                }
            }
            first_pending = None;
            if changed {
                live.bump();
            }
        }
        if live.0.dirty.load(Ordering::Relaxed) && last_save.elapsed() >= SAVE_INTERVAL {
            let _ = live.save();
            last_save = Instant::now();
        }
    }
}

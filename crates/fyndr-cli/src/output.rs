use fyndr_core::timeutil::{to_display, to_rfc3339};
use fyndr_core::{Database, Hit, SearchResult};
use serde_json::{Value, json};

pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

pub fn hit_json(h: &Hit) -> Value {
    json!({
        "path": h.path,
        "name": h.name,
        "type": if h.is_dir { "dir" } else { "file" },
        "size": h.size,
        "modified": to_rfc3339(h.modified),
    })
}

pub fn result_json(db: &Database, query: &str, offset: usize, res: &SearchResult) -> (Value, Vec<Hit>) {
    let hits = db.hits(&res.refs);
    let returned = hits.len();
    let v = json!({
        "query": query,
        "total": res.total,
        "returned": returned,
        "offset": offset,
        "truncated": offset + returned < res.total,
        "indexed_at": db.indexed_at().map(to_rfc3339),
        "results": hits.iter().map(hit_json).collect::<Vec<_>>(),
    });
    (v, hits)
}

pub fn text_line(h: &Hit) -> String {
    let size = if h.is_dir { "<DIR>".to_owned() } else { human_size(h.size) };
    format!("{:>9}  {}  {}", size, to_display(h.modified), h.path)
}

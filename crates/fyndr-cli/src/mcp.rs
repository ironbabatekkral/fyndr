//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0).

use crate::output::result_json;
use anyhow::Result;
use fyndr_core::{Live, Query, QueryOpts, SearchOpts, SortKey, paths};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

const SYNTAX: &str = "Query syntax: space-separated terms, all must match. \
`foo` name contains foo (case-insensitive); `*.rs` / `te?t*` wildcards match the whole name; \
a term containing \\ or / matches the full path; `!term` negates; `ext:rs;toml`; \
`size:>10mb` `size:1kb..5mb`; `dm:2024-05-01` `dm:>2024-01-01` `dm:7d` (modified in last 7 days) `dm:<30d` (older); \
`file:` / `folder:` restrict kind; `path:text` path substring; `regex:^v\\d+` regex on name; \"quoted phrase\".";

fn tools() -> Value {
    json!([
        {
            "name": "search_files",
            "description": format!("Instantly search file and folder NAMES across the indexed drives (not file contents). Far faster than walking the disk. {SYNTAX}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query, see syntax above."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "default": 50},
                    "offset": {"type": "integer", "minimum": 0, "default": 0},
                    "sort": {"type": "string", "enum": ["name", "path", "size", "modified"], "default": "name"},
                    "descending": {"type": "boolean", "default": false},
                    "case_sensitive": {"type": "boolean", "default": false},
                    "regex": {"type": "boolean", "description": "Treat plain terms as regular expressions.", "default": false},
                    "type": {"type": "string", "enum": ["any", "file", "dir"], "default": "any"}
                },
                "required": ["query"]
            }
        },
        {
            "name": "index_status",
            "description": "Report indexed roots, entry counts, index age and whether a scan is running.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "reindex",
            "description": "Rescan the index (optionally for specific roots). Blocks until finished.",
            "inputSchema": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}}
            }
        }
    ])
}

fn text_result(v: &Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": serde_json::to_string(v).unwrap_or_default()}], "isError": is_error})
}

fn search(live: &Live, a: &Value) -> Result<Value, String> {
    let q = a.get("query").and_then(Value::as_str).ok_or("missing 'query'")?;
    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(50).clamp(1, 1000) as usize;
    let offset = a.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let sort = match a.get("sort").and_then(Value::as_str).unwrap_or("name") {
        "name" => SortKey::Name,
        "path" => SortKey::Path,
        "size" => SortKey::Size,
        "modified" => SortKey::Modified,
        other => return Err(format!("unknown sort '{other}'")),
    };
    let flag = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut full = q.to_owned();
    match a.get("type").and_then(Value::as_str).unwrap_or("any") {
        "file" => full.push_str(" file:"),
        "dir" => full.push_str(" folder:"),
        _ => {}
    }
    let query = Query::parse(&full, QueryOpts { case_sensitive: flag("case_sensitive"), regex: flag("regex") })
        .map_err(|e| e.to_string())?;
    let db = live.read();
    if db.shards.is_empty() {
        return Err(if live.is_scanning() {
            format!("index is still being built ({} entries scanned so far); retry shortly", live.scanned())
        } else {
            "no index yet; call reindex".to_owned()
        });
    }
    let res = db.search(&query, &SearchOpts { limit, offset, sort, descending: flag("descending") });
    let (mut v, _) = result_json(&db, q, offset, &res);
    v["indexing_in_progress"] = json!(live.is_scanning());
    Ok(v)
}

fn status(live: &Live) -> Value {
    let db = live.read();
    json!({
        "scanning": live.is_scanning(),
        "scanned_so_far": live.scanned(),
        "entries": db.entry_count(),
        "indexed_at": db.indexed_at().map(fyndr_core::timeutil::to_rfc3339),
        "roots": db.shards.iter().map(|s| json!({"root": s.root, "entries": s.live_count()})).collect::<Vec<_>>(),
        "excludes": db.excludes,
    })
}

fn call(live: &Live, name: &str, args: &Value) -> Value {
    match name {
        "search_files" => match search(live, args) {
            Ok(v) => text_result(&v, false),
            Err(e) => text_result(&json!({"error": e}), true),
        },
        "index_status" => text_result(&status(live), false),
        "reindex" => {
            let roots = args.get("paths").and_then(Value::as_array).map(|a| {
                a.iter().filter_map(Value::as_str).map(std::path::PathBuf::from).collect::<Vec<_>>()
            });
            match live.index(roots, None) {
                Ok(r) => text_result(
                    &json!({"entries": r.entries, "seconds": r.elapsed.as_secs_f64(), "errors": r.errors}),
                    false,
                ),
                Err(e) => text_result(&json!({"error": e.to_string()}), true),
            }
        }
        other => text_result(&json!({"error": format!("unknown tool '{other}'")}), true),
    }
}

fn handle(live: &Live, req: &Value) -> Option<Value> {
    let id = req.get("id")?.clone();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fyndr", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Use search_files to locate files and folders by name instantly instead of listing directories."
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            call(live, name, params.get("arguments").unwrap_or(&Value::Null))
        }
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn run() -> Result<()> {
    let live = Live::open(paths::index_path());
    if live.read().shards.is_empty() {
        let l = live.clone();
        std::thread::spawn(move || {
            let _ = l.index(None, None);
        });
    }
    live.watch();

    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(req) => handle(&live, &req),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(r) = resp {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    let _ = live.save();
    Ok(())
}

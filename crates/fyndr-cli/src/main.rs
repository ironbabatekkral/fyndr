mod mcp;
mod output;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use fyndr_core::db::DEFAULT_EXCLUDES;
use fyndr_core::{Database, Live, Query, QueryOpts, SearchOpts, SortKey, paths};
use serde_json::json;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Instant file-name search for humans and AI agents.
#[derive(Parser)]
#[command(name = "fyndr", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build or refresh the index (default: all fixed drives, or the current roots).
    Index {
        /// Roots to index; replaces the configured set.
        paths: Vec<PathBuf>,
        /// Extra directory/file names to skip (added to the defaults), e.g. node_modules.
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Search the index.
    Search(SearchArgs),
    /// Show index information.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Keep the index up to date in the foreground.
    Watch,
    /// Print the query syntax (useful for AI agents).
    Syntax,
    /// Run an MCP server on stdio so AI agents can search.
    Mcp,
}

#[derive(Clone, Copy, ValueEnum)]
enum SortArg {
    Name,
    Path,
    Size,
    Modified,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
    Ndjson,
    Paths,
}

#[derive(Args)]
struct SearchArgs {
    /// Query terms; see README for the syntax (ext:rs size:>1mb dm:7d !tmp ...).
    #[arg(required = true)]
    query: Vec<String>,
    #[arg(short = 'n', long, default_value_t = 50)]
    limit: usize,
    #[arg(long, default_value_t = 0)]
    offset: usize,
    #[arg(long, value_enum, default_value = "name")]
    sort: SortArg,
    #[arg(long)]
    desc: bool,
    /// Case-sensitive matching.
    #[arg(short = 'c', long)]
    case: bool,
    /// Treat plain terms as regular expressions.
    #[arg(short = 'r', long)]
    regex: bool,
    /// Only files.
    #[arg(long, conflicts_with = "dirs")]
    files: bool,
    /// Only folders.
    #[arg(long)]
    dirs: bool,
    #[arg(long, value_enum, default_value = "text")]
    format: Format,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("fyndr: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Index { paths: roots, exclude } => cmd_index(roots, exclude),
        Cmd::Search(a) => cmd_search(a),
        Cmd::Status { json } => cmd_status(json),
        Cmd::Watch => cmd_watch(),
        Cmd::Syntax => {
            println!("{}", fyndr_core::query::SYNTAX);
            Ok(())
        }
        Cmd::Mcp => mcp::run(),
    }
}

fn index_with_progress(live: &Live, roots: Option<Vec<PathBuf>>, excludes: Option<Vec<String>>) -> Result<()> {
    let done = AtomicBool::new(false);
    let tty = std::io::stderr().is_terminal();
    let report = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if tty {
                    eprint!("\r  scanning... {} entries", live.scanned());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        let r = live.index(roots, excludes);
        done.store(true, Ordering::Relaxed);
        r
    })?;
    if tty {
        eprint!("\r{:40}\r", "");
    }
    for e in &report.errors {
        eprintln!("warning: {e}");
    }
    eprintln!("indexed {} entries in {:.1}s -> {}", report.entries, report.elapsed.as_secs_f64(), live.index_path().display());
    Ok(())
}

fn cmd_index(roots: Vec<PathBuf>, exclude: Vec<String>) -> Result<()> {
    let live = Live::open(paths::index_path());
    let excludes = (!exclude.is_empty()).then(|| {
        DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).chain(exclude).collect()
    });
    index_with_progress(&live, (!roots.is_empty()).then_some(roots), excludes)
}

fn cmd_watch() -> Result<()> {
    let live = Live::open(paths::index_path());
    if live.read().shards.is_empty() {
        index_with_progress(&live, None, None)?;
    }
    live.watch();
    let l = live.clone();
    ctrlc::set_handler(move || {
        let _ = l.save();
        std::process::exit(0);
    })
    .context("installing Ctrl+C handler")?;
    eprintln!("watching {} roots; Ctrl+C to stop", live.read().shards.len());
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn load_db() -> Result<Database> {
    let path = paths::index_path();
    if !path.exists() {
        bail!("no index at {}; run `fyndr index` first", path.display());
    }
    Database::load(&path)
}

fn cmd_search(a: SearchArgs) -> Result<()> {
    let mut qs = a.query.join(" ");
    if a.files {
        qs.push_str(" file:");
    }
    if a.dirs {
        qs.push_str(" folder:");
    }
    let query = Query::parse(&qs, QueryOpts { case_sensitive: a.case, regex: a.regex })?;
    let db = load_db()?;
    let sort = match a.sort {
        SortArg::Name => SortKey::Name,
        SortArg::Path => SortKey::Path,
        SortArg::Size => SortKey::Size,
        SortArg::Modified => SortKey::Modified,
    };
    let res = db.search(&query, &SearchOpts { limit: a.limit, offset: a.offset, sort, descending: a.desc });
    let (summary, hits) = output::result_json(&db, &a.query.join(" "), a.offset, &res);

    let mut out = std::io::stdout().lock();
    let io = |r: std::io::Result<()>| match r {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        other => other.context("writing output"),
    };
    match a.format {
        Format::Json => io(writeln!(out, "{}", serde_json::to_string_pretty(&summary)?))?,
        Format::Ndjson => {
            for h in &hits {
                io(writeln!(out, "{}", output::hit_json(h)))?;
            }
        }
        Format::Paths => {
            for h in &hits {
                io(writeln!(out, "{}", h.path))?;
            }
        }
        Format::Text => {
            for h in &hits {
                io(writeln!(out, "{}", output::text_line(h)))?;
            }
            if res.total > a.offset + hits.len() {
                eprintln!("... {} of {} matches shown (use -n / --offset)", hits.len(), res.total);
            } else if hits.is_empty() {
                eprintln!("no matches");
            }
        }
    }
    Ok(())
}

fn cmd_status(as_json: bool) -> Result<()> {
    let db = load_db()?;
    let size = std::fs::metadata(paths::index_path()).map(|m| m.len()).unwrap_or(0);
    if as_json {
        let v = json!({
            "index_file": paths::index_path(),
            "index_bytes": size,
            "entries": db.entry_count(),
            "indexed_at": db.indexed_at().map(fyndr_core::timeutil::to_rfc3339),
            "excludes": db.excludes,
            "roots": db.shards.iter().map(|s| json!({"root": s.root, "entries": s.live_count()})).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!("index:    {} ({})", paths::index_path().display(), output::human_size(size));
        println!("entries:  {}", db.entry_count());
        if let Some(t) = db.indexed_at() {
            println!("scanned:  {} UTC", fyndr_core::timeutil::to_display(t));
        }
        for s in &db.shards {
            println!("root:     {} ({} entries)", s.root.display(), s.live_count());
        }
    }
    Ok(())
}

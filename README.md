<p align="center"><img src="branding/fyndr-logo.png" width="128" alt="Fyndr logo"></p>

# Fyndr

Instant file and folder name search for people and AI agents. One parallel index, three front ends:

| Binary | What it is |
|---|---|
| `fyndr-gui` | Desktop app. With an empty search box it is a file manager: drives with usage bars, quick access, address bar, back/forward/up (also mouse side buttons), multi-select, cut/copy/paste shared with Windows Explorer, recycle-bin delete, rename, new folder/file, native Properties dialog, "Open with", hidden-file toggle, pinned folders. Typing searches the whole index instantly (sortable columns, scoped search). The index is rescanned on every launch. |
| `fyndr` | CLI with JSON/NDJSON output designed for scripts and agents. |
| `fyndr mcp` | MCP server (stdio) so Claude Code, Codex, omp, Cursor etc. can search your disks without walking them. |

Fyndr builds its own index (parallel scan, no admin rights, no separate service) and keeps it current with
filesystem notifications. Search is a parallel scan over an in-memory arena, so queries over millions of
entries finish in milliseconds.

> Fyndr indexes **names and metadata** (size, modified time), not file contents. Pair it with `rg` for content.

## Install (Windows)

Download **Fyndr-Setup.exe** from the [latest release](https://github.com/ironbabatekkral/fyndr/releases/latest) and run it. No admin rights needed. It:

- installs to `%LOCALAPPDATA%\Programs\Fyndr`
- adds `fyndr` to your user `PATH` (open a new terminal afterwards)
- creates Desktop and Start Menu shortcuts for the GUI
- adds a logon startup entry named "Fyndr" (`fyndr-gui.exe --background`, no window) that keeps the index fresh; install with `-NoAutostart` or switch it off in Windows "Startup apps"
- installs the AI-agent skill (see below) for agents whose skills folder exists (`~/.omp/agent`, `~/.agents`, `~/.claude`)

Uninstall from Windows "Installed apps", or run `%LOCALAPPDATA%\Programs\Fyndr\uninstall.ps1`.
A portable `fyndr-windows-x64.zip` is also attached to each release.
To build the installer yourself: `cargo build --release` then `powershell -File installer\build-setup.ps1`.

## Build

```powershell
cargo build --release
# target\release\fyndr.exe       CLI + MCP
# target\release\fyndr-gui.exe   desktop app
```

## CLI

```powershell
fyndr index                      # all fixed drives (or the current roots)
fyndr index D:\ C:\Users\me --exclude node_modules --exclude .git
fyndr search "ext:rs size:>50kb" -n 20
fyndr search report --files --sort modified --desc --format json
fyndr search "dm:7d" --format ndjson | jq .path
fyndr status
fyndr watch                      # keep the index fresh in the foreground
```

Formats: `text` (default), `json` (summary + results), `ndjson` (one object per line), `paths`.
JSON result fields: `path`, `name`, `type` (`file`/`dir`), `size`, `modified` (RFC 3339, UTC).

The index lives in `%LOCALAPPDATA%\fyndr\index.bin` (override with `FYNDR_DATA_DIR`).

### Query syntax

Space-separated terms, all must match.

| Term | Meaning |
|---|---|
| `foo` | name contains `foo` (case-insensitive; `-c` for case-sensitive) |
| `"my file"` | quoted phrase |
| `*.rs`, `te?t*` | wildcards, matched against the whole name |
| `src\main` | a separator makes it a full-path match |
| `!tmp` | negate any term |
| `ext:rs;toml` | extensions |
| `size:>10mb`, `size:1kb..5mb` | size (`b kb mb gb tb`) |
| `dm:2024-05-01`, `dm:>2024-01-01`, `dm:7d`, `dm:<30d` | modified on / after / within last / older than |
| `file:` `folder:` | restrict kind |
| `path:projects` | substring of the full path |
| `regex:^v\d+` | regex on the name (`-r` makes every term a regex) |

## Use it from AI agents

**CLI skill (recommended).** [`skills/fyndr/SKILL.md`](skills/fyndr/SKILL.md) teaches an agent when and how to call
`fyndr search` (query syntax, output formats, shell-quoting gotchas, recipes). The installer copies it into the skills
folders it finds. To make an agent prefer it, add to its global instructions (e.g. `AGENTS.md`):

```markdown
## File search
To find files or folders by name/extension/path/size/date, use `fyndr search "<query>" --format paths` (run `fyndr syntax` for the
query language) instead of recursive Get-ChildItem / dir /s / find. Use `rg` only for file contents.
```

`fyndr syntax` prints the query language, `fyndr status` shows the index state.

**MCP server (optional).**

```powershell
claude mcp add fyndr -- C:\path\to\fyndr.exe mcp
```

Generic config:

```json
{ "mcpServers": { "fyndr": { "command": "C:\\path\\to\\fyndr.exe", "args": ["mcp"] } } }
```

Tools: `search_files` (query, limit, offset, sort, descending, case_sensitive, regex, type),
`index_status`, `reindex`. The server indexes on first start and then watches for changes.

## Design notes

- Scan: rayon work-stealing `read_dir` walk; Windows junctions/symlinks are listed, never followed.
- Storage: one arena per root (`names` + lowercase copy + fixed-size entries linked by parent id).
- Live updates: `notify` events are debounced, then each changed path is reconciled individually
  (create / modify / delete / rename, including whole subtrees). Buffer overflow triggers a rescan.
- Defaults skip `$Recycle.Bin` and `System Volume Information`.

## Limitations

- Not an NTFS MFT/USN reader, so a first scan of a whole drive takes seconds to minutes instead of being instant.
- Names and metadata only.
- Case-insensitive matching uses Unicode lowercasing (not locale-aware Turkish i/İ folding).

## License

MIT

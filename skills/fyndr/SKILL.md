---
name: fyndr
description: Use to locate files or folders by name, extension, path fragment, size or modified date anywhere on the machine instantly with the `fyndr` CLI, instead of recursive Get-ChildItem / dir /s / find / glob walks. Not for searching file contents (use rg for that).
---

# fyndr: instant file-name search

`fyndr` keeps an index of every file and folder name on the fixed drives and answers in milliseconds.
Prefer it over walking the disk whenever you need to *find where something is*.

## When to use

- "Where is `X`?", "find the config for Y", "which folders are called `node_modules`", "what changed today", "largest files".
- Before guessing paths or running recursive listings on `C:\Users`, `D:\`, or whole drives.
- Use `rg` (ripgrep) afterwards when you need to search *inside* the files you found.

## Commands

```powershell
fyndr search <query> [options]     # main command; query terms are joined with spaces
fyndr syntax                       # print the full query syntax
fyndr status [--json]              # index size, roots, age
fyndr index                        # rescan (about 30 s for a few million entries)
```

Options of `search`: `-n <limit>` (default 50), `--offset <n>`, `--sort name|path|size|modified`, `--desc`,
`--files`, `--dirs`, `-c` case-sensitive, `-r` regex terms, `--format text|json|ndjson|paths`.

Choose the output for the job:

| Need | Use |
|---|---|
| Just paths to feed into other commands | `--format paths` |
| Structured data (size, modified, type) | `--format json` (summary with `total`, `truncated`, `results[]`) |
| Streaming/line-oriented parsing | `--format ndjson` |

Result fields: `path`, `name`, `type` (`file`/`dir`), `size` (bytes), `modified` (RFC 3339 UTC).

## Query syntax (all terms must match)

```
foo                 name contains foo (case-insensitive)
"two words"         quoted phrase
*.rs  te?t*         wildcards, whole-name match
src\main            contains a path separator -> matches the full path
!term               negate
ext:rs;toml         extensions
size:>10mb  size:1kb..5mb  size:<=100kb
dm:2024-05-01  dm:>2024-01-01  dm:<2023-06-30
dm:7d               modified within the last 7 days (12h, 2w also work); dm:<30d = older than 30 days
file:  folder:      only files / only folders
path:projects       substring of the full path
regex:^v\d+         regex on the name
```

## Recipes

```powershell
fyndr search "package.json" --files -n 20 --format paths
fyndr search "ext:pdf dm:30d" --sort modified --desc -n 20
fyndr search "folder: node_modules path:myproject" --format paths
fyndr search "size:>500mb" --files --sort size --desc -n 10 --format json
fyndr search "path:C:\Users\me\Desktop dm:1d" --format paths
fyndr search "*.log !path:windows" -n 100 --format paths
```

## Gotchas

- **Quote the whole query** when it contains `>`, `<`, `*`, `?` or `|`: unquoted `size:>10mb` is a shell redirection.
- Names and metadata only; file contents are not indexed.
- Results are capped by `-n`. If `truncated` is true in JSON (or the text output says "... of N matches"), narrow the query or page with `--offset`.
- Narrow queries beat big limits: add `ext:`, `--files`/`--dirs`, or `path:`.
- The index is kept fresh by a background watcher. If something that was just created or moved is missing, run `fyndr index` once and retry.
- `$Recycle.Bin` and `System Volume Information` are not indexed; junctions and symlinks are listed but not followed.
- If the command is not found, the installer's PATH change needs a new terminal session; the binary lives in `%LOCALAPPDATA%\Programs\Fyndr\fyndr.exe`.

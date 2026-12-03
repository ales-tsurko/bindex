# bindex

Index the binaries installed on your machine by package and purpose.

`bindex` reads local package metadata from Homebrew, Cargo, npm, Bun, and uv,
maps each executable back to its package, and can fall back to the first useful
`--help` line. Search is case-insensitive across the binary name, package name,
and description.

```text
$ bindex search agent
agent-top  agent-top  brew  0.32.0  htop for local coding agents  /opt/homebrew/bin/agent-top
codex      @openai/codex  bun  0.172.0  Codex CLI is a coding agent  ~/.bun/bin/codex
```




## Install

```sh
cargo build --release
install -m 755 target/release/bindex ~/.local/bin/bindex
bindex update
```

The first `update` can be slow because it probes binaries without package
descriptions. Later runs reuse cached help output.




## Usage

```sh
bindex update           # rebuild the index
bindex update --no-probe
bindex search <terms>   # print matching TSV rows
bindex list             # print the whole index
bindex pick             # choose with fzf, print the binary
bindex config           # show the effective configuration
```

Rows use these fields:

```text
binary  package  manager  version  description  path
```

Multiple search terms are ANDed. A quoted phrase is split into separate terms:

```sh
bindex search "git worktree"
```

`bindex pick` needs `fzf`. It displays the binary, package, manager, and
description, and prints only the selected binary.




## Configuration

`bindex config` shows which file and values are in effect. The file is
`bindex/config.toml` under the platform configuration directory.

```toml
cache_dir = "/path/to/cache"
probe_timeout_ms = 2000
jobs = 8
```

Environment variables override the file:

| Variable | Purpose |
| --- | --- |
| `BINDEX_CACHE_DIR` | cache directory |
| `BINDEX_PROBE_TIMEOUT_MS` | per-binary help timeout |
| `BINDEX_JOBS` | parallel probe workers |




## How it works

`bindex` scans `PATH` and the manager bin directories. It resolves symlinks and
classifies the real path:

- Homebrew: `<brew prefix>/Cellar/<formula>/`
- Cargo: `$CARGO_HOME/bin`
- npm: the global `node_modules` tree
- Bun: `$BUN_INSTALL/install/global/node_modules`
- uv: `$UV_TOOL_DIR` or `~/.local/share/uv/tools`

Each manager implements the `ManagerBackend` trait. `Managers` composes the
enabled backends, and `Metadata` stores their records by manager. The first
`PATH` match wins. Package metadata supplies the package, version, and
description. When no description exists, `bindex` runs `--help` with a clean
environment, no TTY, and a hard timeout. It keeps the first useful line. A
result is cached by real path, size, and modification time, so only new or
changed binaries are probed again.




## Limitations

- System directories (`/usr/bin`, `/bin`, `/usr/sbin`, `/sbin`) and macOS `.app`
  bundles are skipped. The index covers tools you installed yourself.
- `--help` probes execute installed binaries. Use `--no-probe` when that is not
  acceptable.
- Cargo install metadata has no description, so Cargo tools usually rely on
  `--help`.
- The index is a snapshot. Run `bindex update` after installing or removing
  tools.
- `bindex pick` requires fzf 0.53 or newer for `--accept-nth`.




## Development

The project uses `just` for local and CI commands. Run `just init` once to
install the development tools, then `just help` to list recipes.

| Command | Description |
| --- | --- |
| `just check` | check all features and targets |
| `just build` | build the workspace |
| `just run [ARGS...]` | run the executable |
| `just test [ARGS...]` | run tests with nextest |
| `just lint` | check Clippy, formatting, Markdown, and rustdoc |
| `just fmt` | format Rust and Markdown |
| `just code-health` | check duplicates, unused deps, and coverage/CRAP |

Builds and Clippy use stable Rust. Formatting uses nightly rustfmt. Follow
[STYLE.md](STYLE.md) for code conventions.

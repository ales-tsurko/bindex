# bindex

Build an index of the binaries installed on your machine.

`bindex` reads package metadata from Homebrew, Cargo, npm, Bun, and uv, maps
each executable to its package, and writes a JSON index. Packages without a
description fall back to the first useful `--help` line.

The index exists so tools and scripts can build command pickers that search more
than a command name. A picker can match package, manager, version, and
description too. `bindex` only builds and prints the index, which you can supply
to `fzf` [for example](examples/bindex-pick) to implement a command picker.

```text
$ bindex list | head
agent-top  agent-top      Homebrew  0.32.0   htop for local coding agents  /opt/homebrew/bin/agent-top
codex      @openai/codex  Bun       0.172.0  Codex CLI is a coding agent  ~/.bun/bin/codex
```




## Install

```sh
cargo install --path . --locked
bindex update
```

The first `update` can be slow because it probes binaries without package
descriptions. Later runs reuse cached help output.




## Usage

```sh
bindex update           # rebuild the index, with progress on stderr
bindex update --no-probe
bindex update --quiet   # no progress or logs
bindex list             # print the index as TSV
bindex config           # show the effective configuration
```

`list` rows use these fields:

```text
binary  package  manager  version  description  path
```

The index is written as JSON to the cache directory. `bindex config` prints the
exact path. `update` draws progress and a per-manager summary on stderr;
`--quiet` suppresses both, and non-TTY runs fall back to plain log lines.




## Use with fzf

`bindex` does not call fzf. Pipe the TSV view into it:

```sh
bindex list | fzf --delimiter=$'\t' --with-nth=1,2,3,5 --accept-nth=1
```

`--accept-nth` requires fzf 0.53 or newer. Without it, fzf prints the whole
selected row.

[examples/bindex-pick](examples/bindex-pick) is a complete POSIX sh integration.
It serves the cache immediately, refreshes it in the background, and prints only
the selected binary. Set `BINDEX_PICK_TTL` to change the freshness window.




## Configuration

`bindex config` shows the file and values in effect. The file is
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
| `BINDEX_JOBS` | parallel worker count for metadata, scan, and probes |




## Limitations

- System directories (`/usr/bin`, `/bin`, `/usr/sbin`, `/sbin`) and macOS `.app`
  bundles are skipped. These are OS-owned binaries with no package metadata, and
  probing them adds noise. User-writable paths such as `/usr/local/bin` and
  `~/.local/bin` are indexed.
- `--help` probes execute installed binaries. Use `--no-probe` when that is not
  acceptable.
- Cargo install metadata has no description, so Cargo tools usually rely on
  `--help`.
- The index is a snapshot. `bindex update` refreshes it. The example integration
  refreshes it in the background.




## Development

Run `just init` once, then `just help` to list recipes.

| Command | Description |
| --- | --- |
| `just check` | check all features and targets |
| `just build` | build the workspace |
| `just run [ARGS...]` | run the executable |
| `just test [ARGS...]` | run tests with nextest |
| `just lint` | check Clippy, formatting, Markdown, rustdoc, and the example |
| `just fmt` | format Rust and Markdown |
| `just code-health` | check duplicates, unused deps, and coverage/CRAP |

Builds and Clippy use stable Rust. Formatting uses nightly rustfmt. Follow
[STYLE.md](STYLE.md) for code conventions.

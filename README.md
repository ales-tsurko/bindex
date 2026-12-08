# bindex

Build an index of the binaries installed on your machine.

`bindex` reads package metadata from Homebrew, Cargo, npm, Bun, and uv, matches
each executable to its package and man page, and reads Python distribution
metadata for console scripts. It writes a JSON index.

The index exists so tools and scripts can build command pickers that search more
than a command name. A picker can match package, manager, version, and
description too. `bindex` builds, prints, and interactively searches the index.
You can also pipe the TSV view to `fzf` [for example](examples/bindex-pick) to
implement a command picker, if you are not happy with `bindex search`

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

The first `update` can be slow because it probes binaries that package metadata
and man pages do not describe. Later runs reuse cached help output.




## Search

`bindex search` opens an interactive fuzzy picker over the index. The list shows
only the binary and its description; package, manager, version, and description
still participate in matching and ranking. When the description is package-level
rather than binary-specific, it is prefixed with the package name in dim text,
for example `llvm: Next-gen compiler infrastructure`. Enter prints the selected
binary to stdout, and Esc cancels. With the zsh integration loaded,
`bindex search` inserts the selection into the command line instead. Pass an
initial query to start with text already typed:

```sh
bindex search git
```


### Shell Integration

A child process cannot type into its parent shell, so if you want integration
that allows you to insert selection from the picker:

```sh
eval "$(bindex shell-init zsh)"   # add this to ~/.zshrc
```

bash uses a key binding instead, because a normal function cannot edit the
readline buffer:

```sh
eval "$(bindex shell-init bash)"   # add this to ~/.bashrc
```

Press Ctrl-X Ctrl-B at the prompt to open the picker and insert the selection.

The picker renders on stderr, so command substitution captures only the selected
binary:

```sh
command -v "$(bindex search)"
```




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

Descriptions you want to fix or add live in `overrides.toml` beside
`config.toml`. `bindex config` prints the exact path.

```toml
[binaries]
adb = "Android Debug Bridge"

[packages]
sevenzip = "7-Zip archive tools"
```

Binary overrides beat package overrides, and both beat every automatic source.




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
| `just code-health` | check dupes, unused deps, coverage, CRAP, Kani, loom |

Builds and Clippy use stable Rust. Formatting uses nightly `rustfmt`. Follow
[STYLE.md](STYLE.md) for code conventions.

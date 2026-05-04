# mogitor

A TUI dashboard that ranks git worktrees by recency for monitoring parallel-agent
activity. Point it at one or more roots, and every `.git` it discovers — normal
worktrees, linked worktrees, bare repos — becomes a row in a heat-decayed
leaderboard. Repos you (or your agents) just touched float to the top; idle ones
fade.

It is trace-driven by construction: every fact about the world is an `Event`
appended to a JSONL log, and the UI is a pure projection. That means you get
record-and-replay, headless logging, and offline analysis for free — `mogitor
replay swarm-2026-05-03.jsonl` shows you exactly what the dashboard looked like
during yesterday's swarm.

## Features

- Two-tier filesystem observer: cheap git-fact watches (HEAD, index, refs) always
  on; budgeted working-tree watching for edit heat, with graceful degradation.
- `Heat` (exponentially-decayed accumulator) and `Spark` (ring buffer)
  visualisations per worktree.
- Discovery handles linked worktrees (`.git` files), normal repos, and bare repos.
- Modes: `live` (watch + record + TUI), `headless` (watch + record, no UI),
  `replay` (UI from JSONL), `analyze` (stdout report), `list` (dump discovered
  worktrees and exit).
- All shell `git` invocations are timeout-bounded, concurrency-capped, and run
  with `--no-optional-locks` to avoid feedback loops with the watcher.
- Zero `unsafe`, no `git2` C-binding — pure shell-git client with fixture-tested
  parsers.

## Install

```sh
cargo install --path crates/mogitor-bin
```

This installs the `mogitor` binary into `~/.cargo/bin`. Requires Rust 1.95+ and
a working `git` on `$PATH`.

## Usage

```sh
# Live dashboard for the current directory.
mogitor

# Multiple roots.
mogitor --root ~/code --root ~/holoq

# Just enumerate discovered worktrees and exit.
mogitor list --root ~/holoq

# Record without a UI (sidecar logger).
mogitor headless --root ~/holoq --record-to ./swarm.jsonl

# Replay a previously recorded trace.
mogitor replay ./swarm.jsonl
```

By default the live mode appends events to
`~/.local/state/mogitor/swarm-YYYY-MM-DD.jsonl`. Disable with `--no-record`.

Configuration: CLI flags > `~/.config/mogitor/config.toml` > built-in defaults.

## Screenshot

> *(placeholder — drop a terminal screenshot or asciinema cast here)*

## Architecture

mogitor is split into 8 crates with a strict DAG and a per-crate ban list.
Domain/event/state are pure (no async, no I/O); only the boundary crates touch
the filesystem, the terminal, or `git`. See [`ARCHITECTURE.md`](ARCHITECTURE.md)
for the contract — the load-bearing abstractions, the conversion-boundary
policy, the 12 non-negotiables, and the designed-in extension points (alt
renderers, sqlite store, Prometheus metrics, race detection).

## License

MIT OR Apache-2.0, at your option. See [`LICENSE`](LICENSE) (MIT text shipped;
the dual offer in `Cargo.toml` is honoured).

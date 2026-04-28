# mogitor — architecture (frozen v3)

A TUI dashboard that ranks git worktrees by recency for monitoring parallel-agent activity.
This document is the contract. Changes require a PR titled `arch:` and reviewer sign-off.

## 1. Mantras

- **Trace-driven by construction.** Every fact is an `Event`. State is a projection.
  Replay, headless analytics, future probes all fall out of this for free.
- **Worktree is the unit.** Repos are group headers. The leaderboard ranks worktrees.
- **Pure core, dirty edges.** `domain`/`event`/`state` are pure, no async, no I/O.
- **Crate boundaries are the contract.** Cargo enforces the DAG; no cycles, no
  capability overlap. Each crate has a single-responsibility doc-comment in its `lib.rs`.

## 2. Inviolable invariant

```
Events  = durable facts about the world.
Actions = ephemeral user intents.
Commands= requested side effects.
State   = projection from events.
```

These four never mix. In particular:
- `Action` and `Command` never cross a serialization boundary.
- `Event` is never produced from a UI keystroke.
- `Heat`, `Spark`, sort order, pins are **derived** (or config) — never serialized as events.

## 3. Load-bearing abstractions (the 5)

1. **`Event`** — `(v, at, wt, kind)`. The wire format. Source-agnostic.
2. **`WtId` / `RepoId`** — `Blake3<canonical_path>` truncated; the unit of identity.
3. **`Time` = `(Wall, Mono)`** — wall for events/JSONL/replay; monotonic for decay.
   Two-headed by design; never collapsed.
4. **`Heat` / `Spark`** — exponentially-decayed accumulator + ring buffer.
5. **`AppCore`** — projected state. `apply(&mut self, &Event)`. Pure. Each consumer
   owns its own copy.

Plus one trait, day one: **`EventSource`** (`Watchers` live + `Replayer` jsonl).

## 4. Crate split (8) — DAG

```
mogitor-domain   primitives: WtId, RepoId, Sha, DiffStat, Heat, Spark, Time, AgentHint
mogitor-event    persisted Event + EventKind only (versioned)
mogitor-state    AppCore projection only
mogitor-git      typed shell-git client + parsers
mogitor-watch    discovery, two-tier observers, process scan
mogitor-store    JSONL record/replay
mogitor-tui      ratatui UI, UiState, Action, Command
mogitor-bin      composition root only
```

```
domain ◀── event ◀── state ◀── tui ◀── bin
   ▲         ▲                          ▲
   │         └── store ─────────────────┤
   │                                    │
   └── git ◀── watch ────────────────────┘
```

## 5. Per-crate ban list

| Crate    | Forbidden                                                                     |
|----------|-------------------------------------------------------------------------------|
| domain   | I/O, async, tokio, ratatui, `Event`, parsing                                   |
| event    | logic that mutates state, I/O                                                  |
| state    | I/O, async, terminal                                                           |
| git      | knowledge of `Event` or `AppCore`; the `git2` C-binding                        |
| watch    | terminal libs; JSONL writing; `AppCore` projection                             |
| store    | watch, terminal                                                                |
| tui      | git invocation; filesystem access; JSONL; spawning processes                   |
| bin      | new domain logic — bin is glue only                                            |

Banned by name in any crate: `mogitor-utils`, `mogitor-common`, `Manager`, `Service`,
`Coordinator`, `pub use foo::*`, `_v2`/`_new`/`_old` modules, blanket
`if let Ok(_) = …` error swallowing, traits with one impl.

## 6. Conversion boundary policy

There are exactly **three** conversion points. Everywhere else, domain/event types
flow untouched.

1. **git output → domain.** Owned by `mogitor-git::parse`. Pure, fixture-tested.
2. **inotify event → `Event`.** Owned by `mogitor-watch`.
3. **crossterm key → `Action`.** Owned by `mogitor-tui::input`.

DTOs separate from domain are banned. Domain types `Serialize`/`Deserialize` directly.

Errors get a controlled exception: each crate has its own `Error` (`thiserror`); `bin`
uses `anyhow`. Cross-crate error conversion via `From` at the seam.

## 7. Topology

```
    ┌──Discovery──┐                          ┌────EventBus────┐
    │ (one task)  │ ─Discovered/Forgotten──▶ │   broadcast    │
    └──────┬──────┘                          │    <Event>     │
           │ spawn/kill                      │                │
           ▼                                 │                │
    ┌─WatcherActor─┐                         │                │
    │ Tier 1 + 2   │ ─Head/Index/…──────────▶│                │
    └──────────────┘                         │                │
    ┌──Replayer───┐                          │                │
    │ (alt source)│ ───────(replay mode)────▶│                │
    └─────────────┘                          └─┬───┬──────────┘
                                               │   │
                                               ▼   ▼
                            ┌──────────────────────────────────────┐
                            │ consumers (each owns its state)      │
                            │  TuiTask     Recorder     Metrics    │
                            │  AppCore     JSONL        derived    │
                            └──────────────────────────────────────┘
```

- Single `tokio::sync::broadcast::Sender<Event>` is the only shared mutable thing.
- No central state actor. Each consumer projects locally.
- User intents flow on a separate `tokio::sync::mpsc::Sender<Action>` from tui→bin;
  bin executes side-effecting `Command`s.

## 8. Two-tier filesystem observer

| Tier | Purpose                              | Watches                                                                 | Cost                  |
|------|--------------------------------------|-------------------------------------------------------------------------|-----------------------|
| 1    | Git facts (always on)                | resolved gitdir + common gitdir (HEAD, index, locks, refs, MERGE_HEAD…) | 5–15 watches per wt   |
| 2    | Edit heat (optional, budgeted)       | working tree, ignore-aware via `ignore` crate                           | budget-bounded        |

Tier 2 falls back to mtime-walk polling at 2 Hz when the watch budget is exceeded.
On degradation it emits a `WatchDegraded { wt, reason }` event so the UI can
explain why a row is colder than expected.

### Worktree resolution

Per discovered candidate, run:

```
git rev-parse --absolute-git-dir   # per-worktree state (HEAD, index, logs, MERGE_HEAD)
git rev-parse --git-common-dir     # shared (refs/heads, packed-refs, objects)
git rev-parse --show-toplevel      # working tree root (None for bare)
```

Watch:
- `<absolute_gitdir>/HEAD`, `index`, `*.lock`, `logs/HEAD`, `MERGE_HEAD`, `rebase-merge/`, `rebase-apply/`
- `<git_common_dir>/refs/heads/`, `packed-refs`

Bare repos: skip Tier 2; Tier 1 still runs against the bare gitdir directly.

## 9. The 12 non-negotiables

1. All shell git commands run with a per-call timeout and bounded concurrency
   (per-worktree mutex + global semaphore = `nproc`).
2. All git invocations include `--no-optional-locks` to prevent feedback loops with
   the Tier-1 watcher.
3. Discovery handles `.git` files (linked worktrees), `.git` directories (normal),
   and bare repos. Submodules are skipped (with reason).
4. JSONL has a versioned envelope from day one: `{"v":1,"at":…,"wt":…,"kind":…}`.
   `v` bumps require a replay shim.
5. Watchers emit a snapshot prologue before live deltas. Replay-from-jsonl produces
   a correct `AppCore` without needing git access.
6. No UI crate may call git, read JSONL, inspect the filesystem, or spawn processes.
7. Events are facts; `Heat`/`Spark`/sort order are projections, never serialized as events.
8. `Action` / `Command` never cross a serialization boundary.
9. `mogitor-domain`, `-event`, `-state` have no `async`, no `tokio`, no I/O. Verified
   by absence of those deps in their `Cargo.toml`.
10. Working-tree watching is budgeted and degrades gracefully (`WatchDegraded` event).
11. Process attribution is best-effort, never load-bearing. UI shows `?` rather than asserting.
12. All time on the wire is `Wall` (UTC, ns). Decay math uses `Mono` (`Instant`). Never serialized.

## 10. Test strategy

- `mogitor-domain` / `-event` / `-state`: pure unit tests + insta snapshot tests for `apply`.
- `mogitor-git`: `parse` is fixture-driven (real `git` output captured); `client` integration
  tested against `tempfile`-built fixture repos.
- `mogitor-store`: roundtrip property test — `events → recorder → file → replayer → events` is identity.
- `mogitor-watch`: integration tested with `tempfile` + scripted `git` operations.
- `mogitor-tui`: `view` snapshot-tested via `ratatui::backend::TestBackend` on fixture `AppCore`s.

## 11. Modes

| Mode      | Event source       | Recorder | TUI |
|-----------|--------------------|----------|-----|
| Live      | WatcherActors      | ✓        | ✓   |
| Headless  | WatcherActors      | ✓        | ✗   |
| Replay    | Replayer(jsonl)    | ✗        | ✓   |
| Analyze   | Replayer(jsonl)    | ✗        | ✗ (stdout report) |

Single composition root in `mogitor-bin/src/main.rs` selects which actors to spawn.

## 12. Future extension points (designed-in, not built)

| Future feature                  | Where it bolts in                          |
|---------------------------------|--------------------------------------------|
| Kitty-graphics imgui renderer   | New crate `mogitor-gfx`, alternative to `mogitor-tui`. Same `AppCore`. |
| Prometheus metrics              | New crate `mogitor-metrics`, consumes events. |
| sqlite store                    | New crate `mogitor-store-sqlite`, alternative `EventSink`. |
| macOS FSEvents                  | `mogitor-watch` adds `cfg`-gated impl. Trait stays. |
| Race detection across worktrees | New projector in `state` (or a sibling crate), listens to `IndexChanged`+`DiffStatChanged`. |

Nothing on this list requires touching the event schema or the core types.

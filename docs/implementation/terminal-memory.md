# Terminal memory

The terminal client (`src-term`) targets a footprint under 100 MB in steady state:
idle, while a reply streams, in a long session, and with sub-agents running. The
footprint is macOS `phys_footprint` (what Activity Monitor shows, read by
`memoryFootprint()` in `src/footprint.ts`), or RSS plus swap on Linux. Short
transients above it (startup, a page burst while scrolling far back) are allowed;
unbounded growth is not.

The budget is held by bounds, not by cleanup: the client loads only a window of
each session's history, mounts only a window of that, receives small deltas
instead of full snapshots, and runs React's production build.

## Diagnostics

Set `KOMA_TERM_MEMLOG=1` before starting `koma` to append one JSON record per
second to `koma-term-memory-<pid>.jsonl` in the operating system's temporary
directory. A record has the process memory counters, counts of full snapshots,
deltas and frame bytes received from the daemon, and, while chat is mounted, the
loaded range (`base`, `total`, `detached`, loaded message count and content
bytes), mounted message, row and turn counts, whether a reply is streaming, and
the cleanup count. It never contains message text. Bun's counters are not the
footprint; use Activity Monitor or `footprint -p <pid>` for that. With the
variable unset, nothing is measured.

## React production build and `NODE_ENV`

Without `NODE_ENV=production`, React loads its development build. The development
reconciler (react-reconciler 0.33.0) calls `performance.measure` with a deep props
diff on every re-render and never clears the entries. Bun keeps each entry in
native memory outside the JavaScript heap (20,000 measures take about 634 MB), so
the heap stays flat while the footprint grows. One real session grew from about
114 MB to 648 MB over thirty streamed replies. This was the leak once blamed on
OpenTUI.

- The launcher (`src-agent/src/app/term_preview.rs`) starts the client with
  `NODE_ENV=production` and always sets `KOMA_PARENT_NODE_ENV` to the user's own
  value (empty when unset). Setting `process.env.NODE_ENV` inside the client is too
  late; it must come from the launcher.
- Every process the client spawns takes its environment from `childEnv()` in
  `src/child-env.ts`, which restores the user's `NODE_ENV` (or removes it) and drops
  `KOMA_PARENT_NODE_ENV`. The session daemon and the commands it runs never see
  `production`. `Bun.spawn` ignores later changes to `process.env`, so always pass
  `env: childEnv()`.
- `src/perf-guard-install.ts` is the first import of `src/index.tsx`. It disables
  `performance.measure` before React loads, which covers starts that bypass the
  launcher (`bun src/index.tsx`). `KOMA_TERM_PROFILE=1` turns the guard off for
  profiling. `fullSweep` and the live sweep also clear measures and marks, so even
  the profiling build stays bounded (see Measured).
- `bun test` and `packaging-self-test.tsx` keep the development build because
  `act` needs it. Never set `NODE_ENV=production` for them. The guard must load
  before React: a test that wants it preloads `perf-guard-install.ts` first
  (`footprint-budget.test.tsx` shows how).

## Daemon updates

The client sends its delta opt-ins on `Attach` as `sync`, so the first snapshot is
already shaped for it. The daemon advertises the matching capabilities in `Hello`:

- `session_progress` (`sync.progress_deltas`): while a turn runs, `SessionProgress`
  carries only the messages appended since the client's baseline, plus streaming
  buffers, token counts, cost and context usage. History rewrites (compaction,
  rewind, edits to earlier messages) still arrive as a full snapshot. A delta that
  does not line up requests a resync.
- `session_patch` (`sync.session_patch`): the small per-session fields
  (pending tool calls, `tool_idx`, approval, bash jobs, plan, steer queue, model,
  sub-agent rows) arrive as `SessionPatch`, a viewed sub-agent's tokens as
  `SubagentToken`, and the composer pickers and sub-agent panel / viewer globals as
  `GlobalPatch`. Before this, each of those changes (every sub-agent token, every
  tool step, every keystroke in a picker) sent a full snapshot with every session's
  whole history.
- Lean sub-agents for `session_patch` clients (`ipc/snapshot/lean.rs`): no
  transcripts; an agent that is not being viewed carries no messages and only the
  first 256 characters of `live_text`, so once its live text outgrows that head its
  tokens produce no frame at all. While the agent panel is closed, `steps` is zeroed
  as well (the terminal never reads it), so a hidden agent's step count does not
  emit a patch per step. The viewed agent (`global.agent_viewer`) is sent
  with its newest 40 messages or 256 KiB (`messages_base` records the cut) and the
  last 64 KiB of live text. The client bounds live text to the same 64 KiB
  (`SUBAGENT_LIVE_CHARS`), and the agent viewer (`modes/subagents.tsx`) mounts at
  most 40 messages / 256 KiB plus 64 Ki characters of live text.
- Finished sub-agents are still never pruned from the daemon's runtime list. With
  the lean projection they cost the client almost nothing, but pruning them in the
  daemon was left for a separate change.

Clients that do not opt in (the GUI, the Rust client shadow in
`runtime/client/shadow.rs`, older terminals) keep receiving full snapshots. The
shadow does not fold the patch deltas, because it never opts in.

## History paging

With a `history_window` daemon the client holds one contiguous range of each
session's messages, never the whole history.

- `Attach` sends `sync.history_window = { tail_messages: ATTACH_TAIL_MESSAGES,
  tail_bytes: ATTACH_TAIL_BYTES }` (160 messages, 512 KiB). Every full snapshot
  carries only that tail, with `messages_base` (absolute index of the first
  message), `messages_total` and `history_epoch`. The daemon clamps the window to at
  least 1 message and 64 KiB and never starts a tail on a tool result.
- Older and newer ranges come from `GetHistory { request_id, session_id, before |
  after, max_messages, max_bytes }`, answered to the requester only with
  `HistoryPage { from_index, total, history_epoch, messages }`. A page is
  `PAGE_MESSAGES` / `PAGE_BYTES` (200 messages, 512 KiB); the daemon caps pages at
  2000 messages and 4 MiB. The daemon serves pages from the client's baseline (the
  last full history it was sent, which the epoch describes), and from live state
  only when the client has no baseline yet.
- Epochs: a range stays valid while the session's `history_epoch` is unchanged.
  The daemon bumps a session's epoch only on a real history rewrite (rewind,
  compaction, in-place edits to earlier messages), on `Resync` and on `ListSessions`,
  which replace the client's baseline. A forced resync no longer bumps every
  session, only the rewritten ones. A leading system prompt rebuilt in place (model
  switch, plan mode, memory edits, settings reload) is not a rewrite: rewrite
  detection compares the rest of the history. Each connection starts from a fresh
  epoch seed. On every `Hello` (a new connection) the client drops pending pages and
  marks every loaded range stale, so nothing from the old connection merges with the
  new one.
- Loaded budget: one session holds at most `LOADED_BYTES` (3 MiB,
  `KOMA_TERM_LOADED_BYTES`) of message content, tool results included, apart from
  the mounted window and a one-page margin on each side (`keepRange`,
  `trimLoaded`). While following the tail the oldest part is dropped; while reading
  far back the newest part is dropped.
- Detached view: when the newest messages are not loaded, the transcript is
  detached. New messages only move `total`; the live reply, pending tool calls and
  the working state are hidden under the old rows. Scrolling to the bottom pages
  forward until the tail is loaded again; returning to the tail from a detached view
  (`followTail`) replaces the range with the tail page in one step.
- `/select` with paging streams the transcript page by page into the clipboard
  helper (`streamTranscript` in `session.tsx`) without storing the pages. A history
  change during the copy aborts it and leaves the clipboard unchanged.
- A daemon without `history_window` sends the whole history as before, and the
  client never pages.

## Render window

The transcript mounts a window of rows, counted in row units: a user band or an
assistant card is 1 unit, a row with a fenced code block is `CODE_ROW_COST` (3)
units. Defaults (`src/history.ts`):

| Constant | Default | Meaning |
| --- | --- | --- |
| `CHAT_TAIL_ROWS` | 48 units | mounted while following the tail (`KOMA_TERM_WINDOW_ROWS`, at least 6) |
| `CHAT_MOUNT_ROWS` | 72 units | mounted while scrolled back (1.5 x tail) |
| `CHAT_PAGE_ROWS` | 24 units | one scroll page (tail / 2) |
| `CHAT_WINDOW_BYTES` | 384 KiB | rendered weight of the tail (`KOMA_TERM_WINDOW_BYTES`); 1.5 x while scrolled back |

Rendered weight counts content, reasoning and tool-call arguments in UTF-16 units;
tool results are drawn only when a card opens, and then capped, so they do not
count. The newest row always mounts, however heavy. Crossing the top of the mounted
rows moves the window back one page; when the first loaded row is reached, an older
page is fetched. A mounted turn keeps its slot, so a page updates native widgets in
place. The window moves in the same render as the history it follows.

The markdown highlighter (`src/syntax.ts`) is a tree-sitter worker with its own
wasm heap, about 6 MB to start and about 21 MB once the markdown grammars load. It
starts on the first highlight request, is held while a reply streams, and is
released after 60 seconds without highlighting (`KOMA_TERM_SYNTAX_IDLE_MS`; 0
keeps it for the whole run). Mounted text keeps its styling; the next highlight
starts a new worker.

## Memory pressure and collection

- A five-second footprint check enters reduced mode above `high` and leaves it
  below `low`; above `warn` the footer warns. Defaults are 160, 120 and 512 MiB
  (`KOMA_TERM_MEM=high,low,warn` in MiB). Reduced mode halves the row and byte
  budgets around the reading position and runs a full sweep after layout, at most
  once per 30 seconds. If two sweeps in a row free less than `GC_USEFUL_BYTES`
  (8 MiB), later cleanups skip GC until the footprint grows `GC_REARM_BYTES`
  (32 MiB). `SIGUSR2` requests the same cleanup (not on Windows).
- While the turn is quiet and the footprint is at least `IDLE_COLLECT_FLOOR`
  (64 MiB), a full sweep (`gcAndSweep`, `Bun.gc(true)`, `Bun.shrink`) runs every 30
  seconds and once 1.5 seconds after a turn ends, blocking while it runs. It shows
  `cleanup…` only at or above `CLEANUP_LABEL_FLOOR` (128 MiB); below that the normal
  90-100 MB steady state would flash the label after every turn, so the sweep runs
  unlabelled. The label rule applies to these quiet sweeps only (`sweepFor`); the
  reduced-mode and `SIGUSR2` cleanups keep their label. Two weak sweeps pause it
  until the footprint climbs 8 MiB.
- A live turn gets a non-blocking GC hint every 10 seconds and, above
  `LIVE_SWEEP_FLOOR` (85 MiB), a short unlabelled sweep at most every 2 seconds
  (stretched when a sweep is slow).
- View recycle is disabled; the process never restarts itself.

Sweeps return JavaScript heap pages only. Native widget and wasm pages, and
allocator pages freed but not given back, stay until the allocator reuses them.

## Measured

Apple M1, 16 GB, macOS 26 (Darwin 25.5.0), Bun 1.4.5, 2026-12-07. The real client
(`bun src/index.tsx`) ran in a 120x45 pty against a fake daemon that speaks the
current protocol (Attach `sync`, windowed snapshots, `GetHistory`, `SessionPatch`,
`SubagentToken`, lean sub-agents, optional `agent_viewer`). Synthetic history: each
turn is a prompt, four tool calls with 12-31 KB results and a summary with a
fenced code block; 30 MB is about 340 turns. Production build unless noted.
"After" is min / max / last of samples every 15 seconds over at least 120
seconds; "peak" is the highest one-second sample after startup, then the
lifetime `Physical footprint (peak)` from `vmmap`, which includes the startup
transient. All numbers are MB.

| Scenario | Before | After (min / max / last) | Peak (1 s / vmmap) |
| --- | --- | --- | --- |
| Idle, empty session | 47 | 43 / 52 / 49 | 53 / 64 |
| Idle, 8 MB history | 115-117 | 60 / 87 / 61 | 87 / 141 |
| Idle, 30 MB history | 135 (startup 148-169) | 61 / 86 / 62 | 86 / 129 |
| Streaming code-block replies, 30 MB, 180 s | 135-155 (8 MB) | 84 / 95 / 90 | 101 / 137 |
| Tool steps (3 per step), 30 MB | 139-208 | 77 / 84 / 83 | 94 / 134 |
| Sub-agents (4 agents, 8 MB of agent history, 8 MB session), viewer closed | 275-781 | 63 / 82 / 64 | 95 / 139 |
| Sub-agents, viewer open, viewed agent streaming | 275-781 | 56 / 81 / 76 | 89 / 90 |
| Soak: 30 MB + 200 turns, then idle | n/a | 75 / 94 / 75 | 96 / 139 |
| Scroll-back to the first message (held) | n/a | 105-128 while held | 129 / 161-219 |
| Back at the tail after scroll-back | n/a | 101-123, 99-106 after 2 min | 166 (right after return) |
| `/select`, 30 MB (61 pages streamed) | n/a | 62 / 88 / 63; 63 30 s after | 88 / 144 |
| Development build, guard on, streaming 30 MB | 114 -> 648 | 93 / 118 / 99, flat | 123 / 147 |
| Development build, `KOMA_TERM_PROFILE=1` | grows | 99 / 129 / 102 | 145 / 161 |
| Real launcher, onboarding idle | n/a | 40-43 | n/a |

Notes:

- Startup: the first snapshot and first paint push the footprint to about 130-145
  MB for about 0.2 seconds, 0.3 seconds after start, and it falls to about 96 MB
  within half a second and to the idle level within a minute. The spike grows with
  the mounted rows (about 95 MB at 6 units, 132 at 24, 140 at 48); the steady state
  does not need a smaller window, so the defaults stay.
- Scroll-back is the one steady state above 100 MB. The bench scrolled from the
  tail of 30 MB to the first message with about 19,000 wheel events (115 pages, 58
  MB of page traffic). While the first message is shown, the client holds 3.1 MB of
  messages and 54 mounted rows, and the JavaScript heap is 20-22 MB; `vmmap` puts
  the rest in allocator pages (`Memory Tag 240`: 24 MB dirty plus 60 MB compressed)
  left by the mount and page churn. A loaded budget of 2 MiB, a 36-unit window or
  256 KiB pages did not change it (117-129 MB held, 99-111 MB after return), and a
  forced cleanup (`SIGUSR2`) did not either. Bringing this under 100 MB needs a
  change in how freed native memory is returned, not a smaller budget.
- Streaming had one one-second sample at 101 MB in 180 seconds; every 15-second
  sample was 84-95 MB.
- With `KOMA_TERM_PROFILE=1` and no `NODE_ENV`, React's measures are recorded but
  the sweeps clear them, so the footprint stays bounded (about 10-30 MB above
  production) instead of growing without limit.
- Launcher check (`target/debug/koma` with `KOMA_TERM_DIR`): the bun client had
  `NODE_ENV=production` and `KOMA_PARENT_NODE_ENV` (empty, or `development` when
  the shell set it); the session daemon it spawned had no `NODE_ENV` and no
  `KOMA_PARENT_NODE_ENV`, or `NODE_ENV=development` when the shell set it.

## Regression tests

```
cd src-term
bun test src/footprint-budget.test.tsx src/history-paging.test.tsx src/history-window.test.tsx
KOMA_TERM_FOOTPRINT_TEST=1 bun test src/footprint-budget.test.tsx
```

`footprint-budget.test.tsx` serves 30 MB of synthetic history from an in-test
paging daemon, mounts the transcript and checks, at the tail, while 200 turns
arrive and after scrolling to the first message, that the loaded content stays
within `LOADED_BYTES` and the mounted rows (and row units) within
`CHAT_MOUNT_ROWS`. With `KOMA_TERM_FOOTPRINT_TEST=1` it also reruns the append
scenario in a child `bun test` with the perf guard preloaded and requires the
footprint growth from first paint to 200 appended turns plus a full sweep to stay
under 32 MiB (measured: -12 to -17 MiB). The process check is opt-in because other
suites share the test process, tests run React's development build, and GC timing
varies. `history-paging.test.tsx` covers paging, epochs, the detached view and the
streamed `/select`; `history-window.test.tsx` covers the row window.

These are synthetic checks. Changes to the transcript, the window, paging or the
daemon projection must be re-measured with the pty bench against the table above.

The launcher no longer enforces `KOMA_TERM_MAX_MB`; existing settings for that
variable have no effect.

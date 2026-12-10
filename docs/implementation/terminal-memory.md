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

### Streaming updates

While a reply streams the daemon sends one `TokenAppended` per 8 ms tick, and each
one used to render the whole chat (Chat, HistoryPane, Transcript and the streaming
MarkdownBody: about 100 React renders a second) although `useStreamPaint` publishes
the reply text only every 150 ms or 200 characters. `DaemonLink` (`socket.ts`) now
coalesces the notification for stream deltas (`isStreamDelta`: `TokenAppended`,
`ReasoningAppended`, `SubagentToken`):

- The held snapshot (`link.snap`) is folded at once; only `onUpdate` waits. The
  first stream delta after a quiet spell is delivered immediately; later ones at
  most once per `STREAM_FRAME_MS` (33 ms, about one 30 fps frame) by one timer that
  delivers the snapshot as it is when it fires. Worst-case added latency for reply
  text is 33 ms, below the 150 ms paint cadence.
- Every other event (snapshots, progress commits, `SessionPatch` with approvals and
  tool steps, `InputChanged`, pickers, toasts, control events) first delivers a
  waiting update and then its own, in order; `setView` trims and stored history
  pages do the same. Nothing is delivered twice or out of date, and no update follows
  `detach()`, a dropped socket or a failure. Deltas during a resync are still
  ignored.
- `streamFrameMs` (constructor option or field; 0 = every delta at once) exists for
  tests.

The composer tips type two characters every 36 ms (`TIP_STEP_CHARS`, `TIP_STEP_MS`)
instead of one every 18 ms: the same speed in half the renders, below the 30 fps
renderer target.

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
- Tool results are previews: wherever messages enter client state (full
  snapshots, `HistoryPage`, `SessionProgress`), each message with role `tool` keeps
  only `toolPreview(content)`: the result itself when it has at most
  `TOOL_PREVIEW_LINES` (16) lines and `TOOL_PREVIEW_CHARS` (4096) UTF-16 units,
  otherwise its first 16 lines cut to 4096 units (never inside a surrogate pair) and
  a last line holding `…`. The card draws at most 14 lines and `showImagePath` reads
  the first line, so nothing in the client reads past the preview; a result cut by
  lines still shows the card's `....` marker, a result cut by characters (one long
  line) shows the cut preview. The preview is a flat copy (UTF-8 round trip), not a
  `slice`: a JavaScriptCore substring keeps its parent (up to 200,000 characters per
  result) alive. The daemon still sends whole results and counts them in its page and
  tail budgets. Sub-agent bodies are not cut: the agent viewer draws each message
  whole (up to 256 KiB), and `/select` copies user and assistant text only.
- Loaded budget: one session holds at most `LOADED_BYTES` (3 MiB,
  `KOMA_TERM_LOADED_BYTES`) of message content, tool result previews included, apart
  from the mounted window and a one-page margin on each side (`keepRange`,
  `trimLoaded`). While following the tail the oldest part is dropped; while reading
  far back the newest part is dropped. Each margin is at most one page
  (`pageRows` units) and half of `CHAT_WINDOW_BYTES` (192 KiB), but always holds at
  least one row beyond the window when one is loaded, however heavy. Without that
  row a page that lands above the window could be trimmed again before the window
  moves into it, and the pane would ask for the same page forever.
- Short tails: the daemon counts tool results whole (up to 200,000 characters each) in
  the attach tail, so when the last turns carry heavy results the tail can be a few
  messages, shorter than the viewport. Two rules keep the earlier history reachable:
  - Fill: while the pane follows the tail, is not detached, mounts every loaded row
    (`from === 0`) and the daemon holds older messages (`base > 0`), a transcript that
    does not overflow the viewport after layout fetches the older page (page kind
    `fill`) and stays at the bottom, still following. It repeats until the transcript
    overflows, the tail budget stops mounting the new rows, the history starts, or a
    fetch fails or brings nothing. It checks after every completed renderer frame
    (which covers resizes) and after layout on new rows, a page landing, a session
    switch or a replaced history. One page is in flight at a time, and a fill never asks
    again at or above the lowest base it asked for in the same history (session id and
    `history_rev`), so an empty, failed or trimmed page is not asked for twice. A `tail`
    page (Latest or a scroll to the end from a detached view) puts the daemon's short
    attach tail back under the same key, so its landing clears that floor and the fill
    starts over. A fill does not block scrolling; a wheel-up while it is in flight turns
    its landing into an ordinary older page. If the fill fails or comes back empty, that
    wheel-up is dropped (the pane has left the tail with nothing new) and the next one
    asks for the older page, as after a failed older page. Filled rows are inside the reported view (`keepFrom` of the
    mounted rows, `keepTo` open while following), so trimming does not drop them.
  - Wheel-up on content that does not overflow: the top and the bottom are the same
    place, so the wheel direction decides. A wheel-up loads older rows (mounted ones
    above the window, or the older page from the daemon) when any exist and sends
    nothing otherwise; a wheel-down, and a scrollbar release (no direction), keep the
    bottom rule (page newer while detached, else follow the tail).
  - `DaemonLink` shares an in-flight page per session, direction and history epoch, so
    after a rewind the new history's page is not answered by the replaced one.
  Measured (30 MB history, 96-248 KB results, 120x45): the tail opened with 7 messages
  in 4 rows and 45,090 wheel-up events sent no `GetHistory`; now one fill page opens
  15 messages in 9 rows that fill the screen, a fling reaches message 0 in 3 s, and the
  daemon served 71 pages in total, none while the reader was idle.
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
- Scrolling or paging (`useScrollSweep`, `note()` from `syncScroll` and from a landing
  history page) collects in idle sessions too. A fast fling allocates faster than
  JavaScriptCore collects on its own (heapUsed 22 -> 68 MB in 6 s, then one
  collection back to 21 MB, footprint 160-171 MB). Above `LIVE_SWEEP_FLOOR` a
  collection (`collectOnly`: `gcAndSweep`, no shrink) runs at most every
  `SCROLL_COLLECT_MS` (500 ms) and a sweep that also shrinks at most every
  `LIVE_SWEEP_MS` (2 s). Below the floor the footprint is read at most every
  `SCROLL_CHECK_MS` (250 ms), and not at all inside the gap. A slow collection
  stretches the gap to 20 times its duration (5% of the main thread), up to 30 s.
  Nothing runs while a labelled cleanup is pending, no label is shown, and a failed
  sweep is dropped. Collections took 6 ms on average, 15 ms at most; the fling costs
  about 20 more points of one core. Paging and mounting are not delayed.
- View recycle is disabled; the process never restarts itself.

Sweeps return JavaScript heap pages only. Native widget and wasm pages, and
allocator pages freed but not given back, stay until the allocator reuses them.

## Runtime options

The launcher starts the client with these JavaScriptCore options (Bun 1.4.3 and
1.4.5 accept all of them):

- `BUN_JSC_useFTLJIT=0` and `BUN_JSC_useOMGJIT=0`: no FTL tier and no wasm OMG tier.
  FTL compiles and the OMG compiles of the tree-sitter grammars leave tens of MB of
  transient allocations in Bun's allocator arenas (JSC heap, wasm and JIT memory all
  live there) and burn CPU on compiler threads. Highlighting in wasm is about 1.65x
  slower without OMG, on the worker thread.
- `BUN_JSC_numberOfDFGCompilerThreads=1`, `BUN_JSC_numberOfBaselineCompilerThreads=1`
  and `BUN_JSC_numberOfWasmCompilerThreads=1`: one compiler thread per tier.

Not used: `useJIT=0` (the client does not start), `useBBQJIT=0` (highlighting about
40x slower), `MIMALLOC_*` and `--smol` (no measurable effect).

A name the user already has in their environment keeps the user's value. The
launcher lists the names it added in `KOMA_CLIENT_ONLY_ENV`, and `childEnv()`
removes those names and the marker from every child the client spawns, including the
session daemon and so every command the agent runs. A `BUN_JSC_*` the user set
themselves is not listed and reaches children unchanged.

`koma --terminal-self-test` runs `packaging-self-test.tsx` with the same list
(`CLIENT_JSC_ENV` in `term_preview.rs`), without `NODE_ENV=production`. Bun exits 1
before running any code when an option name is unknown, so a runtime bump that
renames one fails the release gate. The test also highlights every shipped grammar
without the OMG tier.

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
| Scroll-back to the first message, idle session, runtime options, no scroll sweep (2 runs) | n/a | scrolling max 126-128, held 104-106, after return 110-112 | 152-165 / 165-174 |
| Scroll-back to the first message, idle session, scroll sweep (2 runs) | n/a | scrolling max 94, held 88, after return 101-102 (held 90-ish for the first 20 s) | 102-104 / 103-104 |
| Scroll-back, live streaming, scroll sweep vs none (1 pair) | scrolling max 104, held 95, return max 118 | scrolling max 96, held 93, return max 105 | 105 / 117 (was 118 / 121) |
| `/select`, 30 MB (61 pages streamed) | n/a | 62 / 88 / 63; 63 30 s after | 88 / 144 |
| Development build, guard on, streaming 30 MB | 114 -> 648 | 93 / 118 / 99, flat | 123 / 147 |
| Development build, `KOMA_TERM_PROFILE=1` | grows | 99 / 129 / 102 | 145 / 161 |
| Real launcher, onboarding idle | n/a | 40-43 | n/a |
| Runtime options, 25-minute mixed soak (30 MB + tools + 8 MB sub-agents) | steady 95 (78-116), vmmap peak 130, CPU 27.2% | steady 85 (75-103), vmmap peak 104, CPU 17.9% | |
| Runtime options, fling to message 0, live streaming, 30 MB | 1 s peak 150-154, vmmap 161-166, CPU at tail 24-26% | tail 81, held 91-93, 1 s peak 129-134, vmmap 133-139, CPU 14-16% | |
| Runtime options, fling in an idle session | vmmap peak 243 | vmmap peak 164-166 | |
| Runtime options, time to first paint (median of 7) | 208 ms | 189 ms | |
| Tool result previews, scroll-back with 48-155 KB results (idle, 740 messages) | no progress: 368,860 wheel events in 400 s, base 729 -> 667, 3,886 pages (1.9 GB), 1 s peak 151 | message 0 in 5 s (4,600 events), 68 pages (31 MB); held 103, after return 99 | 122 / 122 |
| Tool result previews, fling to message 0, live streaming, 30 MB (3 runs) | tail 81, held 91, after return 89, late tail 89 (115 pages) | tail 79-81, held 88-94, after return 91-93, late tail 77-78 (60 pages) | 120-139 / 125-141 |
| Tool result previews, 300 s mixed soak (30 MB + tools + 8 MB sub-agents) | steady 85 (25-minute run) | steady 81 (76-90), CPU 14.8% | 90 / 95 |
| Streaming coalesced to 33 ms + tips at 36 ms, runtime options, streaming 30 MB, 80 s (pair run together) | CPU 14.2%, tail median 78 (73-86) | CPU 10.8%, tail median 81 (73-84) | |
| Same, idle 30 MB, 160 s (pair, mean after 40 s) | CPU 2.6% | CPU 2.4% | |
| Same, fling to message 0, live streaming, 30 MB | see tool result previews | tail 80, held 92, after return 89 (85-98) | 101 / 105 |

Notes:

- Tool result previews (2026-12-08, Bun 1.4.3 production payload, runtime options
  on, runs 2-3 in parallel): with previews the whole 30 MB bench history (3,637
  messages) loads in 1.57 MB of content, so the reader reaches message 0 without any
  trimming and returning to the tail needs no page. The return is now one remount
  instead of 28 s of paging; its transient (120-139 MB for about a second, then
  91-93 for a minute while the highlighter is held) replaces the paging peak of
  129. With 48-155 KB results (`RESULT_X=5`) the reader could not scroll back at all
  before: each 512 KiB page outweighed the 192 KiB margin, was trimmed again before
  the window reached it, and was asked for again.
- Startup: the first snapshot and first paint push the footprint to about 130-145
  MB for about 0.2 seconds, 0.3 seconds after start, and it falls to about 96 MB
  within half a second and to the idle level within a minute. The spike grows with
  the mounted rows (about 95 MB at 6 units, 132 at 24, 140 at 48); the steady state
  does not need a smaller window, so the defaults stay.
- Scroll-back used to be the one state above 100 MB. The bench scrolled from the
  tail of 30 MB to the first message with about 19,000 wheel events. While the first
  message is shown, the client holds 1.5-3.1 MB of messages and 54 mounted rows, and
  the JavaScript heap is 11-22 MB. The peaks were JavaScript heap garbage between
  collections (a 0.3 s series: heapUsed 22 -> 68 MB in 6 s, then one collection back
  to 21), and the freed pages that were not handed back stayed in the footprint
  (105 MB held, 110 after return). A smaller loaded budget, window or page size did
  not change it. The scroll sweep (above) bounds it: with it the idle fling peaks at
  about 104 MB (lifetime peak 103-104 against 165-174 MB), is held at 88 and returns to
  about 101 MB (the highlighter worker is held for about a minute after the return).
  Three runs of the same scenario at 2026-12-08 showed 1 s peaks varying by about 10 MB.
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
varies. `history-paging.test.tsx` covers paging, epochs, the detached view, the
streamed `/select`, scroll-back past replies heavier than the margin cap and a
history of 150 KB tool results that loads whole as previews, and short attach tails
(the fill at 80x24 and 100x70, wheel-up on a transcript shorter than the viewport,
no requests for a short history, no second request after an empty fill page, a
rewind while a fill is in flight, the fill again after Latest from a detached view, a
wheel-up while a fill is in flight with the page landing or coming back empty);
`history-window.test.tsx` covers the row window. The fixtures put about 4 KB of
reply text in each turn, because the 25 KB results load as 4 KB previews.
`protocol.test.ts` checks `toolPreview` and that a preview does not keep its parsed
result alive.

These are synthetic checks. Changes to the transcript, the window, paging or the
daemon projection must be re-measured with the pty bench against the table above.

The launcher no longer enforces `KOMA_TERM_MAX_MB`; existing settings for that
variable have no effect.

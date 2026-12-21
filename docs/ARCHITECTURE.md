# Architecture

A ratatui TUI coding **agent** (optional wry GUI) over **multi-provider** HTTP APIs
(OpenAI-compatible, Anthropic Messages, Codex, Koma Free, CommandCode, … — often
via OpenRouter or a direct endpoint). Built to make budget and weak models usable
for real work. Two pillars drive it:

1. **Agentic tool-use loop** — the model can call a rich filesystem/shell tool set;
   a three-layer safety harness (workspace check + prompt classifier + tool-call
   classifier) governs what it is allowed to do without human approval.
2. **Token efficiency** — prompt caching plus a non-destructive "short-send"
   summarisation rail keep cheap models inside budget without losing context.

Sessions are per-directory, resumable, and independently configured. The launch
modes are **daemon + thin client** (default) and standalone (`--local`).

This document describes the Rust agent and its ratatui terminal client. Plain `koma`
now opens the OpenTUI terminal (`src-term`, see
[`INSTALL_AND_BUILD.md`](INSTALL_AND_BUILD.md)); the ratatui TUI described here is
`koma legacy`, with `koma legacy agents` (session hub, `--resume`) and
`koma legacy alone` (standalone, no daemon; the hidden `--local` flag).


---

## 1. Overview

```
┌─────────────────────────────────────────────────────┐
│  ratatui TUI (main thread, sync event loop)         │
│  Mode: Chat, SessionHub, Settings, Agents, Bash, …  │  ← many mutually exclusive modes
└──────────────────────┬──────────────────────────────┘
                       │ mpsc / IPC (local or daemon)
┌──────────────────────▼──────────────────────────────┐
│  tokio (stream, classifiers, sub-agents, …)         │
│  · stream_complete  (provider-specific wire)        │
│  · shortsend::shape (API-bound payload only)        │
│  · classify_prompt / classify_toolcall              │
│  · awareness::summarize_with_fallback               │
└──────────────────────┬──────────────────────────────┘
                       │ HTTPS
                  ┌────▼────┐
                  │ models  │  multi-provider
                  └─────────┘
```

On-disk state lives entirely in `~/.koma/` and is never mutated by the
short-send rail; display and storage are always the full conversation (dual rail).

---

## 2. Event Loop

**File:** `src-agent/src/app/runtime/event_loop/` (`mod.rs::run_loop`, plus `drains.rs`, `sessions/`, `global/`, `daemon/`)

`runtime/` is a **module tree** (`app/runtime/mod.rs`), not a single file. The entry
point `run_loop` runs the synchronous main-thread loop:

```
tick
 ├─ 1. Service every session (`service_all_sessions`): drain each session's
 │       active_rx (StreamEvent loop via try_recv), tool-task results and
 │       sub-agent channels, so a background session keeps streaming
 │       while another is on screen. Foreground session shown below:
 │       Token → append to streaming buffer
 │       Reasoning → append to parallel reasoning buffer
 │       Usage → stash prompt_tokens / cached_tokens / cost
 │       ToolCalls → stash pending calls; Done calls advance_turn
 │       Done → advance_turn (commit assistant msg; run tools or end turn)
 │       Error → finish_stream with error; reset agentic-loop state
 │       Compacted → apply_compaction_result (deferred if anim < 1 s)
 │       HarnessVerdict → surfaced only on harness_rx, not here
 ├─ 1b. Drain harness_rx  (advisory PC verdict — separate channel)
 ├─ 1c. Deferred compaction apply (if compact_apply_at gate has passed)
 ├─ 1d. Reindex-completion poll (missing workspace roots → info toast)
 ├─ 1e. Comet shimmer clock (work_since rising/falling edge)
 ├─ 2. Input poll
 │       timeout: 8 ms while waiting, 100 ms idle
 │       drain-all-on-tick: inner poll(Duration::ZERO) loop
 │       Key → controller::input::handle_key → Action → apply_action
 │       Mouse: native terminal selection (capture off by default;
│              PageUp/PageDown scroll; QuitConfirm re-enables capture)
 │       Resize → dirty = true
 │       Paste → controller::input::handle_paste
 └─ 3. Draw if dirty (view::draw)
```

**Adaptive timeout:** 8 ms streaming (≥ 60 fps token display + comet redraw),
100 ms idle (no busy-spin). Timeout changes when `state.rest.waiting` changes.

---

## 3. Data Flow (MVC)

```
KeyEvent
  → controller/input/                 →  Action
  → app/runtime/actions/              →  state mutation
  → view/mod.rs::draw()               →  terminal frame

Slash input:
  → controller/command.rs::parse()    →  Command
  → app/runtime/commands/             →  state mutation / task spawn
```

`controller/input` is purely a translation layer; it returns `Action` values
and never mutates state. `apply_action` owns all state changes and async spawns.
The view is read-only with respect to state.

---

## 4. Async / Streaming Bridge

One `tokio::runtime::Runtime` is created in `main.rs`. The main loop is
synchronous; async work is spawned via `handle.spawn(...)`.

**One channel per request.** `start_stream_task` (in `app/runtime/stream/run.rs`)
opens a fresh `tokio::sync::mpsc::unbounded_channel` for each request. The
receiver is stored in `state.rest.active_rx`; the sender goes into the spawned
task. When the harness prompt-classifier runs, it uses a **separate** dedicated
channel (`state.rest.harness_rx`) so its verdict never mixes with stream events.

**StreamEvent variants** (defined in `service/mod.rs`):

| Variant | Meaning |
|---|---|
| `Token(String)` | Append text to the streaming buffer |
| `Reasoning(String)` | Append to the parallel reasoning buffer (display-only) |
| `ReasoningDetails(Vec<ReasoningDetail>)` | Merge OpenRouter `reasoning_details` fragments for replay |
| `ContextPrepared { prompt_tokens, effective_window, drss_active }` | Local post-DRSS estimate and window for the footer; display only |
| `Folding` | Dispatch is waiting for the context fold; sets the status line |
| `FoldFailed(reason)` | The fold failed and this request is trimmed; shows a toast |
| `Usage { prompt_tokens, completion_tokens, cached_tokens, cost }` | Stash token/cost accounting |
| `ToolCalls(Vec<ToolCall>)` | Stash requested tool calls; consumed on Done |
| `Done` | Stream finished; call advance_turn |
| `Error(String)` | Stream failed; surface to status line |
| `Retrying { attempt, max, delay_ms }` | Transient upstream error; the task sleeps and retries, turn continues |
| `Compacted { summary, kept_tail }` | /compact result; apply to conversation |
| `HarnessVerdict { allow, reason }` | Advisory PC verdict; delivered on harness_rx only |

The enum has further variants for other side channels (for example the endpoint
list delivered on `endpoints_rx`); see `service/mod.rs`.

**Cancellation.** `abort_current` aborts the task's `AbortHandle` and sets
`active_rx = None`. A dropped receiver silently discards any late events from the
aborted task (the emit helper does `let _ = tx.send(...)`) — no generation
tagging required.

---

## 5. Agentic Loop and Tools

**Files:** `app/runtime/stream/turn.rs::advance_turn`, `stream/tools/approval.rs::process_tools`, `stream/tools/dispatch.rs::run_tool` / `finish_tool_round`

The model emits `tool_calls` during streaming. On `Done`, `advance_turn`:
1. Commits the assistant message (content + tool_calls) to the conversation.
2. If no tool calls → turn is done; sets `waiting = false`.
3. If tool calls → runs `process_tools`, which executes or gates each call,
   then calls `finish_tool_round`, which appends results and calls
   `start_stream_task` again. The loop continues until the model returns no more
   tool calls; there is no fixed step cap (`agent_steps` only counts rounds).

Normal execution does not require a separate planning step. In Plan mode, the
runtime restricts tools to permitted investigation and planning operations;
`plan_ready` pauses for approval before implementation. Tool execution checks
the live mode, including calls proposed before a mode change. Built-in, MCP, and
delegated tools follow the same Plan restriction. All MCP tools are currently
unavailable in Plan: server annotations alone are not trusted capability policy.
Changing mode stops an active model response requested under the previous mode
and invalidates an old plan approval park. An operation already dispatched
cannot be rolled back by changing mode. Plan approval uses the reviewed
`plan_ready` body; compact execution retains that exact body instead of rereading
a possibly changed `plan.md`.

**Tool trait** (defined in `tool/mod.rs`):

```rust
pub trait Tool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn parameters(&self) -> Value;         // JSON Schema
    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<String>;
}
```

**`ToolCtx`** carries `workspace: PathBuf` (the primary workdir, following a live
`cd`), `workspaces: Vec<PathBuf>`, `dir_cache: Arc<RwLock<DirCache>>`,
`plan_read_only` (the live Plan restriction) and `memory_dir`, among others.

**Built-in tools** (`all_tools()` in `tool/mod.rs`):

| Tool | Source | Notes |
|---|---|---|
| `read` / `write` / `edit` / `delete` / `dir_list` | `tool/fs/` | Filesystem (risky write path) |
| `grep` / `glob` | `tool/search.rs` | Search |
| `bash` / `bash_output` / `bash_kill` | `tool/shell.rs` + `app/bgbash` | Shell as job; FG parks turn; BG / Ctrl+B detach. On Windows the shell is Git Bash (discovery in `tool/winpath.rs`) |
| `cd` | `tool/cd.rs` | Changes the session's effective cwd |
| `git_operator` / `git_cred` / `git_worktree` | `tool/git_*.rs` | Git (prefer over bash) |
| `task` / `task_output` / `task_kill` / `task_send` | `tool/task.rs` + subagent | Sub-agents |
| `remember` / `forget` / `recall` | `tool/memory.rs` | Project memory |
| `skill_find` / `skill_load` / `skill_unload` / `skill_create` / `skill_modify` | `tool/skill.rs` | Skills |
| `message_find` / `message_load` | `tool/history*.rs` | Chat-history search and exact recall (DRSS) |
| `web_*` / `browser_*` / screenshot and image tools | `tool/internet/` | Fetch / full browser (feature-gated) |
| `computer_*` / `screen_browser_*` | `tool/computer.rs`, `tool/screen_browser.rs` | Native desktop and screen-browser control (explicit GUI enablement) |
| `plan_enter` / `plan_ready` / `checklist` / `mission_*` / `seqthink` | `tool/plan.rs`, `tool/todo.rs`, `tool/sdlc.rs`, `tool/seqthink.rs` | Plan / mission modes |
| `ultra_shelf` | `tool/ultra_shelf.rs` | Read-only view of what an `/ultra` room found |
| `graph_query` | `tool/graph.rs` | Import graph (`linker` feature) |
| … | `tool/mod.rs` `all_tools()` | Canonical registry |

**Sub-agent risky calls.** A sub-agent has no human of its own. `subagent_risky` in `config.json` (`classifier` by default, or `parent`, or `deny`) decides what its risky tool calls (`tool::tool_is_risky`) go through: the tool-call classifier, the parent session's approval prompt, or a refusal. The one gate is `risky_gate` in `app/subagent/engine.rs`; a sub-agent only runs structured tool calls, so text markup in its reply never reaches it. Under `parent` the call is announced as `AgentEvent::ApprovalRequest`, kept on the `SubAgent`, and projected onto the session's `awaiting_approval` snapshot as `subagent-<id>:<call id>`; `ApproveTool` and `DenyTool` answer it down the sub-agent's approval channel. The SDK sets it with `config.subagent_risky.set`.

Paths: there is **no** `tool/fs.rs` — use `tool/fs/{read,write,edit,delete,dirlist,helpers,mod}.rs`.


**Sandboxing.** `resolve(workspaces, path)` canonicalises the path and checks
containment inside the target workspace. `resolve_read` also accepts the session
directory and active skill directories, but does not guess a different workspace
for a bare path. Writes always use `resolve` — strict. On Windows, paths are
normalised first (verbatim `\\?\` prefixes stripped; see `tool/winpath.rs`).

**Multi-workspace `[N]` prefix.** A path like `[2]src/main.rs` resolves against
workspace 2. A bare path resolves against workspace 0. `parse_ws_prefix` extracts
the index. The `[N]` convention is documented in `src-misc/system-tools.txt`.

**Tool output truncation.** Long tool results are returned as-is and indexed as
blobs in `messages.sqlite`; the DRSS layer controls how much of the archive
re-enters each API request.

**Hard tool deny list.** `tool/policy.rs` holds names and `*`/`?` globs of tools
that never run. The list is the union of `KOMA_TOOL_DENY` (comma or whitespace
separated, read on every check) and `tool_policy.deny` in `config.json` (set
through the SDK method `config.tool_policy.set`, re-read when the file changes).
It is empty by default. A denied tool is dropped from every advertised list (the
main turn, sub-agents, rooms) and refused with a tool error in `execute_tool`,
in `process_tools` before any intercept, bridge or approval prompt (so a call
harvested from plain text is refused too), in the sub-agent loop and in the room
router and builtins. A host that embeds koma uses it instead of relying on a
gateway to strip tools.

---

## 6. Tool-Approval Harness

**File:** `src-agent/src/app/harness.rs`

Controlled by `settings.classifier_enabled` (default: on). When disabled the
loop behaves exactly as before — no secondary-model calls, no workspace check.
The risky-call set is `tool_is_risky` in `tool/mod.rs` (`write`, `edit`, `delete`,
`bash`, `git_operator`, `web_download`, and the mutating `browser_*` tools);
`git_worktree remove` is gated separately inside `process_tools`.

Three layers:

**WC (workspace check)** — deterministic, no network. Checks whether the session
workdir (the live `cd` override when set) is at or under the process launch directory
or an entry of `settings.workdir` / `settings.allowed_folders`. Called once per tool round in `advance_turn`;
if blocked, all pending tool calls are answered with a refusal and the turn halts.

**PC (prompt classifier)** — advisory only. Runs once per user turn as a background
task spawned AFTER `start_stream_task` kicks off (the stream is never gated). Verdict
arrives on `harness_rx` and is surfaced as a toast if `allow = false`. Fail-open:
a classifier failure means `allow = true` with the real error as `reason`.

**TAC (tool-call classifier)** — per risky call (write/edit/delete/bash) in both
agent modes. Intent-aware: it sees the user's latest message plus the proposed call.

TAC per-mode behaviour (when classifier enabled):
- `available + allow` → Auto runs inline; Normal still prompts (user always approves in Normal).
- `available + block` → Auto records a "blocked by harness" result and continues; Normal prompts.
- `unavailable` → BOTH modes degrade to a human `y/n` prompt (real error shown); never silently runs or blocks.

When classifier is disabled: Normal prompts on risky calls; Auto runs them inline.

All classifier calls use `classify_with`, which sets `reasoning: {exclude: true}` to
strip the model's chain-of-thought from the response (keeps verdicts clean and fast).

Timeout: `CLASSIFY_TIMEOUT = 120 s`. Every failure becomes an unavailable verdict
carrying the real cause (HTTP error / timeout / unparseable reply).

---

## 7. Reasoning Channel

The model's `delta.reasoning` field is a **separate streaming channel** from
`delta.content`. The service layer emits `StreamEvent::Reasoning(chunk)` for
these fragments; they accumulate in a parallel buffer in `AppStateRest` and are
rendered dim/italic above the answer.

**Persisted for display; never sent back as text:**

- `ChatMessage.reasoning` is stored with the message (see `dto/chat/message.rs`) so
  the transcript can show thinking after reload. Provider-specific
  `reasoning_details` stay `#[serde(skip)]`: in memory within a turn only, echoed
  back on tool-continuation requests.
- `take_reasoning()` drains the live stream buffer at assistant-commit time.
- The buffer is also drained on interrupt and tool-round boundaries so it cannot
  bleed into the next turn or the short-send fold.
- Secondary calls (classifier, fold, …) still use `reasoning: {exclude: true}` so
  CoT does not contaminate utility replies.

When a model streams its entire answer into `reasoning` and leaves `content`
empty (e.g. deepseek-v4-flash with reasoning on), `final_answer()` promotes the
reasoning text to become the content so it shows in the foreground and persists.

---

## 8. Dual-Rail Short-Send (DRSS)

The terminal footer shows `17% ↑51.5K[49.4K] ↓1.3M $232.9321 [!]`:
percentage is the latest provider-reported full input divided by that request's
effective context window, after DRSS shaping (including system text and tool
schemas). Before the first report, a local estimate is marked `~`. Once reported,
input, cache and percentage remain visible together through subsequent requests,
missing-usage responses and failures until fresh positive prompt usage arrives.
Cached tokens in dim brackets are part of input, not added to it; a reported cold
cache stays visible as `[0]`. Output and cost remain cumulative. A missing
dispatch-time limit shows `—%`
until the next request. The paired prompt/limit snapshot travels to attached
clients and does not alter history, budgeting, or billed usage. When the latest
request uses condensed archive context or shortened message bodies, `[!]` becomes
a bold, shimmering `[DRSS]`. An enabled setting or index-only pass does not light
it up; the next uncondensed request restores `[!]`. The local animation continues
between turns without marking the session busy or changing polling cadence.

**Files:** `src-agent/src/app/runtime/shortsend/`, `src-agent/src/model/msglog/drss.rs`,
`src-agent/src/service/context_limits/`

DRSS shapes a clone of the outgoing request. The displayed conversation,
`messages.json`, and original SQLite message bodies remain unchanged. SQLite
stores derived search terms, content fingerprints, an archive boundary and the
current fold summary.

In the main chat, older history is reduced by the **fold lane**: an automatic
compaction that a model writes in the background and that only changes what is
sent. The deterministic trim is its fallback. `/ultra` room lanes have no fold
lane and use the deterministic trim alone.

```text
History rail: full original conversation -> display + messages.json
                                |
                                +-> outgoing clone
Request rail: [A system] [B summary or archive index] [C live context] -> [D reply]
```

### Fold lane

```text
              request size vs W
   < 70%          70% to 80%              >= 80%
     |                |                      |
  send as is    start fold in          wait for the fold
                background;            ("folding...")
                send as is                |        |
                                      finished   failed
                                          |        |
                                    swap summary  trim 80% -> 60%
```

`src-agent/src/app/runtime/shortsend/fold.rs`. Dispatch consults the lane inside
the stream task, before shaping, so a wait is an ordinary busy turn for the TUI,
headless `run`, SDK and daemon clients.

- **Thresholds.** A fold starts at 70% of W. A request at or above the swap point,
  80% of W or less when the reply reserve needs more room, waits for it. Sizes are
  DRSS estimates, which count high for ASCII text, so real provider usage at
  these points is lower.
- **Span.** The newest rounds, about 10% of W and always the last one, stay
  verbatim. The summarizer reads the previous summary plus every live message
  after it, including anything a fallback trim dropped. A span under 10% of W is
  not folded.
- **Model.** The `Compactor` role writes the summary. If the span does not fit its
  window, Main writes it. If it does not fit Main either, long bodies are clipped,
  then the oldest messages are left out and the summary request says how many.
  "ClaudeAI (Plan)" is never used for a background fold, and Plan sessions are not
  folded.
- **Size and time.** The summary is capped at the smaller of 12,000 estimated
  tokens and 5% of W. The model call times out after 600 seconds.
- **On the wire.** B becomes the fold block: the objective, the kickoff charter,
  the runtime's approved plan (the first 2,000 characters it records) and the
  summary. Its bytes change only with a new fold, objective or plan, so the
  provider's prompt cache holds between folds.
- **Persistence.** One row in `drss_fold` (`through`, `summary`). Messages up to
  `through` stay off the wire. `messages.json` is never rewritten.
- **Discarding.** A finished summary is stored only if the archived rows it covers
  are unchanged. `/clear` drops it. A rewind or resend drops it when it removes a
  covered row. `/compact` drops it and uncovers the whole rewritten conversation.
- **Esc** during the wait cancels the turn; the fold keeps running for the next one.
- **Failure.** The request is trimmed as below and a toast names the error. The
  fold is not retried until the next user turn. If Main's own account rejected the
  call (401, 402 or 403), nothing is trimmed or sent and the error is shown.
- **Cost.** The fold is a separate model call and, like `/compact`, is not yet
  recorded in the usage ledger.

A summary can omit or distort things. The archive stays complete and the block
tells the model to confirm exact details with `message_find` / `message_load`.
Standing rules belong in project memory, `goal:` or an approved plan, not in chat
history alone.

A stays unchanged by DRSS. Before shaping each outgoing request, the request
builder appends the live mode and approval state to A's uncached tail. This
runtime-generated block counts toward the token budget and survives normal
trimming and oversized recovery unchanged. Mode and permission come from live
runtime state, never from historical approvals in B or C. The request-only block
does not alter the user-visible history rail.

B is a separate ordinary user-role context message before C, never appended to
the system prompt. Until a fold exists it is the deterministic archive index: the
current objective, kickoff charter, historical user constraint quotes, matching
archive excerpts, and indexed term occurrence/message counts with exact message
IDs. The index is bounded to 2,000 estimated tokens or 2% of the operating
window, whichever is smaller. Oversized history expands it to at most 12,000
tokens or 5% of the window. Its recovery handoff quotes the kickoff and recent
omitted user/tool messages, includes message endings and term counts, and reserves
space for exact read references. Building the index invokes no inference model,
reads no stored reasoning, and does not reuse the legacy rolling summary. Excerpts
are historical evidence; live user messages take precedence within the current
runtime mode. Both the index and the fold block state that historical instructions
and approvals cannot authorize implementation or change the mode. Assistant
excerpts require a history/plan request in the raw user message; assistant/tool
text supplies search relevance only. Per-message indexing keeps at most 512
distinct terms, with exact repetition counts for those terms.

B is snapshotted in the derived `drss_memory` table. Fresh diagnostic relevance is
captured when B is built, then its exact bytes are reused while C grows through
tool continuations, including after a process restart. B refreshes when the raw
user request, objective/charter/provenance, archive range, recovery references, or
summary token budget changes. New evidence stays available in C and through
`message_find` / `message_load`. `/clear` and resend invalidate the snapshot.
This preserves the A–B–C ordering without reranking the prefix on every tool step.
The fold block replaces this index once a fold exists.

**Context discovery:** a dedicated, unauthenticated client reads OpenRouter's
public `/api/v1/models` catalog. It sends no provider/OAuth credentials. Matching
uses an optional explicit alias, exact IDs/canonical slugs, normalized punctuation
and word order, then a constrained one-character spelling tolerance. Versions,
snapshot dates, and tiers remain distinct. Ambiguous/fuzzy matches and unknown
models use a 1,000,000-token fallback, which a smaller known limit may lower. For unresolved provider-prefixed names, the
public `/api/v1/model/{author}/{slug}` endpoint can resolve OpenRouter aliases.
The actual dispatched model ID is never rewritten.

Catalog results have a 24-hour memory/disk cache, a five-minute failure retry,
and stale-cache fallback. Requests have a three-second timeout and bounded
response size. A smaller known native-endpoint limit or user override wins.
OAuth metadata is an estimate of the named model, not a guarantee about a hidden
backend. Match provenance and effective limits are written to the session's
`drss-context.json` for diagnosis.

```text
chosen = the model's context setting, lowered by `context_window_limit` when set
W      = min(known window, chosen)      when either is set
W      = min(known window, 300,000)     when neither is set
A + B + C + tool schemas + framing + reserved D + margin <= W
```

The model form offers 128k, 256k, 512k and 1M, prefilled with the catalogue's
context length when it reports one, and requires a value to save. A chosen value
replaces the automatic 300k ceiling, so it is the user's cost control: a larger
window folds later and sends more per request.

| Path | Trim starts | Trim target |
|---|---|---|
| Main chat, fold healthy | only when the request cannot fit W | 60% W |
| Main chat, fold failed | 80% W | 60% W |
| Room lanes | 75% W | 60% W |

A trim removes the oldest indexed completed units from the outgoing clone until
it reaches the target. The persisted boundary prevents old units returning on the
next turn. Cache warmth and message counts do not override these points. Token
counts are conservative estimates; provider tokenization and image accounting can
differ.

Recovery runs before the first provider request; no failed model call or manual
`/compact` is required. If an old session has messages in its transcript missing
from SQLite, DRSS writes exact copies into `drss_recovery` with separate stable
keys and an FTS index. Original archive rows/IDs, usage, and `messages.json` remain
unchanged. Covered recovery keys persist alongside the regular boundary so the
next send does not reintroduce omitted legacy text. `/clear` and resend reset
coverage while keeping the exact copies readable.

The latest user request, unfinished/live tool round, attachments, and messages
without a durable original or recovery copy are protected. Assistant tool calls and all their results stay together.
If protected live context exceeds the trim point, recovery can borrow spare
room within W, after accounting for A, the actual B, schemas, framing, margin, and
a useful reply (up to 4,096 reserved tokens, proportionally less on small models).
W never increases. Only when that complete budget still overflows
do large assistant/tool bodies become read-pointer stubs, largest first and only
until the request fits. Calls, arguments, replay metadata, and the active user
request stay intact.

`message_find` discovers messages with bounded deterministic excerpts near the
matching text. It defaults to the current session, latest first, 10 results;
`skip`/`limit` page results (maximum 20 per page, skip up to 10,000). Role, project
scope, inclusive `after` and exclusive `before` timestamps, and oldest/relevance
ordering are optional. Timestamps require seconds and an explicit timezone.
Time ordering applies before limiting candidates, including across project
sessions. Unknown original times on recovery copies are null, sort last for date
ordering, and are excluded by time filters. A time-limited or unavailable-sibling
search reports incomplete coverage instead of claiming exhaustion. Search pages
are a live view, so new matching messages can shift skip offsets.

Search responses cap previews at 400 Unicode characters and the entire response
at 6,000 characters / 12,000 UTF-8 bytes. `next_skip` advances by the number actually
returned, with `has_more` and plain instructions for refining or continuing a
search. Previews contain only message content; stored reasoning and attachment
reload details are excluded from search results.

`message_load({ref, offset, max_chars})` reads the exact selected message. A ref
identifies the session plus original message ID or recovery key. Project refs
resolve only to registered sessions in the same canonical bucket. Current-session
`message_id` / `archive_key` references from DRSS are also supported. Reads return
at most 3,000 Unicode characters, including embedded NUL, with timestamp, role,
total length and `next_offset`; attachment hints have a separate bounded header.
Legacy `message_find({message_id|archive_key, offset, limit})` reads still work.
DRSS protects both tools' returned pages from restubbing and advertises
`message_load` for exact recall. Both schemas have plain object roots; runtime
validation enforces exclusive modes without provider-sensitive root unions.

A request that still cannot fit its protected input/metadata or cannot store
required recovery copies fails explicitly; the history rail remains intact. `/clear` resets the active index range; resend truncation invalidates stale
boundary/index entries.

**Objective precedence:** explicit user goal > approved mission's single active
open leaf > immutable kickoff charter. Assistant drafts never set the objective.
Repeated goal/clear phrases during tool continuations do not rewrite provenance.

**Settings:** `short_send_enabled` is the master switch for both the fold lane and
the trim. Each model entry carries `context_window`, chosen in the model form.
The session's `context_window_limit` (0 = unset) lowers it further, or sets the
ceiling for a model without one; `context_model_alias` supplies
an explicit OpenRouter capability ID. The two session values are exposed in GUI settings
and persisted in session `settings.json`. `max_output_tokens` requests a reply
limit (a positive custom value takes priority; 0 = 128k), clamped by available
room and provider output metadata. Sub-agent requests share the 128k default
and clamp on every host, including direct xAI. Context and reply ceilings are
separate: a 128k context window does not leave room for a full 128k reply. Generic
chat completions, Anthropic, and Command Code receive this calculated limit.
Codex OAuth rejects output-limit fields, so its output is provider-controlled;
input shaping still reserves reply room.
Legacy `short_send_engage_n`, `short_send_tail_n`, and `sliding_cache` fields remain
readable for compatibility but no longer control DRSS. Their controls and edit
handlers are removed from General settings; saving current settings leaves these
legacy values untouched.

`/compact` is a separate, explicitly requested operation that rewrites the visible
conversation. DRSS never invokes it; the fold lane only changes what is sent.

---

## 9. SQLite Blob Archive

**Files:** `src-agent/src/model/msglog/` (`schema.rs`, `query.rs`, `blobs.rs`, `drss.rs`, `history_search.rs`)

Each session has `messages.sqlite` alongside `messages.json`. Tables:

| Table | Purpose |
|---|---|
| `messages` | Append-only log: role, content, created_at, prompt_tokens, completion_tokens, cost |
| `blobs` | One row per "heavy" message (code fence, large text, tool output): id, msg_id, kind, token_est, snippet |
| `summary` | Legacy rolling-summary record (unused by deterministic DRSS) |
| `drss_index` / `drss_terms` | Derived content fingerprints and bounded term counts |
| `drss_state` | Active archive range and persisted outgoing boundary |
| `drss_memory` | Bounded deterministic B snapshot and refresh-input fingerprint |
| `drss_recovery` / `drss_recovery_fts` | Exact legacy copies, independent read keys, coverage, and keyword index |

The same file also holds per-session tables for other features (`file_changes`,
`bash_jobs`, `subagents`, `file_baselines`, `sdlc_nodes`, `sdlc_events`,
`mission_meta`, `schema_meta`); see `model/msglog/schema.rs`.

Heavy thresholds: `token_est >= 400` (≈1 600 chars) for general messages, `>= 150` for tool outputs, or any message containing a triple-backtick fence. Kind: `"code"`, `"tool_output"`, or `"large_text"`.

Snippet extraction skips leading noise lines (box-drawing, fences, blank lines) so the first snippet character is real semantic text; leading noise would otherwise make blobs unsearchable.

The DRSS `drss_index` / `drss_terms` tables provide deterministic search and counts, and `drss_fold` holds the current fold summary. Original message content is preserved by DRSS. Explicit resend can truncate abandoned history; `/compact` preserves the archive. Archive appends are best-effort, so DRSS protects any live message it cannot match to an archived record.

The archive survives `/compact` — it is never rewritten on compaction.

---

## 10. Prompt Caching

**Files:** `dto/chat/role.rs` (`CACHE_SPLIT_MARK`), `dto/openrouter/request.rs` (`to_wire`, `system_parts`)

One `cache_control: {type: "ephemeral"}` breakpoint is placed on the **stable head** of the system message. `ChatMessage.content` stays a plain `String` internally; `to_wire` converts it to a `WireContent::Parts` array only for the system message.

The system message content is assembled as:

```
[base prompt + personality + project instructions + memory]  ← STABLE (cached)
[plan-word steer]                                            ← STABLE (same word per session)
CACHE_SPLIT_MARK  (two invisible Unicode chars U+2062 U+2061)
["\n\n# Project files (top level)\n" + dir listing]         ← VOLATILE (uncached)
["\n\n# Project summary\n" + awareness text]                ← VOLATILE (uncached)
[current runtime mode + approval state]                     ← VOLATILE (uncached)
```

`to_wire` splits at `CACHE_SPLIT_MARK`, attaches `cache_control: ephemeral` to the
head part only, and emits the tail as a second uncached part. The plan-word steer is
chosen ONCE per `OpenRouterClient` construction (once per session) so the prefix is
byte-stable across all requests in that session.

Direct xAI chat-completions calls (OAuth or API key) also send `x-grok-conv-id`
using the client's stable cache-routing ID. Streaming, one-shot requests, retries,
and refreshed credentials reuse the ID. The header is scoped to `api.x.ai` and
its regional subdomains; OpenRouter and other providers keep their own routing.
xAI prefix caching remains best-effort: changing A, refreshing B, changing tool
schemas, or provider cache eviction can still reduce cache hits. A content-block
cache marker does not make the remaining prefix independent of those changes.

`usage.prompt_tokens_details.cached_tokens` from the response drives the
`tokens_cached` readout and the `provider_caches` latch (once any response reports
cache hits, the flag is never reset). DRSS uses its fixed token bands independently.

---

## 11. Multi-Model Robustness

**Files:** `src-agent/src/service/openrouter/` (`catalogue.rs`, `helpers.rs`, `oneshot.rs`, `stream.rs`; provider wires in `anthropic/`, `codex/`, `commandcode/`)

- **Capability-gated reasoning.** `effort_caps(models, model_id)` checks whether a
  model has a `reasoning` object OR lists `reasoning`/`include_reasoning` in
  `supported_parameters`. The `/effort` menu is only offered for capable models.
  For models where reasoning is mandatory (`mandatory: true`), the "off" option is
  not shown; instead `reasoning: {exclude: true}` is used on secondary/utility calls.
- **Mode-aware execution.** Normal execution has no forced planning step. Plan
  mode permits investigation and proposal preparation, then waits for approval
  through `plan_ready`; the runtime enforces permitted tools.
- **Context length preference.** `context_length_for` (in `catalogue.rs`) uses the smaller positive
  serving-provider / nominal context length, matching DRSS. Missing, null, and
  zero values are unknown; callers use the shared 128 000-token fallback.
- **Provider routing.** `provider_routing_for(slug)` sets `only: [slug], allow_fallbacks: false`
  for non-empty slugs; omits the field entirely for empty slugs (OpenRouter default routing).
- **`reasoning: {exclude: true}`.** Used on ALL secondary / utility calls
  (classifier, awareness, …) to strip chain-of-thought from responses —
  never `enabled: false`, which 400s on mandatory-reasoning endpoints.

---

## 12. Mode State Machine

**File:** `src-agent/src/app/mode/mod.rs`

Exactly one `Mode` is active. Variants include (not exhaustive — see the enum):

| Variant | Role |
|---|---|
| `Onboard` / `OnboardProvider` | First-run chooser / provider OAuth wizard |
| `KeyInput` | Credentials form |
| `SessionPicker` | Legacy `--resume` list (startup flag) |
| `SessionHub` | `/resume` live + history two-pane hub |
| `Chat` | Normal conversation |
| `Loading` | Warming splash |
| `Settings` | `/settings` |
| `Agents` / `Mcp` / `Extensions` / `ExtStore` | Full-screen managers |
| `Bash` / `Todo` / `Remote` / `Help` / `Notifications` / `Usage` / `Attachments` | Overlays / panels |
| `Effort` / `Model` / `Skill` / `MessageRewind` / `QuitConfirm` | Other overlays |
| `ExtScreen` | Extension-driven TUI screen |

Key transitions (simplified):

```
First run                     → Onboard / KeyInput
--resume flag                 → SessionPicker (or hub path)
/resume                       → SessionHub
SaveCreds / warm complete     → Chat
/settings /agents /mcp /bash… → matching Mode
Esc from overlay              → Chat (or prior detail)
```

---

## 13. On-Disk Layout

```
~/.koma/
├── config.json                  ← global: palette, provider/model catalogue, MCP servers,
│                                  OAuth connections, installed extensions
├── session.sqlite               ← session registry (UUID → metadata)
├── usage.sqlite                 ← cost ledger across all sessions
├── notifications.sqlite         ← notification history (WAL; also one per session dir)
├── sessions/
│   └── <pwd_hash>/              ← bucket per working directory
│       ├── settings.json        ← shared model catalogue (per-dir settings)
│       ├── memory/              ← shared project memory (MEMORY.md)
│       ├── media/               ← downloaded files (web_download tool)
│       └── <uuid>/              ← one directory per session
│           ├── settings.json    ← api_key, model, provider, name, effort,
│           │                      workdir[], compaction, awareness_*, classifier_*,
│           │                      allowed_folders[], short_send_enabled,
│           │                      context_window_limit, context_model_alias, max_output_tokens
│           ├── messages.json      ← Vec<ChatMessage> (full transcript, incl. display-only reasoning)
│           ├── messages.sqlite    ← append-only archive (messages + blobs + legacy summary + derived DRSS tables)
│           ├── drss-context.json  ← context-limit match provenance (diagnostic)
│           └── images/          ← pasted/screenshot attachments
├── run/
│   ├── <session_id>.sock        ← session-daemon socket
│   └── <session_id>.pid         ← advisory PID file
└── mcp.sock                     ← global MCP daemon socket (singleton)
```

The root is `~/.koma/` on Unix and `%LOCALAPPDATA%\koma` on Windows
(`model/store.rs::base_dir`). `config.json` is read/written by
`model/app_config.rs::AppConfig`: `palette` (the old `theme`/`accent` fields are
deprecated and no longer drive rendering), the global provider and model catalogue,
`mcp_servers` and `mcp_project_approvals`, OAuth connections and installed
extensions. All per-session config lives in `settings.json`.

Notification history is a SQLite store (`model/notifications.rs`) owned by one
ordered worker thread. It runs in WAL mode and retries transient open/IO failures.
A request names a session or none; with none it uses `<base>/notifications.sqlite`,
otherwise the session directory's copy. It never recreates a deleted session.

`session.lock` holds the owning process PID; liveness is probed via portable `kill(pid, 0)` (not `/proc`) on unix, so it works on both Linux and macOS; on Windows the equivalent lives in `model::proc_win::pid_alive` (`OpenProcess` + `GetExitCodeProcess`, biased toward reporting a process alive on any ambiguity).

`workdir` in `settings.json` is a `Vec<String>` (backward-compatible: a legacy
plain-string value is deserialized as a one-element vec). The first non-empty
entry is the effective workspace (`Session::workdir()`); all entries contribute to
the harness workspace allow-set and the multi-workspace `[N]` index.

Extension installation is global, but `InstalledExtension.activation` defaults to
`on_demand` (including legacy entries). A `global` extension is active everywhere;
otherwise its id must appear in the session's persisted `active_extensions` list.
`/extension use` selects or unloads an extension for the current session. Workspace
roots, MCP tool advertisements and dispatch, extension agent definitions, published
context, and extension-initiated prompts/tasks all follow that activation decision.
The session's `extension_workspace_roots` records managed roots for reconciliation;
missing provenance triggers one-time cleanup of known legacy secondary roots.
User roots and the primary workspace remain intact. The system prompt names the
current roots even for a single workspace, while the visible history stays unchanged.
Session daemons keep extension tool registrations locally even when ordinary MCP
tools use the shared proxy. Proxy cache refreshes preserve these local tools, and
calls dispatch to the session's extension host.

---

## 14. System-Prompt Assembly

**File:** `src-agent/src/resources.rs::build_system_prompt`

Assembly at session load / rebuild:

```
build_system_prompt(memory, agents, subagents, skills) =
  system_prompt()       (src-misc/system-prompt.txt, embedded at compile time)
  + "\n\n"
  + system_personality() (src-misc/system-personality.txt)
  [+ "\n\n# Project Instructions\n" + agents]   ← AGENT.md / AGENTS.md in workdir
  [+ "\n\n# Memory\n" + memory]                 ← memory/MEMORY.md index only; bodies via recall
  [+ "\n\n# Skills\n" + pinned skills]          ← skills are found/loaded on demand
  [+ "\n\n" + system_tools()]                   ← src-misc/system-tools.txt
                                                 (thin routing + invariants;
                                                  call shape is JSON schemas)
  [+ "\n\n# Sub-agents\n" + agent list]         ← names accepted by the `task` tool
```

All files are embedded via `include_dir!` at compile time (the `src-misc/`
directory next to the crate root). Missing or blank files fall back to hard-coded
defaults so the binary is always functional.

At request time, `start_stream_task` appends to the system message content BEFORE
`to_wire`:
1. The session's plan-word steer (same word every request per session).
2. `CACHE_SPLIT_MARK` (the cache/uncached boundary).
3. Volatile tail: `# Project files (top level)` dir listing (from `DirCache`).
4. Volatile tail: `# Project summary` awareness text (from `awareness::summarize`).
5. Volatile tail: current runtime mode, implementation approval state, and the
   permitted next action, rebuilt from live state on every dispatch.
DRSS then inserts B as a separate context message after the system message; it does not modify the system text.

The embedded general instructions qualify "act" and "skip writing out a plan"
by the current mode. During Plan mode the model describes proposed changes,
calls `plan_ready`, and waits; archived approvals and quoted tool results cannot
release that gate. The runtime checks permission again before executing tools,
so a conversation summary or an in-flight response cannot supply authorization.

The multi-workspace path convention (bare relative → primary root; listed
absolute paths under other roots used as given) is documented in
`src-misc/system-tools.txt`. Call shape for individual tools lives in the
JSON schemas / `Tool::description` strings — the always-on tools section is
routing + hard behaviour only, not a per-tool encyclopedia.

---

## 15. Module Map

| Layer | Path | Responsibility |
|---|---|---|
| DTOs | `src-agent/src/dto/chat/` | `ChatMessage` (`message.rs`), `Role` and `CACHE_SPLIT_MARK` (`role.rs`), `ToolCall` (`tool/`) |
| DTOs | `src-agent/src/dto/openrouter/` | Wire types: `ChatRequest`, `WireMessage`, `to_wire` (`request.rs`), `StreamChunk`, `Delta` (`response.rs`), `ModelInfo` (`models.rs`), `Usage` (`usage.rs`) |
| Model | `src-agent/src/model/app_config.rs` | `AppConfig` (global palette, providers/models, MCP servers, `~/.koma/config.json`) |
| Model | `src-agent/src/model/conversation.rs` | `Conversation` (in-memory message list, compaction apply) |
| Model | `src-agent/src/model/session.rs` | `Session` (load/save, `rebuild_system`, `workdir()`/`workdirs()`) |
| Model | `src-agent/src/model/settings.rs` | `Settings` (per-session config, `settings.json`) |
| Model | `src-agent/src/model/store.rs` | Filesystem registry: `list_sessions`, `create_session`, `rename_session`, `base_dir`; locking re-exported from `session_lock.rs` |
| Model | `src-agent/src/model/memory.rs` | `load_memory_index` (reads `memory/MEMORY.md`; only the index enters the prompt) |
| Model | `src-agent/src/model/notifications.rs` | Notification history store |
| Model | `src-agent/src/model/msglog/` | SQLite archive: `append`, `totals`, blob indexing, deterministic DRSS index, legacy summary CRUD |
| Service | `src-agent/src/service/mod.rs` | `StreamEvent` enum definition |
| Service | `src-agent/src/service/openrouter/` | `OpenRouterClient`: `stream_complete` (`stream.rs`), `complete_with`, `classify_with` (`oneshot.rs`), `effort_caps`, `context_length_for` (`catalogue.rs`) |
| Service | `src-agent/src/service/context_limits/` | Context-window discovery for DRSS |
| Controller | `src-agent/src/controller/input/` | `handle_key` (`mod.rs`) → `Action` (`action.rs`); `handle_paste` (`paste.rs`) |
| Controller | `src-agent/src/controller/command.rs` | `parse` → `Command`; palette matching |
| View | `src-agent/src/view/mod.rs` | `draw` dispatcher; routes to mode-specific views |
| View | `src-agent/src/view/chat/` | Chat transcript + status line + input bar |
| View | `src-agent/src/view/markdown/` | Markdown block renderer (code fences, inline code, headings) |
| View | `src-agent/src/view/theme.rs` | Colour palette from `AppConfig.palette` |
| View | `src-agent/src/view/settings/` | `/settings` overlay layout |
| View | `src-agent/src/view/effort.rs` | `/effort` picker overlay |
| View | `src-agent/src/view/key_input.rs` | Credentials form layout |
| View | `src-agent/src/view/session_picker.rs` | Session list layout |
| App | `src-agent/src/app/mod.rs` | Module root |
| App | `src-agent/src/app/state/` | `AppState` + `AppStateRest` (all mutable runtime state; per-session state in `state/runtime/`) |
| App | `src-agent/src/app/mode/` | `Mode` enum + `KeyInputForm`, `PickerState`, `SettingsState`, `EffortPickerState` |
| App | `src-agent/src/app/runtime/session_mgmt.rs` | `build_client`, `warm_session` |
| App | `src-agent/src/app/runtime/event_loop/` | `run_loop` (main synchronous loop) |
| App | `src-agent/src/app/runtime/actions/` | `apply_action` (Action dispatcher) |
| App | `src-agent/src/app/runtime/commands/` | `apply_slash` (Command dispatcher) |
| App | `src-agent/src/app/runtime/stream/` | `start_stream_task`, `abort_current` (`run.rs`); `finish_stream`, `advance_turn` (`turn.rs`); `process_tools`, `run_tool` (`tools/`) |
| App | `src-agent/src/app/runtime/shortsend/` | DRSS: fold lane (`fold.rs`), `shape` (`window.rs`), token budgets (`budget.rs`), objective (`goal.rs`), recovery |
| App | `src-agent/src/app/runtime/terminal.rs` | Terminal setup/teardown helpers |
| App | `src-agent/src/app/mcp/` | MCP client (`connect.rs`, `proxy.rs`), JSON import and project `.mcp.json` (`project.rs`), `${VAR}` expansion, `koma mcp` CLI (`cli.rs`) |
| App | `src-agent/src/app/harness.rs` | `classify_prompt`, `classify_toolcall`, `workspace_allowed`, `Verdict` |
| App | `src-agent/src/app/awareness.rs` | `summarize_with_fallback` (project-awareness secondary call) |
| Tool | `src-agent/src/tool/mod.rs` | `Tool` trait, `ToolCtx`, `all_tools()`, `resolve`, `resolve_read` |
| Tool | `src-agent/src/tool/fs/` | Read, Write, Edit, Delete, DirList |
| App | `src-agent/src/lsp/` | Host LSP for GUI coding panel |
| Tool | `src-agent/src/tool/search.rs` | Grep, Glob |
| Tool | `src-agent/src/tool/shell.rs` | Bash tool defs + `capture_raw` (non-intercept callers) |
| App | `src-agent/src/app/bgbash/` | Bash job registry: every model `bash` is a `BashJob`; Ctrl+B promote |
| Tool | `src-agent/src/tool/dircache.rs` | `DirCache`, `DirCacheUpdate`, `reindex` |
| Tool | `src-agent/src/tool/winpath.rs` | Windows path normalisation and Git Bash discovery |
| Tool | `src-agent/src/tool/pong.rs` | Pong (heartbeat) |
| Resources | `src-agent/src/resources.rs` | Compile-time embed of `src-misc/`; `build_system_prompt`, `wanderer_word` |
| Misc | `src-misc/system-prompt.txt` | Base system instructions (embedded) |
| Misc | `src-misc/system-personality.txt` | Tone/style addendum (embedded) |
| Misc | `src-misc/system-tools.txt` | Thin tool routing + hard behaviour (schemas carry call shape) |
| Misc | `src-misc/classifier-prompt.txt` | PC policy prompt (embedded) |
| Misc | `src-misc/classifier-toolcall.txt` | TAC policy prompt (embedded) |
| Misc | `src-misc/wanderer.json` | Whimsical plan lead-in word corpus (embedded) |

---

## 16. How to Add a Feature

**New slash command:**
1. Add a variant to `Command` in `controller/command.rs`.
2. Add a `match` arm to `parse()` in the same file (and to `COMMANDS` if it should appear in the palette).
3. Add a `match` arm to `apply_slash()` in `app/runtime/commands.rs`.

**New key binding:**
1. Add a match arm under `controller/input/` (`handle_key` in `mod.rs`, or the per-mode file; `handle_paste` in `paste.rs`).
2. Return the appropriate `Action` variant (add one in `action.rs` if needed).
3. Handle the new variant in `apply_action` in `app/runtime/actions/`.

**New settings field:**
1. Add the field to `Settings` in `model/settings.rs` with `#[serde(default)]`
   and a default fn so existing `settings.json` files load without error.
2. Add a draft field to `SettingsState` in `app/mode/settings/state/` and wire
   it through the settings form and `apply_action::SaveSettings`.

**New tool:**
1. Define a zero-size struct implementing the `Tool` trait in the appropriate file
   under `tool/` (or a new file). Implement `name`, `description`, `parameters`
   (JSON Schema), and `run`.
2. Add it to the `vec!` in `all_tools()` in `tool/mod.rs`.
3. If it mutates the workspace, add its name to the `tool_is_risky` match in
   `tool/mod.rs` so the harness and approval gate apply to it.

---

## 17. Build and Run

```sh
# First run — opens the OpenTUI terminal (needs the prepared payload, see
# INSTALL_AND_BUILD.md: python3 scripts/prepare-terminal.py)
cargo run -p agent

# The ratatui TUI described here
cargo run -p agent -- legacy

# Session hub — resume a previous conversation
cargo run -p agent -- legacy agents
```

The crate is `agent` and its binary is `koma`. No environment variables are required; all
configuration is entered interactively and stored per-session in
`~/.koma/sessions/<pwd_hash>/<uuid>/settings.json`.

License: Apache-2.0.

---

For the web GUI architecture, see [`ARCH_DESIGN_WEBGUI.md`](ARCH_DESIGN_WEBGUI.md).

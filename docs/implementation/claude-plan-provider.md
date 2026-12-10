# ClaudeAI (Plan) provider

"ClaudeAI (Plan)" lets a koma chat session run on the user's own claude.ai
subscription. koma does not call the Anthropic API for it. It runs the user's
own `claude` binary (called "the claude CLI" everywhere in koma's UI) in
stream-json mode and serves koma's tools to it over MCP. The provider is opt-in
and marked **experimental**. The first time it is used, koma shows a one-line
note: it runs your own claude CLI with your own login.

The code name is `ClaudeSub`, so it does not collide with `AgentMode::Plan` or
the Planner role. The code lives in `src-agent/src/service/claude_sub/`.

## Plan vs Credit

koma has two Claude providers. They are separate code paths and share no
credentials.

| | ClaudeAI (Plan) | ClaudeAI (Credit) |
|---|---|---|
| Wire id | `claudesub` | `claudeai` (unchanged) |
| Stored as | Keyless `ProviderConn` (`api_type: claude_sub`, endpoint `claude-sub://local`, empty key) | `OAuthConn` with tokens from a browser PKCE login |
| Who holds the login | The claude CLI. koma never sees a token. | koma (`~/.koma/config.json`) |
| Billing | The user's plan limits (the 5-hour and weekly windows) | Extra-usage credit on the account |
| How requests run | A long-lived `claude -p` child per session | Direct HTTPS from koma |
| Models | Aliases `opus`, `sonnet`, `haiku` (static, never fetched) | The usual catalogue |
| Usage readout | `5h N% · week M%` (only the windows the CLI reports) | `$cost` |
| Works in | Chat sessions and sub-agents | Everywhere, rooms included |

The Credit provider was only relabelled: `OAuthProvider::ClaudeAI.label()` is
now "ClaudeAI (Credit)". A stored connection named `claude (<id>)` is shown as
"ClaudeAI (Credit) · <id>" at display time (`OAuthConn::display_name()`), so
no config migration runs. Nothing else in the Credit path changed.

## Policy note

The Agent SDK terms say third parties may not offer claude.ai login or plan
rate limits without Anthropic's approval. A support article describes using the
SDK with a plan. koma handles this as follows:

- koma never offers its own claude.ai login. The user signs in with
  `claude auth login` in their own terminal, using their own installed CLI.
- koma identifies itself to the CLI with
  `CLAUDE_AGENT_SDK_CLIENT_APP=koma/<version>`. It never sets
  `CLAUDE_CODE_ENTRYPOINT` and never impersonates another client.
- The provider ships opt-in and labelled experimental. The terms must be
  confirmed before a public release. Anthropic's policy can change with no code
  change in koma.

## Connecting (detect flow)

Picking the row "ClaudeAI (Plan) · experimental" in the OAuth picker (TUI,
onboarding or the web GUI, where its kind is `detect`) runs a detect flow
instead of a browser login:

1. Locate the binary: `KOMA_CLAUDE_BIN`, then `PATH`, then `~/.local/bin/claude`.
2. `claude --version` must report 2.1.339 or newer. A newer version works and
   doctor notes that it is untested.
3. `claude auth status --json` must report `loggedIn: true`,
   `authMethod: "claude.ai"` and `apiProvider: "firstParty"`.
4. On success koma creates the keyless provider (only once) and opens the model
   form. The first time, the one-line experimental note is shown: on the TUI
   status line when a session exists, on the TUI onboarding model step, and in
   the web GUI as a toast (it rides the `success` `OAuthState` push in its
   `error` field, which on `success` carries an informational note).

Detect, `koma doctor` and the transport all refuse an API-key login or a
Bedrock/Vertex/Foundry setup.

**Credentials.** koma never reads `~/.claude/.credentials.json` or the
Keychain, and never holds a token. It parses the `auth status` output into four
fields only: `loggedIn`, `authMethod`, `apiProvider` and `subscriptionType`. The
raw output contains the email and org id, so it is never logged or stored.
stderr text that reaches an error message, a log or doctor is capped and has
email addresses replaced with `<email>`.

## Process model

- **One long-lived child per chat session.** The command is
  `claude -p --input-format stream-json --output-format stream-json …`. It sets
  `--tools ""` so no built-in tools are available. koma's tools are served as
  MCP server `koma`, through `--strict-mcp-config`, `--setting-sources ""` and
  `--disable-slash-commands`. koma never passes `--bare` or
  `bypassPermissions`. stdin stays open, and one persistent stdout reader per
  child always drains it.
- **Caps.** At most 2 live session children machine-wide, counted under
  `~/.koma`. A child idle for 10 minutes is stopped, and the next turn resumes
  it. A child parked on a koma tool call (for example waiting for your
  approval) is not idle and is kept; only after 6 hours parked is it stopped as
  a leak backstop. If a child with parked calls does restart, the results koma
  kept are sent with a note that they are the real outcomes of those calls,
  never "cancelled and did not run". Children are spawned on the daemon's main
  runtime by a registry actor, never on a short-lived helper runtime.
- **System prompt.** koma's prompt head is written to a file in the session
  directory and passed with `--system-prompt-file` and
  `--system-prompt-snapshot off`, if the probes pass. Otherwise koma falls back
  to `--append-system-prompt-file`. The prompt is never put in argv.
- **Changing context.** The volatile context (project listing, awareness
  summary, active skill bodies, extension `context.set` blobs, screenshot
  catalogue) is sent as a `<koma-context>` block on the first frame, after a
  respawn, and when the mode changes. It is also re-sent when the active skills
  or the active extension context change (`PlanCtx::context_key`), so a skill
  or extension context activated mid-session reaches a warm child (a recorded
  deviation from "first frame, respawn and mode change only": the block is
  bounded, and without it a mid-session skill would never reach a warm
  child). Changes to
  only the project listing, awareness summary or screenshot catalogue reach the
  child at the next respawn or mode change.
- **Tool errors.** A koma tool result that reports a failure, denial or block
  (`error: …`, `denied by user`, `blocked…`, the SDLC/harness gate refusals,
  `<tool> rejected: …`) goes back over MCP as `isError: true`. koma stores tool
  results as text without a status field, so these prefixes are the signal.
- **Compaction.** koma owns compaction. The child's auto-compact is disabled.
- **History.** The child owns the API history. koma keeps a sync cursor (a hash
  per message, cached) and sends only the new turns. A rewind or edit makes the
  cursor stop matching, and koma then reseeds the child with a capped
  transcript. An interrupt is an allowed divergence: koma resumes the child and
  tells it the cancelled tool calls were cancelled.
- **Transcripts.** The CLI saves its own session transcripts under
  `~/.claude/projects`. koma sessions therefore show up in `claude --resume`,
  and koma never deletes them.

### Environment

Each child inherits the daemon's environment with these changes:

- **Removed:** every `ANTHROPIC_*` variable (including `ANTHROPIC_API_KEY`,
  `ANTHROPIC_AUTH_TOKEN` and `ANTHROPIC_BASE_URL`), `CLAUDE_CODE_OAUTH_TOKEN`,
  `CLAUDE_CODE_ENTRYPOINT`, `CLAUDECODE`, the Bedrock/Vertex/Foundry switches
  and `AWS_BEARER_TOKEN_BEDROCK`.
- **Kept:** `CLAUDE_CONFIG_DIR`, because the user's login may live there.
- **Set:** `CLAUDE_AGENT_SDK_CLIENT_APP=koma/<version>`, `DISABLE_AUTOUPDATER=1`
  and `DISABLE_AUTO_COMPACT=1`, plus the MCP timeout and output limits, so
  koma's own limits apply.

## Where Plan runs

- **Chat sessions** (`run.rs`) and **sub-agents** (`subagent/engine.rs`) call
  `OpenRouterClient::stream_complete_plan(conn, ctx: PlanCtx, …)`.
- Plain `stream_complete` with a Plan connection and no `PlanCtx` fails with a
  clear message. **Rooms** therefore refuse Plan models.
- **Background roles** (skill ranking, Awareness, the SDLC edit historian and
  the advisory prompt classifier) are skipped when Main is on Plan, so a turn
  never cold-starts extra claude processes. They resolve through
  `resolve::resolve_background_role`, which never returns a Plan route; new
  background callers must use it. Only the Safeguard/TAC classifier, which
  gates risky tools, may use a Plan one-shot. Extension `models.invoke` refuses
  every role that resolves to Plan, `role: "main"` included, so an extension
  never spends plan quota on cold claude CLI spawns.
- **Compaction (recorded exception).** `/compact` and auto-compaction call
  `complete` on the Main route, which on Plan is a one-shot claude CLI child.
  This is the one other Plan one-shot besides the Safeguard/TAC classifier:
  koma owns compaction (the child's own auto-compact is off), so it must be
  able to summarise a Plan session.
- **macOS and Linux only** (`claude_sub::SUPPORTED`). On other OSes (Windows) the
  picker and the web GUI list have no "ClaudeAI (Plan)" row, a Plan conn from a
  synced config is never usable (Main falls back as for any unusable route), the
  hidden `plan-mcp` / `plan-overage` commands are not dispatched, and every entry
  point refuses with "ClaudeAI (Plan) is available only on macOS and Linux."

## Limits and overage

- The CLI's rate-limit events are merged into `PlanLimits`. The status row
  shows only the windows that are present, for example `5h 12% · week 62%`, or
  just `week 62%` on an account that reports no 5-hour window.
  A rate-limit event that arrives between rounds (after a tool round has
  detached) reaches every Plan session's readout on the next event-loop tick
  through the limits watch (`drain_plan_limits`), not only at the next round.
- **Overage is a hard stop by default.** When the CLI reports that a request
  drew on extra usage, koma stops the session's child and refuses further
  requests. The request that tripped the guard has already been billed: the
  guard can only stop the requests after it. The block lasts until the earliest
  reported window reset (recorded in `~/.koma/plan-limits.json`).
- **Way out.** `koma plan-overage status` shows the policy and any block;
  `koma plan-overage clear` lifts a block now (the next overage event blocks
  again); `koma plan-overage allow` keeps sending Plan requests while extra
  usage is billed, and `koma plan-overage stop` restores the default. The
  running daemon picks the change up on its next Plan request. The overage
  message and `koma doctor` name these commands.
- If the CLI says requests now draw from extra usage, the message also points
  at `KOMA_PLAN_PROMPT_MODE=append` (the CLI's own system prompt plus koma's).
- Errors never fall back to Credit or to koma's free route.

## `koma doctor`

Doctor has a "ClaudeAI (Plan)" line:

- **Not configured:** it shows where the claude CLI is (or that none was found)
  and does not run it.
- **Configured:** it runs `claude --version` and `claude auth status --json`,
  bounded to 45 s. It reports the binary path, the version (noting a newer,
  untested one), whether the CLI is signed in, and the plan type.
- **Live children:** the number of claude processes whose parent is a koma
  process, read from one `ps` snapshot.
- **Severity:** a failure is an error when Main is on Plan, and otherwise a
  warning.
- **Never printed:** raw CLI output, email addresses and org ids. Every line
  passes through email redaction.

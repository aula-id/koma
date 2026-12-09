# Terminal design memory

Updated 2026-10-15 after studying the working tree, reviewing the user's terminal
reference, and restoring the earlier chat-led visual baseline and immediate
settings persistence.

## User preferences

- Scope is a function-for-function legacy port with a fresh UI/UX. Do not add
  product features, filters, validation rules, or save conflict policies beyond
  legacy. Reuse existing runtime operations; add adapters only where the new UI
  needs them.

- The user already likes the chat interface, composer, and related chat UI.
  Preserve their appearance and behavior; use them as the design baseline.
- The user explicitly loved the Sessions screenshot on 2026-10-15: black
  background, green accent, subtle selected-row surface, thin rounded borders,
  plain text tabs/actions, and muted shortcut labels. Preserve this visual style.
  **Cooking and History are tabs: show only the active tab's content using the
  available area, never simultaneous stacked or side-by-side panes, even wide.**
  Keep tab switching clickable and keyboard-accessible; retain each tab's
  selection and the History search when switching. This applies to both the
  landing Hub and the daemon-backed SessionHub.
- Improvements concern every full-screen menu, including missing legacy ports,
  rather than only settings.
- The screenshots showed truncated lists inside tall panels, inconsistent width
  and height allocation, and a bare `key —` line far from its provider list.
- The user explicitly wants **both proper inputs and visible, clickable controls**.
  Shortcuts are an additional input method. Do not require users to infer hidden
  editing targets or type credentials into an unexplained line of text.
- Use the available space for content. Short lists/forms can stay compact; do
  not stretch them just to fill the terminal. Long lists must use their actual
  allocated height, keep selection visible, and show that more items exist.
- Put management Add/New actions in the top-right border of their list panel,
  not at the end of the list or duplicated in the footer. Remove redundant
  provider endpoint/type summaries beneath lists; retain errors and confirmations.
- When a panel title has an existing letter shortcut, accent that letter even
  when inactive (for example, the G in General for g/G). Do not invent shortcuts.
- Hide `/select` from src-term slash suggestions while preserving the command
  and its transcript-copy capability. Preserve daemon selection indices when
  navigating or clicking the remaining suggestions.
- Notification banners show a working countdown and a clickable `[x]` for
  immediate dismissal. Time notifications by event identity, never by a newly
  allocated payload or callback; repeated identical notices are distinct events.
- Exit confirmation uses the shared compact overlay above the composer. Keep
  the chat and native composer mounted; suspend their input while confirming.
  In the sessions hub, show it below the hub content and suspend hub controls.
  Preserve Quit/Detach/Cancel shortcuts, scope semantics, approval priority on
  return, draft/selection restoration, and the exiting input lock.
- All terminal on/off controls use the same switch: `[━●]` in `success` when on,
  `[●─]` in `dim` when off. No checkbox squares, dot-only checkmarks, or redundant
  on/off words. The user approved exactly two arrangements:
  - Type A: `[━●] label`, before the text, for membership lists such as model
    roles, agent tools, skills, and extension use.
  - Type B: label aligned left, switch aligned to the right edge of its row,
    for settings, security, and MCP enabled controls. Reserve switch width so
    long labels/status text cannot push it off-screen.
  Reuse the shared toggle renderer; keep existing selection, activation,
  confirmation, and persistence handlers. Status badges, multi-way choices,
  and expand/collapse disclosures are distinct from on/off controls.

## Design signature

- React/OpenTUI; terminal-native and text-first. Hierarchy comes from spacing,
  alignment, semantic text colors, subtle surfaces, and restrained thin borders.
- Default to the earlier terminal’s black/green baseline; theme activation
  immediately changes the palette. Use `src/theme.ts` roles: `bg`, `fg`, `dim`, `accent`, `panel`, `selFg`, `selBg`,
  and status colors. Ten palettes exist; the identity is broader than dark green.
- Accent identifies focus and active elements. Supporting text and inactive
  outlines use `dim`. Filled selection uses the theme's `selBg`/`selFg` pair.
- The root has two columns of horizontal padding. Chat adds a one-row vertical
  inset, one-column transcript insets, and one-row gaps between content groups.
- User messages use a `panel` surface, a solid accent rail, and padded content.
  Assistant content uses a dotted `┊` rail and open space.
- Composer: rounded outline, accent when focused, dim when inactive, accent `[$]`
  prompt, two-column inner padding, adaptive height, session name in the top-right
  border, metadata above, compact status/elapsed/usage below.
- Tool/attachment cards and reasoning disclosure reveal detail progressively.
  Chat palettes have eight stable rows inside a ten-row frame. Preserve this.

## Current menu system

- `src/modes/place.ts` decides full-screen versus overlay. Preserve the existing
  distinction unless the user changes it. Effort, Model, Bash, Todo, Skill, attachment
  lists, extension `use`, and the old settings menu remain chat overlays.
  The effort selector sits above the composer in the same compact frame, with
  its choices and any model-specific reasoning note inside that frame.
  All chat overlays share this order: spacer, Koma/version/mode/model row,
  spacer, overlay, composer border, tips/status. Keep no gap between the overlay
  and composer. This includes suggestions, menu overlays, approvals, rewind,
  subagents and exit confirmation. Keep the native composer mounted and preserve
  existing input ownership and overlay priority. The hub has no composer.
- `src/modes/surface.tsx` handles every full-screen `ModeSnapshot` menu, including
  SessionHub. It forwards bracketed paste to the daemon as `Paste`.
- `Fullscreen` in `src/modes/bits.tsx` gives menus a common title/content/actions
  structure, vertical spacing, and a footer protected from growing content.
- Full-screen rows use accent focus, subtle panel surfaces, and muted supporting
  values. Full-screen actions are understated clickable text with dim shortcut
  labels; preserve the compact overlays and their existing controls.
- Shared list/detail layouts keep both areas at narrow widths. Wide layouts use
  proportional widths, equal panel sizing, and consistent gaps.
- Quick settings keeps Appearance and General compact and side by side when
  space permits, stacked when narrow. Spare space stays outside their rounded
  borders. Summaries are bounded; the top navigation stays visible at every size.
- Fields have visible labels and rounded outlines. Active fields show a caret;
  long active values reveal their tail. Save/Cancel and other actions are
  clickable. Hints must match the current editing/navigation submode.
- Search-provider settings show an explicit provider-named API-key field, saved
  credential status, compact provider choices, and visible Save/Cancel actions.
- SessionHub, all eight OAuth choices, OAuth wait/token/failure states, onboarding
  results, conditional model fields, routes, and model add/filter rows are ported.
- Model catalogue results and conditional field order come from the daemon's
  snapshot. Do not reconstruct OAuth membership or field indices in the client.
- Security navigation starts with daemon and YOLO controls, then domain-grouped
  tools. Dependencies are grouped by tier. Rendering must match daemon ordering.
- `/security` is a SOC-style console (`src/modes/security.tsx`): header pane tabs
  with a posture badge (ONLINE/ARMED/YOLO ACTIVE/OFFLINE); a status board of six
  gauge tiles (runtime, daemon, guest, boundary, egress, catalog) that collapses
  to a one-line strip below 96×28; Docker control + Operations panels with Type B
  switches (daemon `s`, YOLO `o`) folding into one wrapping bar when short; then
  the Tools table (columns, readiness state, filter/search in the top-right
  border, selected-tool detail row with Pull/Activate/Remove) and a Guest map
  panel at ≥110 columns. Pane tabs and controls are not duplicated in the footer.
  Operations has a direct lane chooser (None · Research · Red · Blue, `MenuReplace`
  field `lane`; `l` still cycles). `security:` status lines arrive as `notice` and
  show in the Operations bottom border (or inline in the compact bar). Image pulls
  run in the background; `image_pull` drives an animated spinner/bar (local timer,
  only while pulling) on the Images summary row, the pulling row, the Guest tile
  and the Tools state column; `image_pull_result` keeps the last outcome visible.
- The secure room (`src/room.tsx`, `RoomView`) reuses the chat signature: the user's
  message is a `panel` card with a solid accent rail, every other author sits behind
  the dotted `┊` rail with the name inked (Chief accent, red `error`, reviewer `info`,
  reporter `warn`). The composer is the rounded `[$]` box with `secure` top-right.
  The chat is always one full-width column, never beside a pane. `/status`, `/shelf`,
  `/trajectory` and `/model` open full screen and Esc returns. `@name` and `/command`
  autocomplete in an overlay above the composer. `/model` lists the minions, then a
  lane, then the models registered in the coding agent, with search; the daemon owns
  the list and writes the choice to the session overlay.
- Text editors fit their allocated height and retain the caret in view. Extension
  documents scroll to the selected action. Usage respects cost/token selection.
- Hub, quit, loading, and the subagent viewer also have independent compositions
  outside ModeSurface. These should remain part of future visual review.

## OpenTUI and verification notes

- Installed OpenTUI 0.6.5 uses native scenes. Per-box `resize` listeners do not
  update these layouts; `resized`/`onSizeChange` hooks are rejected by native scenes.
  Read completed layout on the renderer's `frame` event instead, update React
  state only when dimensions change, and remove listeners on unmount.
- Keep `flexBasis={0}`, `minHeight={0}`, and `minWidth={0}` where growing panes
  must share bounded space. Protect fixed fields/actions with `flexShrink={0}`.
- `src/modes/layout.test.tsx` renders 27 full-screen states at 50×24, 80×18, and
  100×40, plus resize, narrow navigation, paste/click, nested-selection, and long
  extension-menu checks. This is rendered fixture coverage, not live-account
  verification of every integration.
- `src/keys.ts` must preserve typed case, punctuation, spaces, and Unicode.
  Normalize navigation names separately from characters entered in forms.
- The daemon owns state and most editing/navigation. Check its actual handlers
  before changing labels, field order, selection indices, or action dispatch.
- The TypeScript check has React/Bun development types and passes. Verify with
  `.tools/bun node_modules/typescript/bin/tsc --noEmit` from `src-term`.

## Full-screen migration follow-up (2026-10-15)

- The previous pass's universal list/detail layout, hint-string button inference,
  and arrow-replay pointer behavior were regressions. Full-screen management lists
  now span their width and open dedicated forms/pages. Preserve compact overlays.
- Panels use complete thin rounded borders with plain titles; existing shortcut
  letters use accent, and focus accents the outline. Keep semantic toggle/status
  colors. Do not add decorative title
  fragments, bulky theme swatches, duplicate edit controls, or bracket every
  full-screen action.
- `modes/actions.ts` defines explicit controls and stable entity selection. Menu
  mutations use additive protocol v1 and correlated results. Legacy Ack is never a
  completion signal for a new menu operation or composer flush.
- `modes/data.ts` is generated from Rust. Regenerate with
  `python3 src-term/scripts/generate-menu-types.py` after changing projections.
- Native inputs/textareas own editable buffers, selection and cursor. Do not
  replace their buffer with each live snapshot. Keep secret values masked and
  unchanged blank secrets intact. Clear the native focus registry on unmount.
- Settings apply and persist when activated: Enter commits a theme immediately;
  moving the highlight alone never applies it. Toggles/choices persist on
  activation; text persists on confirmation. Esc cancels only the current
  unconfirmed edit or goes back; it never undoes an applied setting. Do not add
  screen-level Save buttons, dirty indicators, save/discard prompts, or a
  preview-versus-saved theme state. Retain genuine provider/model/search form
  submission controls. Reuse the existing persistence operation while keeping
  settings open; leaving a clean screen must not rewrite its old catalogue.
  Catalogue reloads must preserve open drafts and stable navigation identities.
- Remote sessions use `remote/term_helper.rs` and `DaemonTransport`; keep the same
  OpenTUI frame decoder/session UI for local and remote. Never suspend the renderer
  to invoke Ratatui for this flow. Credentials travel only over helper pipes.
- Read layout only after a completed renderer frame; pre-layout reads report
  zero and can leave fixed panels with unmeasured rows. Keep list slots stable
  while scrolling and reserve a visible range indicator for clipped lists.
- The forty theme/size color tests inspect captured native spans, not just text.
  `KOMA_PREVIEW_PATH` exports those real frames as an HTML review artifact.
- Type checking now has React/Bun development types and passes. Real daemon and
  SSH-helper integration scripts are in `src-term/scripts`. Read the verification
  limits in `docs/implementation/terminal-slash-parity.md` before claiming parity
  against external accounts, live hosts or installed services.

## Terminal parity preferences (2026-10-15)

- Enclosed surfaces use thin rounded borders; preserve transcript rails and separators.
- Every editable field accepts paste exactly once through its active input.
- Attachments follow their messages and keep their markers and metadata through edits and follow-ups.
- Pending approval controls remain visible and usable immediately above the composer,
  with bounded scrollable details. Approval owns decision keys and paste until resolved;
  preserve the composer draft and restore focus afterwards.
- Composer content wraps by words and grows from the native visual line count after layout.

- OpenTUI textarea `virtualLineCount` is viewport-limited in 0.6.5. Composer height
  must use `editorView.getTotalVirtualLineCount()` after a renderer frame, with
  `minWidth={0}` and `flexBasis={0}` so long content receives a bounded wrap width.

## Form navigation and transient status (2026-10-15)

- Highlighting a field is browsing. Mixed forms start without native input focus;
  Enter or clicking an editable field activates its editor. Esc leaves editing
  before leaving the form. Keep intentional autofocus for dedicated searches and
  multiline editors; result-list arrows and editor arrows retain their own roles.
- Web-search settings start in provider selection. Arrows browse; Enter/click
  confirms. API providers then edit a masked key; DuckDuckGo needs no key.
  Return to providers is visible, Esc returns there before cancelling, and changing
  provider clears its unsaved key. Blank replacement keys retain saved credentials.
- Model provider fields open a compact anchored chooser on Enter/click. Use the
  daemon's eligible provider/OAuth choices, stable IDs and canonical indices.
  Arrows only browse; Enter/click commits; Esc preserves the original binding.
  Use the shared runtime provider helper for query, route and catalogue changes.
- Native drafts, selections and caret offsets survive browsing/editing transitions.
  Scope cached drafts to the form and provider; discard them with the form.
  Flush changed native content before dependent actions, preserving exactly-once
  bracketed paste. Keep Save/Cancel adjacent in short forms and protected in long ones.
- Code blocks are the explicit square-border exception. Render parser code tokens,
  with language labels, inner padding and width-aware wrapping. Never split message
  contents with a fence regex. Preserve indentation, Unicode and literal backticks,
  including streamed and incomplete fences. Python/Rust assets and source hashes
  live in `assets/parsers`; JS/TS use OpenTUI's shipped assets. No runtime downloads.
- Unselected queued follow-ups and attachment controls use neutral colors. Apply
  the accent to follow-ups only while follow-up navigation actually owns focus.
- Do not render images in the terminal yet. Show compact neutral attachment piles,
  laid out horizontally and wrapping onto new rows. Preserve attachment metadata,
  open/remove controls and native image paste support for future rendering work.
- Transient Refreshing/Loading/Installing notices belong at the bottom-right of a
  bordered panel or in a reserved footer status row. They must not insert/remove
  content rows or shift lists and fields while toggling. Preserve useful errors.

Verification: `scripts/verify-form-input.tsx` exercises actual OpenTUI keyboard,
pointer and native selection/paste against an isolated daemon and local catalogue
server. Build the daemon first, then run `.tools/bun scripts/verify-form-input.tsx`.
It captures `/tmp/koma-form-frames.txt` at 50×24, 80×18, 100×40 and 160×45.
`src/markdown.test.tsx` checks real parsers, aliases and captured native color spans
for all four languages and ten themes; it exports `/tmp/koma-code-frames.txt`.
`src/modes/focus-status.test.tsx` covers shared focus, exactly-once selection paste
and stable loading positions. These checks use fixtures and local services; they
are not verification of live provider accounts, OAuth flows, remote hosts or a
future image renderer. Keep the existing daemon harness and Rust protocol checks.

- Bare `/model` opens the five-role picker (main, awareness, planner, compactor,
  safeguard). `/model <role>` remains a direct shortcut; `/model help` and `?`
  retain documentation. Role/agent model lists have an active native search
  input, daemon filtering by name/model/provider, arrow navigation, and Enter
  or direct stable-ID pointer confirmation. Empty results never inherit or
  modify a binding. Esc from a role chosen in the role picker returns there;
  directly opened role pickers still close. Preserve the composer draft.
  `scripts/verify-model-picker.tsx` exercises the flow against an isolated daemon,
  including a persisted role swap, empty results, stable filtered pointer targets,
  native paste, direct shortcuts/help and the four terminal sizes. Fixture startup
  notices are dismissed before the short-terminal geometry captures.

## Independent Usage reader (2026-10-15)

- `/usage` in OpenTUI uses `usage-reader.ts` and the framed `koma remote-usage`
  worker. Start it lazily, retain it for the terminal connection, and poll only
  while Usage is mounted. One request may be active; scope/range/session changes
  invalidate old responses. Cost/Tokens and chart selection are local rendering
  decisions. Keep transient status and the interval detail outside the scrollbox.
- The reader opens only the resolved `usage.sqlite`, read-only, and gathers each
  result in one transaction through the fallible connection queries. Never call
  the writable ledger opener, migrate schemas, or scan session files here.
  `KOMA_TEST_DATA_DIR` remains the debug fixture override.
- `GetMenuCapabilities.usage_reader` advertises optional support. Supporting
  terminals send `SetUsageReader`; the daemon then projects navigation and live
  counters without collecting ledger data. Keep legacy data for other clients.
- Remote Usage travels through its own authenticated SSH child in `term_helper`.
  Usage failures must remain Usage errors, and remote sessions must never create
  a local ledger reader. Keep worker cleanup tied to helper/terminal lifetime.
- Today is local midnight to midnight; Week/Year preserve rolling 7/365-day
  cutoffs. Session is lifetime. Format dates with the reader's UTC offset, fill
  zero periods, and preserve partial boundary buckets and selected timestamps.
- Run `scripts/verify-usage.py`, `scripts/verify-remote.py`, and
  `.tools/bun scripts/verify-usage-ui.tsx` after building Rust.
  These use isolated ledgers, real framed pipes/daemon sockets, and fake SSH,
  not live accounts or external hosts. `usage-dashboard.test.tsx` captures all
  four views at 50×24, 80×18, 100×40 and 160×45, and inspects native color spans
  for every theme. Review `/tmp/koma-usage-frames.txt` and
  `/tmp/koma-usage-review.html`. See `docs/implementation/usage-reader.md`.

- Usage bars use the legacy percentile heat colors (green/lime/orange/red for the
  default palette). Selection uses a separate `^^^` row underneath the bars;
  never fill a selected column's background or recolor its data, because that
  changes its apparent height/intensity. Keep the marker row reserved while browsing.
  Fill the background of each occupied bar row with its heat color as well as the
  glyph foreground, so terminal font line spacing cannot break bars into dashes.

- Year calendars distribute all available columns across visible weeks, including
  fractional cell widths rounded into balanced whole-column widths. Do not cap
  the grid at one/two columns per week and leave half the panel empty. Narrow
  widths still scroll horizontally with selection; avoid overlapping month labels.

- Usage scope, range and metric choices reuse the shared `Action` tabs with
  `primary` for the active choice, like Cooking/History. Use the approved header:
  `Global · Session (tab) | Today (1) | Week (2) | Year (3) | Cost · Tokens (m) | Back (esc)`.
  Keep shortcuts/separators muted. Do not add selected-status dot suffixes or
  custom filled selection wrappers. Hide date controls in Session.

- Memory cleanup never restarts the view (`viewRecycleDue` stays false). A
  blocking sweep goes through `sweepVisibly`: it sets `cleanup…` in the status
  slot, waits a frame so the label paints, then runs `fullSweep`. While a turn is
  live the label follows the timer (`thinking 3.2s · cleanup…`). A live turn only
  gets the non-blocking `Bun.gc(false)` hint. The full sweep runs once the turn
  ends and on the quiet interval. `fullSweep` calls `Bun.shrink()` so freed heap
  pages leave RSS. The valve turns GC back on after RSS grows `GC_REARM_BYTES`.
  Quiet and turn-end sweeps go through `sweepFor`: `cleanup…` shows only at or
  above `CLEANUP_LABEL_FLOOR` (128 MiB); below it they run unlabelled, so the
  label does not flash after every turn. Keep `CLEANUP_LABEL_FLOOR` above
  `LIVE_SWEEP_FLOOR`.

- Every memory reading goes through `memoryFootprint()` (`footprint.ts`), never
  `process.memoryUsage().rss`. macOS compresses and swaps idle pages, so RSS
  undercounts: one terminal read 290 MB RSS at a 1.96 GB footprint, and the
  valve (768 MB) and warning (2 GB) never fired. The footprint is
  `phys_footprint` on macOS (what Activity Monitor shows) and RSS + swap on Linux.

- Keep props stable across renders in the history. The growth that reached 2 GB
  was not OpenTUI. It was React's DEVELOPMENT build, which ran because NODE_ENV
  was unset. react-reconciler calls `performance.measure` with a deep props diff
  on every re-render and never clears the entries. Bun keeps each entry in native
  memory outside the JS heap (20,000 measures is about 634 MB). A live turn
  re-renders many times a second, so a session grew from about 114 MB to 648 MB
  in thirty replies. The launcher (`src-agent/src/app/term_preview.rs`) starts the
  client with `NODE_ENV=production` and records the user's own value in
  `KOMA_PARENT_NODE_ENV`. Every process the client spawns must take its
  environment from `childEnv()` in `src/child-env.ts`, which restores the user's
  NODE_ENV, so the session daemon and the commands it runs never see `production`.
  `Bun.spawn` does not pick up changes to `process.env`, so always pass
  `env: childEnv()`. `src/perf-guard-install.ts` is the first import of
  `src/index.tsx` and disables `performance.measure` before React loads, for
  starts that bypass the launcher. `KOMA_TERM_PROFILE=1` turns the guard off for
  profiling. `fullSweep` clears measures and marks. `bun test` and
  `packaging-self-test.tsx` keep the dev build because `act` needs it; never set
  NODE_ENV=production for them. Stable props are still required, because they keep
  `HistoryTurn` memo hits and avoid native work. `themeFor` and `scrollbars`
  return one object per palette. Border lists are the shared `BORDER_*`
  constants. `Transcript` memoizes the mounted slice and the tool-result map so
  `HistoryTurn` memo holds. Do not pass a fresh object, array or closure to a
  history widget on each render.

- The client targets under 100 MB footprint in steady state (idle, streaming, a
  200+ turn session, sub-agents). Budgets in `history.ts` enforce it:
  `CHAT_TAIL_ROWS` / `CHAT_MOUNT_ROWS` / `CHAT_PAGE_ROWS`, `CHAT_WINDOW_BYTES`,
  `LOADED_BYTES`, `ATTACH_TAIL_MESSAGES` / `ATTACH_TAIL_BYTES`, `PAGE_BYTES`;
  thresholds are in `pressure.ts`. Re-measure any transcript, window, paging or
  projection change with the pty bench against the table in
  `docs/implementation/terminal-memory.md`; `footprint-budget.test.tsx` only
  checks the bounds.

## Interaction rulebook (keys, focus, saving, states)

These rules apply to every screen in `src-term`: chat, overlays, full-screen
menus, hub, remote and the secure room. They extend the sections above and do
not replace them. When a rule here and the daemon's handler disagree, fix the
client label or routing first; change the daemon only when the behaviour itself
is wrong.

### One meaning per key

| Key | Lists | Forms | Overlays and popups | Confirmations |
|---|---|---|---|---|
| Enter | Activates the highlighted row | Browsing: opens the field editor or flips the toggle. Editing: confirms the field. On a focused Save/Cancel stop: does what that stop says | Accepts the highlighted choice | Commits the highlighted button |
| Esc | Goes back one level | Editing: leaves the editor. Browsing: leaves the form | Closes only that overlay or popup | Cancels |
| Tab / Shift+Tab | Switches tab or pane | Next / previous visible stop | Switches chip or button | Next / previous button |
| Up / Down | Move the highlight, stop at both ends, never wrap | Move between fields while browsing | Move the highlight | – |
| Left / Right | Fold, filter or pan only where the hint says so | Caret movement while editing | Move between buttons | Move between buttons |
| PgUp / PgDn | Move one window | Scroll the form | Move one window, or scroll the detail | – |
| Home / End | First / last row | – | First / last row | – |

- Esc backs out exactly one level. The order is: popup, armed confirmation,
  field editor, filter text, then the screen. One Esc press never does two of
  these, and never tears down a connection (SSH bridge, daemon link) when there
  is a level in between to return to.
- A hidden stop never takes focus. Every stop Tab can reach must be drawn and
  accented when it has the cursor. If a stop is not drawn, remove it from the
  cycle.
- Enter never discards. A stop where Enter throws work away must be labelled
  Cancel or Discard and be visibly focused.
- A single key press moves one row. Do not de-duplicate keys with a time window;
  held-key repeat is real input.
- Relative steps (replayed Up/Down) are computed from the selection the daemon
  will have after the steps already sent, not from the snapshot captured at
  keypress.
- Letters are never both text and commands on the same screen state. While a
  confirmation is armed or a field is being edited, command letters (`q`, `s`,
  `d`) do not fire.
- Scroll keys work wherever the wheel works. Every scrollable region
  (transcript, approval detail, notification detail, room transcript, status
  panels) scrolls with PgUp/PgDn, and with Up/Down when no list owns them. A
  scroll region that only the mouse can move is a bug.
- A view that follows live output opens pinned to the bottom, keeps following
  until the user scrolls up, and returns to the bottom on End and when the user
  sends a message. While not following, show a clickable `Latest ↓`.
- In chat, End on an empty composer and Ctrl+End return to the newest message; PgUp/PgDn scroll the transcript; the hint reads Latest ↓ (end).

### Mouse

- Clicking a row that is not highlighted highlights it. Clicking the highlighted
  row activates it (same as Enter). Action-looking rows (`+ New session`)
  activate on the first click. Choosers that the earlier sections define as
  "Enter/click commits" (model and provider choosers) keep committing on one
  click.
- Clicking a switch glyph toggles it. Clicking an editable field opens its
  editor.
- The wheel scrolls every list and scroll region it is over. In a windowed list
  the wheel moves the window and does not activate or commit anything.
- Anything drawn as a control responds to a click. Rows that cannot be selected
  (queued sub-agents) are drawn as plain text, outside the list.

### Hints and footers

- The footer is built from the current submode: browsing, editing a field,
  chooser open, confirmation armed, list empty. It changes when the submode
  changes.
- A label names what the key does now. `Save (enter)` appears only when Enter
  saves. `Back (esc)` appears only when Esc goes back; use `Stop editing (esc)`,
  `Cancel (esc)`, `Discard (esc)` or `Quit (esc)` otherwise.
- Every key that works is shown, and every key shown works. Tips are held to the
  same standard as hints.
- Controls are listed once. Do not repeat a panel's controls in the footer.
- Row-dependent actions (Edit, Delete, Connect, Kill) are disabled or hidden
  when the list is empty or the row cannot take them.
- A hint is one row. It is built from short segments and drops segments by
  priority to fit the width; Esc and the mode switch are dropped last. It never
  wraps and is never cut mid-word.

### When edits save

- Settings toggles, cycles and choices persist on activation. Text persists on
  Enter. Esc drops only the unconfirmed text of the field being edited.
- Leaving a field with Tab or a click confirms it, exactly like Enter. Only Esc
  discards.
- The editor is seeded with the raw value. Placeholders (`—`, `Not set`) are
  never real text.
- Numeric fields accept digits only. An empty or invalid value keeps the
  previous value and says so; it never becomes 0 or 1 silently.
- Multi-field forms (provider, model, agent, MCP, remote host) save only through
  their Save action. Validation failures appear in the same place for key and
  click. A form with unsaved input states in its footer that Esc discards it.
- The composer draft is owned by the client while the user is typing. A snapshot
  that is an echo of something the client sent never overwrites newer local
  text. Only genuinely remote changes (recall, completion, paste marker, clear)
  replace the draft.
- Nothing blocks Esc. Interrupt is sent immediately and never waits behind a
  paste, a flush or any other queued request. No client wait on the daemon
  exceeds one second without visible feedback.

### Destructive actions

- One pattern: the first press arms and names the target in a warning line;
  Enter (or `y` where the screen already uses it) confirms; Esc or any
  navigation cancels. The footer switches to `Confirm (enter)` / `Cancel (esc)`
  while armed.
- This applies to stopping or deleting a session, killing a sub-agent, deleting
  an agent, MCP server or host, uninstalling, clearing notifications and
  clearing a text field.
- An armed target is cleared when the selection, tab or filter changes. Confirm
  acts only on the row that was armed and is still selected.
- Backspace never deletes an item. Removing an item from a list uses Delete or a
  named chord.
- Two buttons never do the same thing under different names.
- A destructive action that fails says so, and the message stays until the user
  dismisses it or acts again.

### Focus after an overlay closes

- Focus returns to what had it when the overlay opened: the composer with its
  draft, caret and selection, or the list row that was highlighted.
- A prompt that is hidden does not receive keys. The key branch and the render
  condition use the same test.
- Local prompt state (leave prompt, armed confirmation, dismissed popup) is
  cleared when the mode it belongs to goes away.
- Approval owns `y`, `n`, `a`, Esc and the highlighted button. Enter only
  commits a highlight the user has moved; the highlight starts on Deny. Scroll
  keys scroll the detail.
- State the user set by hand (an opened tool card, a scroll position, a folded
  node) survives re-renders, the move from live to history, and a resize.
- A resize below the minimum width covers the screen and keeps it mounted. The
  cover quits only on Ctrl+C or `q`.

### Loading, empty and error states

- Loading is never drawn as data. Until the first result arrives show `Loading
  …` (or `—` in value cells). Zeros and "nothing recorded" appear only after a
  successful result.
- Empty has three different texts: nothing exists yet (say how to create one),
  nothing matches the filter (name the filter), and still loading.
- A failed load shows the error in place of the data, with a retry control.
- Background polling is silent once a result exists. `Refreshing…` is for the
  first load and for a refresh the user asked for.
- Errors and validation messages are visible on the screen where the action
  happened, including full-screen menus and the sub-agent viewer. They live in a
  reserved row or an overlay, never as inserted rows that move the content.
- Error notices stay long enough to read: at least six seconds, scaled by
  length, paused while hovered. Info notices keep the short countdown.
- A message the daemon writes to `status` must be drawn by whichever screen is
  in front.

### Spinners and timers

- A spinner runs only while the thing it stands for is live: the call is in
  `pending_tool_calls`, the row is working, the request is in flight. A call
  with no result and no live turn shows a static `interrupted` mark.
- No interval runs for a glyph that is not on screen. Put the timer in the
  smallest component that draws the glyph.
- State that changes once a second is stored in whole seconds. Skip the store
  update when a poll returns unchanged data.
- Settling a stream changes glyphs, not layout. Reserve the final footprint
  (code frame rows, card height) while streaming.
- The first painted frame is already inside its bounds: seed widths and window
  sizes from the known content size (terminal minus root padding), then correct
  on the `frame` event.

### Narrow and short terminals (50 columns, 18 rows)

- Width is measured, not derived. Use the laid-out width from the `frame` event,
  or `terminal width − 4` for the root padding, minus the component's own
  chrome. Screens inside the root never add their own outer horizontal padding.
- A list row is one line: `height={1}`, `flexShrink={0}`, `wrapMode="none"`,
  with an ellipsis as the last visible cell.
- Truncate from the side that carries less identity: paths lose their head
  (`…/dir/file.rs`), titles lose their tail, and the label always keeps a
  minimum share before the aside is shortened.
- Badges and switches reserve their width at the right edge. Long text never
  pushes status, time or a switch off-screen.
- Header rows are one line. When left and right text do not fit, shorten by
  priority instead of wrapping; keep a one-column gap.
- Every clipped list shows that more exists: a range line, a rail, or a position
  in the border. This costs no content row when three or fewer rows fit.
- A fixed-height overlay never squeezes its neighbour below three rows. When the
  room is not there, shrink the overlay to its content or hide the neighbour
  completely; never draw a half box.
- Chrome that grows (queued follow-ups, link lists, notices) has a height cap
  and a `+N more` marker. The primary content keeps a guaranteed minimum.
- User-typed text is shown as typed. Do not run Markdown over the user's own
  message.
- Titles that do not fit are shortened with an ellipsis, never dropped.

### Verification

- Every fix ships with a `testRender` regression at the size where it broke,
  asserting on captured frames or sent requests. Run the four sizes (50×24,
  80×18, 100×40, 160×45) for layout changes, inside a wrapper with the root's
  two-column padding.
- Key-routing tests press the key and assert the exact request list, including
  that nothing is sent when nothing should be.

### Open product decisions (not changed by this rulebook)

- Double Esc clears a non-empty chat draft and the room draft. It stays, but
  must be announced after the first Esc and listed in the tips.
- Provider and model forms discard on Esc without a prompt (the settings rule
  forbids screen-level save prompts). The footer must say `Discard (esc)`.
- The suspended screen keeps `Exit (esc)`, because the button is labelled that
  way.

## /ultra (dev-gated until the release flip; added beside `/security`, which is unchanged)

Design and engine notes are in `docs/ARCH_ULTRA.md`. Until the release flip PR, everything below
exists only when the coding daemon runs with `KOMA_ULTRA_DEV=1`. Without it `/ultra` is an
ordinary unknown command, and `/security` behaves exactly as before. Do not edit the `/security`
notes above for `/ultra` work.

- Presets are `casual` (layout `chat`), `ultracode` (layout `swarm`) and `security`. The layout
  comes from `hello.layout`, never from a client constant. Do not derive room ids in the client:
  the coding snapshot field `ultra` (`{preset, room}`) says which room a chat remembers, and
  `ultra_presets` carries the picker rows (including "you added" counts and `available`).
- The first `/ultra` in a chat shows the picker inside `RoomScreen` before the open effect (hook
  order matters, see `session-lifecycle.test.tsx`). Esc leaves nothing behind. A remote transport
  refuses `/ultra`.
- Vocabulary (people, tips, empty copy, ink, browse prefixes, the command list) comes from
  `hello.lineup[]` and the manifest `commands`, keyed by `hello.preset`.
- Confirm keys: every question that deletes or changes something has No as its default. Enter
  and Esc mean No, `y` means Yes. This covers the `/preset` wipe, saves from `/minion` and
  `/model`, `/budget` edits and Land.
- Layout: casual is the chat (about 70%) beside an agents box over a six-row changes box;
  ultracode is the chat (about 55%), the agents box and the goal box, with a six-row latest
  changes box under the two (`room-agents.ts`, `room-chat.tsx`, `room-swarm.tsx`). Bots are
  pinned, only the coders scroll, spend sits in the box. Below 100x24 one line says to widen
  the terminal: there is no collapsed layout. The changes rows are read from the transcript's
  finished write/edit/delete calls, so the daemon sends nothing extra. A write counts its
  content lines as added, an edit counts new and old lines, and a delete shows "deleted" with no
  numbers. Only the capped transcript is seen.
- `/tasks` (ultracode only, `room-tasks.ts(x)`) replaces `/plan` and `/queue`: list, a task's
  menu filtered by state, diff and why reads, and default-No confirms for drop and retry. It
  drops its reads (`onClear`) when it closes; `/land` shows the dry run above its confirm.
- User-only frames (`HoldTask`, `ResumeTask`, `HoldGoal`, `ResumeGoal`, `DropTask`, `DropGoal`,
  `RetryTask`, `TaskDiff`, `TaskWhy`, `LandDryRun`) are sent only by this TUI, through the
  `room-link.ts` senders of the same names (`landDryRun`, `holdTask`, `dropTask`, `retryTask`,
  `taskDiff`, `taskWhy`, ...). Drop sends the fixed reason "dropped by the user from /tasks".
  Retry is the only action with a note. Engine rules are in `docs/ARCH_ULTRA.md` §7.6.
- Memory: the boxes are plain text rows, the agents and goal boxes mount only the rows that
  fit, and full views (`/lane`, `/tasks`) mount only while open. Keep `NODE_ENV=production`
  and the steady footprint (`memoryFootprint`).
- The web GUI is read-only: an `Ultra · <preset>` chip and the reply "/ultra opens in the
  terminal (koma)." appear only when the snapshot carries `ultra`.

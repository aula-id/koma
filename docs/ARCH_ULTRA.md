# /ultra architecture

Status: describes the shipped `/ultra` code. `/ultra` is available to everyone. The security preset is described in [ARCH_SECURITY.md](ARCH_SECURITY.md). The standalone `/security` command and its secure room are gone: security work lives in the `security` preset, and an old secure room left on disk is not read or moved.

Section 7.5 (test gate, merge queue, conflicts, finish, land) and section 7.6 (`/tasks`) were checked against the code at M15. Where the code and the design differ, the code is right. Check them again before R.

## 1. What it is

`/ultra` opens a room: a team of model lanes beside the user's coding chat, run by a separate room daemon. The room engine (coordinator, actor, shelf, clerk rhythm) is generic. A **preset** chooses the team and the rules.

| Preset | Layout | Workflow | What it is |
|---|---|---|---|
| `casual` | `chat` | `casual` | a small dev team working in the user's own folder |
| `ultracode` | `swarm` | `ultracode` | a coder swarm: plan, parallel git worktrees, review, test, merge queue |
| `security` | `security` | `security` | the red/blue room, behaviour unchanged |

The ids are compiled in (`room/ultra/entry.rs`, `PRESET_IDS`). `casual` is the default.

## 2. Entry

- `/ultra` is always on. It parses to `Command::Ultra`, `ultra` and `ultra_presets` are filled in snapshots, and `koma ultra ...` and its help are available. The room daemon trusts its spawner.
- A chat remembers its room in `<chat>/ultra.toml` (`UltraMark{preset, room, since, wiping?, next?}`), written under `<chat>/ultra.lock`. One room per parent chat.
- The coding daemon projects the mark as the session snapshot field `ultra`, and the picker rows as the global field `ultra_presets`. Clients (the web chip, the terminal) key off these fields.
- The spawner passes `--kind ultra --preset <p>` and `KOMA_ROOM_PARENT`. The room's session id is `uuid5("ultra:<preset>:<parent>")`.

## 3. Preset engine

A preset is an embedded asset directory `src-misc/ultra/presets/<id>/` holding `preset.toml`, `avatars.toml`, `roles/` and `prompts/`. The manifest is parsed and validated at load (`registry/preset.rs`); a mistake is fatal because the file is embedded.

- `workflow` names a compiled `PresetPolicy` in `room/policy/mod.rs` (`POLICIES`, `WORKFLOW_IDS`). Data selects among code and never defines it. An unknown workflow is a hard error.
- `role.toml` and `avatars.toml` may carry a one-line `focus` (at most 120 characters); a user minion's `focus` lives in `minions.toml` (rule L15; an older store without it loads, a store with it does not load in an older binary). `Registry::focus_of` gives the effective focus: the lane's own, else a user lane's brief's first non-empty line, else none (`registry/roster.rs`).
- `lineup`, `singles` and `[[extend]]` define the built-in members and the prefixes under which a user may add lanes (`coder-`, `red-`, `blue-`). There is no count cap and no brief size cap.
- `[routing]` maps a kind of assignment to the roles that may take it, and `[messages]` holds the refusal wording for each kind.
- `[limits]` holds the concurrency defaults (`max_live_lanes`, `max_parallel_code`, review and conflict rounds). It holds no spend limits.
- `ready = false` makes the picker show a preset as unavailable. `ultracode` is `ready = true`: M12 finished its engine.
- `commands` lists the in-room slash commands the preset offers.

### 3.1 `PresetPolicy`

The trait in `room/policy/mod.rs` has the hooks that differ between presets: the kinds of assignment, who may take them, goal and batch checks, `check_item`, finishing (`assert_finishable`), dispatch, the clerk audit, the declared checklist slots, the host git mode, and the swarm hooks (`put_plan`, `git_done`, `recover`, `lane_root`, `confines_writes`). `SecurityPolicy` holds the old hard-wired coordinator rules verbatim so its behaviour does not change. `CasualPolicy` and `UltracodePolicy` are the new ones.

Casual has two kinds, `code` and `investigation`, both taken by coders. A goal finishes when it has at least one assignment and every live one has passed. There is no confirmation queue, probe or review. With `max_parallel_code > 1`, each code assignment owns disjoint paths (`policy/paths.rs`) and a write outside them is refused.

## 4. The store

The user's team for a preset lives outside any project, under `<data>/ultra/`:

```
<data>/ultra/
  presets/<preset>/models.toml     lane model choices
  presets/<preset>/minions.toml    user-added minions
  budget.toml                      limits and concurrency, for every preset
  store.lock                       advisory lock, locked and never read or written
```

`room/ultra/preset_store.rs` is the only writer. A write takes the OS lock on `store.lock`, re-reads the target and compares its sha256 with the revision the user's decision was based on, applies and validates strictly, writes a temp file beside the target and renames it over it. Readers never lock. `room/ultra/layer.rs` reads leniently: a bad entry is skipped with a warning, and a file that cannot be read keeps the last good registry, so a hand-edited file never empties a room. `UserSource` is the live poll, so a save in one room reaches other rooms and projects.

`proposer.rs` carries the chief's `propose_minion` and `propose_model`, and the read-only `list_models`, `list_minions` (rows carry the effective `focus`) and `read_minion_brief` (a lane's full brief, or a built-in lane's role focus). These are compiled tools offered only to the chief of a room with a proposer, so non-chief lanes are refused. The chief also gets a "Your team" block (`Registry::roster_block`: lane id, kind, focus; at most 40 rows and 4 KB, then `+N more, see list_minions`; user text fenced). It is injected into the chief's user turn when its hash changes or the transcript is empty (`maybe_start_chief`), not written into the system prompt, so a team edit does not invalidate the cached prefix. A proposal is only a question: the one place that writes is the user's Decide on the room socket, and its default is No.

## 5. Admission and budgets

Defined lanes are unlimited. Running work lanes are bounded, by a queue and never a refusal (`room/actor/admission.rs`, `AdmissionQueue`). A request is admitted when running work lanes are below `live_lanes`, and, for `code`, running code lanes are below `parallel_code`. The clerk is exempt and chat lanes are not counted. Review and test requests outrank new code. In ultracode one live slot stays reserved for review and test.

A waiting request is a state: `assignment_lane` is inserted only on admission, `Observation::queued` keeps the reconciler from reading a missing lane as an ended one, and queued avatars count as busy so nothing is dispatched twice. The queue is in memory and is rebuilt through the resume path after a restart. Admission re-checks the target slot and the spend limits when a request is admitted.

The actor publishes an `AdmissionView` (the limits, what runs, and a `Wait` for every queued assignment) to a shared gauge on the coordinator after every admission pass and status frame. The chief's `group_status` reads it, so it says at this moment why an assignment waits (`waiting`, `waiting_why`, a `limits` block, and a `note` on queued ultracode tasks); it never asks the actor. `Wait::Reserved` is the live slot kept for review and test. The status frame carries the same limits to the terminal (`coding 1/1 · live 2/3`) and every waiting lane row names its wait in full.

Defaults come from the manifest (`max_live_lanes`: casual 3, ultracode 5, security 16; `max_parallel_code`: casual 1, ultracode 3). `/budget` can tune `live_lanes` within 1-16 (`LIVE_LANES_CEILING`) and `parallel_code` within 1-`live_lanes`.

`room/ultra/budget.rs` owns `<data>/ultra/budget.toml`. Nothing in it has a default: an absent file, table or key means no spend limit. Edits go through the same store lock and revision check, are checked on every edit set and again at commit, and apply only after the user's yes on a proposal whose default is No. Soft limits warn and pause new code; hard limits stop new lanes. The chief is never blocked by a limit.

## 6. Checklist and the hard check

A preset may declare checklist slots (`[[checklist]]` in the manifest, stored in `ultra_checklist` in `room.sqlite`). Only ultracode declares checklist slots: `target_branch` (hard) holds the goal's branch and `test_command` (soft). Casual and security declare none, so nothing is stored or refused there. Only the user's yes on the goal overlay (or `/target`, which opens the same overlay) fills the hard slot; no model tool does. An empty slot is normal: it means no goal.

Only the handlers for a user frame write a hard slot; no model tool does (`policy/target.rs`). The slot is read at the moment of action and never cached. With no goal, the team machinery (coders, `put_plan`, worktrees, the merge queue, land) is refused in six places, so a prompt that ignores its instructions still cannot start team work. The chief's own read, edit and run tools are never gated: with no goal it is a normal coding agent. Once a goal has coders started the gate is locked until land or drop; the chief can clear it only when idle.

1. Coordinator `delegate`, before the replay branch and any policy check. `investigation` passes.
2. `put_plan` (ultracode).
3. The stepper and dispatch, in the same transaction that would insert a journal row, so a refusal leaves no orphan `intent`.
4. Admission, when a possibly queued request is admitted.
5. `apply_effects`, as defence in depth.
6. The router, per tool call: every non-chief lane is read-only while the slot is empty.

The room reads git through the shared read-only runner `crate::gitx`. The coders, reviewer and tester never get git; the chief gets plain git only while no goal has work in flight.

**No goal and goal.** With no goal the chief is a normal coding agent. `propose_goal` fills a scope and branch overlay and only the user's y sets it; `propose_land` (when every task is integrated or dropped) opens the same land overlay as `/land` with the chief's summary above the rows, No highlighted; it lands nothing, and a No leaves the chief a note without waking it. `propose_git_init` only proposes and only the user's y runs it. The next goal's y cleans up the last one (worktrees, ultra branches, tasks, team context and shelf). The chief prompt gets `chief_no_goal.md` or `chief_goal.md` appended by goal state.

## 7. Ultracode

`UltracodePolicy` (`policy/ultracode/mod.rs`) and the engine in `room/ultra/`.

State lives in `room.sqlite` (`room/ultra/store.rs`): `ultra_tasks` (the plan and each task's phase), `ultra_votes` (review verdicts per round), `ultra_merge_queue` (created, used by M12), `ultra_git_ops` (the write-ahead journal) and `ultra_meta` (per repo: base commit, integration head, test command, landed) and a repo column on tasks, queue and journal rows.

Task phases: `queued`, `coding`, `review`, `rework`, `review_passed`, `testing`, `merge_ready`, `merging`, `conflict`, `integrated`, `dropped`, `blocked`. A coder holds its worktree in every phase except `queued`, `merge_ready`, `integrated` and `dropped`.

### 7.1 Plan

The chief calls `put_plan` (`ultra/plan.rs`). Everything is validated before anything is written, and the goal gate is the first check (no confirmed goal: refused, and the chief is told to `propose_goal`). Each task must sit in exactly one repo in scope. A plan is any number of tasks, each with a spec, `owned_paths` and `depends_on` (acyclic). A task may carry an optional `prefer` (a coder avatar id): put_plan rejects the call when it is not a coder lane of the room, naming the valid ids. It is kept in meta `prefer:<task>`. The stepper (`fan_out`) gives a task to its preferred coder when that coder is free; when it is busy the task waits (meta `prefer_wait:<task>`, counted in stepper passes in which another coder is idle) up to `PREFER_WAIT_ROUNDS` (120), then any free coder takes it, and the wait does not hold up other tasks. The avoid rule of a retried task wins over `prefer`. `group_status` shows `prefer`. Overlap between concurrent tasks is a warning. Recording a plan freezes each repo's base commit, creates `ultra/<room8>/integration` in every repo in scope through the journal and opens the goal. ClaudeAI (Plan) is never used in a room: a Plan route is refused when it is chosen and again at lane start.

### 7.2 The stepper

`ultra/stepper.rs` is a deterministic pass inside the reconcile transaction that emits Effects only. Per pass: a coder's finished run becomes a `CommitLane` op; a committed task is reviewed by someone who is not its author, and a rejection (or the daemon's ownership check) sends it back for rework; queued tasks whose dependencies are integrated go to idle coders, up to `max_parallel_code`, through a `PrepareLane` op.

### 7.3 Daemon-owned git

`room/git/` runs every git operation. The coders, reviewer and tester never get git (`NO_GIT` stays in force for their bash, background jobs and `git_operator`); the chief runs plain git only while no goal has work in flight. Ops (`GitKind`) are `CreateBranch`, `PrepareLane`, `CommitLane`, `SyncIntWorktree`, `RemoveWorktree`, `DeleteBranch`; M12 adds `BuildCandidate`, `RunTests` (not a git op, so it runs without the repo lock), `FastForward`, `StartConflict`, `CommitConflict` and `Land`. `ReleaseLane` frees a lane's worktree and task branch once the task integrates or is dropped.

- One op at a time per room, under the per-repo cross-process lock `<git-common-dir>/koma-ultra.lock` (`git/lock.rs`).
- Each op is written to the journal (`ultra_git_ops`, `state = intent`) in the same transaction that emits its Effect (`git/journal.rs`). The actor runs it off the transaction and posts `GitDone`, which `ultra/apply.rs` records while advancing the task in one transaction.
- `ultra/recover.rs` runs before the first reconcile tick. It resolves each `intent` row idempotently against the repository (done, or emitted again), prunes worktrees and recreates a missing one from its branch, reports unknown `ultra-<room8>-*` worktrees without deleting them, and resumes a `coding` task whose lane is not running.
- Branches live under `ultra/<room8>/...`; worktrees are named `ultra-<room8>-<alias>` and are created lazily and kept for the room's life. Nothing touches the user's checked-out branch until Land.

### 7.4 Review

A `code-reviewer` who is not the author gets a read-only `review` assignment rooted at the author's worktree, with an adversarial prompt. A reject sends the task to `rework` and increments the round; past `max_review_rounds` the task is `blocked` and the chief wakes.

### 7.5 Test gate, merge queue, conflicts, finish, land (M12, checked at M15)

- **Candidate.** A task that passed review waits in `review_passed`. One task at a time holds the test lease (`testing`), first in first out. `BuildCandidate` merges the task branch with `--no-ff` onto the integration head, in the one detached test worktree. A conflict there aborts the merge cleanly and sends the task to `conflict`.
- **Tests.** `RunTests` runs the test command with a timeout (`timeout_s`). The command is the plan's `test_command` (the soft checklist slot) or one detected from each repo's marker files. A failed or timed-out run sends the task back to its coder. With no command at all, nothing runs and the finish rule says so.
- **Tester.** The `code-tester` gives a verdict and may add tests. Its tests are committed in the author's still-held worktree, and the candidate is built and tested again. Each infrastructure step (build, test run, commit) gets two tries; the tester gets three runs without a report.
- **Merge queue.** `merge_ready` tasks wait in one serial FIFO queue, one item at a time. The integration ref moves by compare-and-swap, and only for a candidate tested on the head it is about to move. If the head has moved, the task goes back to `review_passed`, is rebuilt and retested. Only a commit that was tested as merged integrates.
- **Conflicts.** `StartConflict` merges the integration head into the author's branch and leaves the markers in the author's worktree. The author resolves them. `CommitConflict` checks the markers are gone and commits the resolution. Past `max_conflict_rounds` (3 in ultracode) the task is `blocked`.
- **Limits.** Past `max_review_rounds` (2 in ultracode) a task is `blocked`. The limits come from the manifest `[limits]`.
- **Finish rule.** The `group_finish` tool runs the ultracode `assert_finishable` (`policy/ultracode/mod.rs`). It needs, in this order: every task `integrated` or `dropped` (a dropped task has a reason), at least one task `integrated`, an empty merge queue with no git op in flight, a passing latest test run on the current integration head (with `final_full_test`), no lane worktree with uncommitted work (a dropped task's worktree is not checked), and the clerk's open flags acknowledged. A held task never counts as finished.
- **Land.** `/land` first opens a dry run (`LandDryRun`, `ultra/land.rs::dry_run`). It lists every repo in scope with a tick or cross (clean tree, fresh tests, fast-forward possible, branch not checked out elsewhere), the tasks, commits, lines and files, and the unfinished tasks. Any cross means no Yes button and nothing lands. It ends in "would land" or "would refuse: <reason>"; with no confirmed goal it refuses with "no goal".
  The confirm defaults to No. A yes sends `Land` with the single-use token the dry run issued.
  The real land is two checks in order. `land::start` refuses on the room's own state: already landed, nothing integrated, unfinished tasks, a git op or the queue still busy, no confirmed goal, or a goal that is not a branch. Then `merge::land_blocker` checks git: the integration branch exists, the default branch has its own confirm, the primary tree is clean, the target is an ancestor of the integration branch, and the target is not checked out in another worktree.
  `merge::land` then moves the goal's branch. One yes fast-forwards every repo in one journaled op. A goal branch that does not exist is created from each repo's base commit (the only time the land writes a new branch). A checked-out target moves with `merge --ff-only`; any other target moves with a compare-and-swap `update-ref`. Nothing is pushed.
  The dry run and the real land both call `merge::land_blocker`, and a test checks that they agree.
  Land does not itself require a fresh test run. The dry run reports whether one covers the head; the finish rule is what requires it.

### 7.6 `/tasks`: user-only inputs and reads

`/tasks` is the user's dashboard for the swarm (`ultra/user.rs`, `actor/user.rs`). Its frames are `RoomClient` frames only: `HoldTask`, `ResumeTask`, `HoldGoal`, `ResumeGoal`, `DropTask`, `DropGoal`, `RetryTask`, `TaskDiff`, `TaskWhy` and `LandDryRun`. No model tool maps to them, and a test pins both facts. `ResumeTask` is routed in `daemon/serve.rs` as `HoldTask{on: false}`.

- **Hold.** A hold is its own reason, stored in `ultra_meta` as `hold:goal` or `hold:task:<id>`. A budget pause and a user hold never clear each other, and resuming never clears a budget pause. A held task gets no fan-out, no `StartLane`, no gate step, no grant and no merge-queue turn. A running lane gets `LaneInput::Pause` and stops at its turn boundary. The chief stays live. The snapshot carries `held`, `goal_held` and `counts.held`, and a lane shows "held".
- **Drop.** The reason is recorded as the user's own, so it skips the chief's reason-length rule. A task in `testing` or `merging` is refused until it settles. A dropped task's dependents are dropped or blocked, and the reply names them. Its queue entry is removed. The cleanup is a `cleanup:<task>` row: once the lane is idle, the stepper turns it into a journaled `ReleaseLane` op (`drop:<task>:<n>`, up to three tries). `DropGoal` keeps the integrated tasks, so `/land` still works. The chief is woken once with "user dropped tN" and a note not to re-add it silently.
- **Retry.** Only a `blocked` or `conflict` task can be retried. Any other phase is refused by name. A retry resets the review and conflict rounds, and retires the old attempt: its op ids and dispatch keys are renamed and its votes are cleared. The user's note is appended to the spec as `[user note] ...` (`NOTE_MARK`), and `same_plan` ignores that note. The task gets `avoid:<task>`, so another coder is preferred. The reply reports `commits_lost`.
- **Diff.** `TaskDiff{task, round?}` returns the frozen diff, capped at 128 KiB, with the owner, branch, head, lines, files and any edits outside the owned paths. If the shelf note is missing or says "diff too large", it reads git instead.
- **Why.** `TaskWhy{task}` returns a timeline capped at 200 events: reviews with verdict and must-fix, test results with a failing excerpt, conflict rounds, and the cause of a drop or block.
- Neither read appears in status frames. They are sent only when asked.

### 7.7 Several repos (M16)

A room may open in a folder that is not a repo. Repos below it are found up to 3 levels deep (skipping `node_modules`, `target`, `dist`, `build`, `vendor` and anything inside a found repo). A goal has a scope (a set of repos) and one branch name for all of them; only the user's yes fills the slot. Each repo in scope has its own integration branch, test lease, merge queue and worktrees. `/land` is all-or-nothing: every touched repo is checked first (clean tree, fresh tests, fast-forward possible), one failing repo stops all, and a single journaled op moves every repo, so a crash between two fast-forwards finishes the rest once on restart. Nothing is cleaned when a goal ends; starting the next goal lists and does the cleanup after one yes. The end-to-end tests are in `room/ultra/multi_repo_e2e_tests.rs`, and `--daemon-selftest` for ultracode also runs a two-repo pass.

## 8a. A lane whose model cannot be used

A lane never runs on the free model (`koma/apple`) without the user's say-so. Two things hold it:

- Before a call, the lane's connection and model are checked against the config (provider removed, model removed, no key, not signed in).
- After a call, a provider reply of 401, 403 or an unknown model (404 naming the model) is treated the same way, as `key_rejected`. An expired or revoked key passes the first check and fails here.

A held lane sends nothing. The terminal asks: Enter picks another model (a guided walk over the held lanes), `y` then Enter keeps the free model for this room session only, Esc asks later. A skipped lane stays held and is asked about again after a while. A keep covers only the lanes the prompt showed (`fallback_ack` carries them as `lanes`). A client that never sends `fallback_ready`, such as the SDK or `koma room attach`, cannot answer, so the lane stops with an error that says nothing was sent to the free model. There is no programmatic opt-in to the free model.

## 8. Wipe

`/clear` deletes the current room and is truly destructive: unmerged ultracode work is destroyed and no backup or recovery ref is kept. The confirm says so and its default is No.

1. `WipePreview` returns a summary (running lanes, unmerged tasks, changed files, integration commits ahead, shelf items) and a token that expires after 60 s and cannot be replayed. `Wipe{token}` runs it.
2. The room daemon writes `wiping` and `next` into `<chat>/ultra.toml` (in the parent dir, so a partial delete cannot remove it), stops admission, ends all lanes and the clerk, drains the git queue and, for ultracode and under the cross-process lock, removes its `ultra-<room8>-*` worktrees and `ultra/<room8>/*` branches. It replies `WipeDone` and exits, because it cannot delete its own open session directory.
3. The coding daemon (`RetireUltra`, shared with `koma ultra retire` and SDK `room.retire`) waits for the room's lock owner to exit, deletes the room's session directory and registry row, then updates `ultra.toml` and clears `wiping` last.
4. A crash leaves `wiping` set. The next `/ultra` for the chat finishes the wipe before opening anything.

The global store (`<data>/ultra/`) is never touched by a wipe. Security and casual rooms skip the git steps.

## 9. Clients

- **Terminal.** `src-term` draws the layout the manifest names. Only wide terminals get a room: below 100x24 one line asks for a wider window, and there is no collapsed layout.
  - `chat` (casual): the chat (about 70%) beside an agents box over a six-row changes box.
  - `swarm` (ultracode): the chat (about 55%), an agents box and a goal box, with a six-row latest-changes box under the two.
  - `security`: unchanged.
  
  The agents box pins the four bots (chief, clerk, reviewer, tester) and scrolls only the coders. Each row shows spend. The changes rows come from the transcript's finished write, edit and delete calls, so the daemon sends nothing extra. `/tasks` (ultracode only) is the dashboard in section 7.6. See src-term/AGENTS.md ("/ultra").
- **Web GUI.** Read-only. A chat whose snapshot has `ultra` shows an `Ultra · <preset>` chip, and `/ultra` typed in the composer replies "/ultra opens in the terminal (koma)." The coding daemon projects the preset through the shadow runtime into the GUI `Snapshot` envelope field `ultra`.
- **Help and docs.** Help entry `tui-ultra` and the src-docs `/ultra` pages are linked.

## 10. Where the code is

| Area | Path |
|---|---|
| Entry, remembered preset | `src-agent/src/room/ultra/entry.rs` |
| Store, layers, budget, proposer | `src-agent/src/room/ultra/{preset_store,layer,budget,proposer}.rs` |
| Policies | `src-agent/src/room/policy/` |
| Checklist and goal gate | `src-agent/src/room/policy/{checklist,target,paths}.rs` |
| Admission | `src-agent/src/room/actor/admission.rs` |
| Ultracode engine | `src-agent/src/room/ultra/{plan,stepper,apply,recover,store}.rs` |
| Test gate, merge queue, conflicts | `src-agent/src/room/ultra/{gate,swarm}.rs` |
| Land and its dry run | `src-agent/src/room/ultra/land.rs`, `src-agent/src/room/git/merge.rs` |
| `/tasks` inputs and reads | `src-agent/src/room/ultra/{user,user_tests}.rs`, `src-agent/src/room/actor/user.rs` |
| Daemon-owned git | `src-agent/src/room/git/` |
| Terminal layouts and `/tasks` | `src-term/src/room-{agents,chat,swarm,tasks}.ts(x)`, `src-term/src/room-link.ts` |
| Preset assets | `src-misc/ultra/presets/<id>/` |

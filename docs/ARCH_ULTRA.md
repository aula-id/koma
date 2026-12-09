# /ultra architecture

Status: describes the code on the `/ultra` work branch. `/ultra` is hidden behind `KOMA_ULTRA_DEV=1` in the coding daemon's environment until the release flip (milestone R). The live `/security` room is unchanged and is described in [ARCH_SECURITY.md](ARCH_SECURITY.md). This file is not linked from ARCHITECTURE.md until R.

The ultracode sections that cover the test gate, the merge queue and landing (marked **M12**) describe the design (`§8.2` steps 5-6, `§8.5`-`§8.7`). Re-verify them against the code once M12 lands and before R.

## 1. What it is

`/ultra` opens a room: a team of model lanes beside the user's coding chat, run by a separate room daemon. The room engine (coordinator, actor, shelf, clerk rhythm) is generic. A **preset** chooses the team and the rules.

| Preset | Layout | Workflow | What it is |
|---|---|---|---|
| `casual` | `chat` | `casual` | a small dev team working in the user's own folder |
| `ultracode` | `swarm` | `ultracode` | a coder swarm: plan, parallel git worktrees, review, test, merge queue |
| `security` | `security` | `security` | the red/blue room, behaviour unchanged |

The ids are compiled in (`room/ultra/entry.rs`, `PRESET_IDS`). `casual` is the default.

## 2. Gate and entry

- `ultra::entry::dev_gate()` reads `KOMA_ULTRA_DEV` once per process. It decides whether `/ultra` parses to `Command::Ultra` (otherwise an ordinary unknown command with no hint), whether `ultra` and `ultra_presets` are filled in snapshots, and whether `koma ultra ...` and its help are available. The room daemon trusts its spawner and needs no gate.
- A chat remembers its room in `<chat>/ultra.toml` (`UltraMark{preset, room, since, wiping?, next?}`), written under `<chat>/ultra.lock`. One room per parent chat.
- The coding daemon projects the mark as the session snapshot field `ultra`, and the picker rows as the global field `ultra_presets`. Both are absent from the wire without the gate. Clients (the web chip, the terminal) key off these fields.
- The spawner passes `--kind ultra --preset <p>` and `KOMA_ROOM_PARENT`. The room's session id is `uuid5("ultra:<preset>:<parent>")`.

## 3. Preset engine

A preset is an embedded asset directory `src-misc/ultra/presets/<id>/` holding `preset.toml`, `avatars.toml`, `roles/` and `prompts/`. The manifest is parsed and validated at load (`registry/preset.rs`); a mistake is fatal because the file is embedded.

- `workflow` names a compiled `PresetPolicy` in `room/policy/mod.rs` (`POLICIES`, `WORKFLOW_IDS`). Data selects among code and never defines it. An unknown workflow is a hard error.
- `lineup`, `singles` and `[[extend]]` define the built-in members and the prefixes under which a user may add lanes (`coder-`, `red-`, `blue-`). There is no count cap and no brief size cap.
- `[routing]` maps a kind of assignment to the roles that may take it, and `[messages]` holds the refusal wording for each kind.
- `[limits]` holds the concurrency defaults (`max_live_lanes`, `max_parallel_code`, review and conflict rounds). It holds no spend limits.
- `ready = false` makes the picker show a preset as unavailable. `ultracode` is `ready = false` until M12.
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
  migrations.toml                  ledger of the one-time template migration
```

`room/ultra/preset_store.rs` is the only writer. A write takes the OS lock on `store.lock`, re-reads the target and compares its sha256 with the revision the user's decision was based on, applies and validates strictly, writes a temp file beside the target and renames it over it. Readers never lock. `room/ultra/layer.rs` reads leniently: a bad entry is skipped with a warning, and a file that cannot be read keeps the last good registry, so a hand-edited file never empties a room. `UserSource` is the live poll, so a save in one room reaches other rooms and projects.

`proposer.rs` carries the chief's `propose_minion` and `propose_model`. A proposal is only a question: the one place that writes is the user's Decide on the room socket, and its default is No.

`migrate.rs` moves the old `<data>/room` template into the security preset once, classifying every entry and recording the result in `migrations.toml`. Under the dev gate it copies; the release renames. `legacy.rs` moves a legacy secure room into `Ultra · Security` with idempotent, ordered steps. Its activation is wired in R.

## 5. Admission and budgets

Defined lanes are unlimited. Running work lanes are bounded, by a queue and never a refusal (`room/actor/admission.rs`, `AdmissionQueue`). A request is admitted when running work lanes are below `live_lanes`, and, for `code`, running code lanes are below `parallel_code`. The clerk is exempt and chat lanes are not counted. Review and test requests outrank new code. In ultracode one live slot stays reserved for review and test.

A waiting request is a state: `assignment_lane` is inserted only on admission, `Observation::queued` keeps the reconciler from reading a missing lane as an ended one, and queued avatars count as busy so nothing is dispatched twice. The queue is in memory and is rebuilt through the resume path after a restart. Admission re-checks the target slot and the spend limits when a request is admitted.

Defaults come from the manifest (`max_live_lanes`: casual 3, ultracode 5, security 16; `max_parallel_code`: casual 1, ultracode 3). `/budget` can tune `live_lanes` within 1-16 (`LIVE_LANES_CEILING`) and `parallel_code` within 1-`live_lanes`.

`room/ultra/budget.rs` owns `<data>/ultra/budget.toml`. Nothing in it has a default: an absent file, table or key means no spend limit. Edits go through the same store lock and revision check, are checked on every edit set and again at commit, and apply only after the user's yes on a proposal whose default is No. Soft limits warn and pause new code; hard limits stop new lanes. The chief is never blocked by a limit.

## 6. Checklist and the hard check

A preset may declare checklist slots (`[[checklist]]` in the manifest, stored in `ultra_checklist` in `room.sqlite`). Casual and ultracode declare `target_branch` as a **hard** slot and `test_command` (ultracode) as soft. Security declares none, so the mechanism is inert there: no table, no rows, no refusal.

Only the handlers for a user frame (`SetTarget`, `ClearTarget`) write a hard slot; no model tool does (`policy/target.rs`). The slot is read at the moment of action and never cached. While it is empty, code-writing work is refused in six places, so a prompt that ignores its instructions still cannot write code:

1. Coordinator `delegate`, before the replay branch and any policy check. `investigation` passes.
2. `put_plan` (ultracode).
3. The stepper and dispatch, in the same transaction that would insert a journal row, so a refusal leaves no orphan `intent`.
4. Admission, when a possibly queued request is admitted.
5. `apply_effects`, as defence in depth.
6. The router, per tool call: every non-chief lane is read-only while the slot is empty.

Casual also compares the confirmed branch with the workspace's current branch at each `code` dispatch. A mismatch clears the slot and reopens the ask. The room reads git through the shared read-only runner `crate::gitx`; the models never get git.

## 7. Ultracode

`UltracodePolicy` (`policy/ultracode/mod.rs`) and the engine in `room/ultra/`.

State lives in `room.sqlite` (`room/ultra/store.rs`): `ultra_tasks` (the plan and each task's phase), `ultra_votes` (review verdicts per round), `ultra_merge_queue` (created, used by M12), `ultra_git_ops` (the write-ahead journal) and `ultra_meta` (the frozen base and repo).

Task phases: `queued`, `coding`, `review`, `rework`, `review_passed`, `testing`, `merge_ready`, `merging`, `conflict`, `integrated`, `dropped`, `blocked`. A coder holds its worktree in every phase except `queued`, `merge_ready`, `integrated` and `dropped`.

### 7.1 Plan

The chief calls `put_plan` (`ultra/plan.rs`). Everything is validated before anything is written, and the target-branch gate is the first check. A plan is any number of tasks, each with a spec, `owned_paths` and `depends_on` (acyclic). Overlap between concurrent tasks is a warning. Recording a plan freezes the base (the target tip), creates `ultra/<room8>/integration` through the journal and opens the goal. ClaudeAI (Plan) is never used in a room: a Plan route is refused when it is chosen and again at lane start.

### 7.2 The stepper

`ultra/stepper.rs` is a deterministic pass inside the reconcile transaction that emits Effects only. Per pass: a coder's finished run becomes a `CommitLane` op; a committed task is reviewed by someone who is not its author, and a rejection (or the daemon's ownership check) sends it back for rework; queued tasks whose dependencies are integrated go to idle coders, up to `max_parallel_code`, through a `PrepareLane` op.

### 7.3 Daemon-owned git

`room/git/` runs every git operation. The models never get git (`NO_GIT` stays in force for bash, background jobs and `git_operator`). Ops (`GitKind`) are `CreateBranch`, `PrepareLane`, `CommitLane`, `SyncIntWorktree`, `RemoveWorktree`, `DeleteBranch`; M12 adds the candidate build, fast-forward, tests and land.

- One op at a time per room, under the per-repo cross-process lock `<git-common-dir>/koma-ultra.lock` (`git/lock.rs`).
- Each op is written to the journal (`ultra_git_ops`, `state = intent`) in the same transaction that emits its Effect (`git/journal.rs`). The actor runs it off the transaction and posts `GitDone`, which `ultra/apply.rs` records while advancing the task in one transaction.
- `ultra/recover.rs` runs before the first reconcile tick. It resolves each `intent` row idempotently against the repository (done, or emitted again), prunes worktrees and recreates a missing one from its branch, reports unknown `ultra-<room8>-*` worktrees without deleting them, and resumes a `coding` task whose lane is not running.
- Branches live under `ultra/<room8>/...`; worktrees are named `ultra-<room8>-<alias>` and are created lazily and kept for the room's life. Nothing touches the user's checked-out branch until Land.

### 7.4 Review

A `code-reviewer` who is not the author gets a read-only `review` assignment rooted at the author's worktree, with an adversarial prompt. A reject sends the task to `rework` and increments the round; past `max_review_rounds` the task is `blocked` and the chief wakes.

### 7.5 Test gate, merge queue, land (M12, re-verify)

Per the design:

- **Candidate and test.** In a detached test worktree the daemon builds a candidate (integration head plus the task branch). Two independent checks must both pass: the daemon runs the plan's `test_command` (or a detected one) with a timeout, and the `code-tester` gives a verdict. One task is tested at a time per room; others wait in `review_passed`.
- **Merge queue.** A serial FIFO queue, one item at a time. If the candidate was tested on the current integration head the ref is fast-forwarded by compare-and-swap, otherwise it is rebuilt and retested. Only a commit that was tested as merged integrates.
- **Conflicts.** A conflicting candidate aborts cleanly, the task moves to `conflict`, and the author resolves it in its own worktree. Past `max_conflict_rounds` the task is `blocked`.
- **Finish rule.** `group_finish` needs every task `integrated` or `dropped` with a reason (at least one integrated), an empty merge queue, a green final test, clean worktrees and no running work lane.
- **Land.** A separate confirm whose default is No. It requires a clean primary tree and fast-forwards only, onto the checklist's `target_branch`; nothing is pushed.

## 8. Wipe

`/preset` to another preset deletes the current room and is truly destructive: unmerged ultracode work is destroyed and no backup or recovery ref is kept. The confirm says so and its default is No.

1. `WipePreview` returns a summary (running lanes, unmerged tasks, changed files, integration commits ahead, shelf items) and a token that expires after 60 s and cannot be replayed. `Wipe{token}` runs it.
2. The room daemon writes `wiping` and `next` into `<chat>/ultra.toml` (in the parent dir, so a partial delete cannot remove it), stops admission, ends all lanes and the clerk, drains the git queue and, for ultracode and under the cross-process lock, removes its `ultra-<room8>-*` worktrees and `ultra/<room8>/*` branches. It replies `WipeDone` and exits, because it cannot delete its own open session directory.
3. The coding daemon (`RetireUltra`, shared with `koma ultra retire` and SDK `room.retire`) waits for the room's lock owner to exit, deletes the room's session directory and registry row, then updates `ultra.toml` and clears `wiping` last.
4. A crash leaves `wiping` set. The next `/ultra` for the chat finishes the wipe before opening anything.

The global store (`<data>/ultra/`) is never touched by a wipe. Security and casual rooms skip the git steps.

## 9. Clients

- **Terminal.** `src-term` shows the layout the manifest names. See src-term/AGENTS.md ("/ultra").
- **Web GUI.** Read-only. A chat whose snapshot has `ultra` shows an `Ultra · <preset>` chip, and `/ultra` typed in the composer replies "/ultra opens in the terminal (koma)." The coding daemon projects the preset through the shadow runtime into the GUI `Snapshot` envelope field `ultra`.
- **Help and docs.** Help entry `tui-ultra` and the src-docs `/ultra` pages are unlinked until R.

## 10. Where the code is

| Area | Path |
|---|---|
| Entry, gate, remembered preset | `src-agent/src/room/ultra/entry.rs` |
| Store, layers, budget, proposer | `src-agent/src/room/ultra/{preset_store,layer,budget,proposer}.rs` |
| Policies | `src-agent/src/room/policy/` |
| Checklist and target | `src-agent/src/room/policy/{checklist,target,paths}.rs` |
| Admission | `src-agent/src/room/actor/admission.rs` |
| Ultracode engine | `src-agent/src/room/ultra/{plan,stepper,apply,recover,store}.rs` |
| Daemon-owned git | `src-agent/src/room/git/` |
| Preset assets | `src-misc/ultra/presets/<id>/` |

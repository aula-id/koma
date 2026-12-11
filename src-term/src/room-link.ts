import { createConnection, type Socket } from "node:net"
import { encodeFrame, FrameReader } from "./protocol.ts"
import { socketPath } from "./paths.ts"

/** Who a line is for: the user's own conversation, or the team at work. Older saved lines carry none. */
export type Audience = "user" | "team"
const audienceOf = (value: unknown): Audience | undefined => value === "user" || value === "team" ? value : undefined

export type RoomFrame =
  | ({ type: "hello"; kind: string } & Partial<HelloInfo>)
  | { type: "checklist"; slots: ChecklistSlot[] }
  | { type: "chief"; text: string }
  | { type: "lane"; avatar: string; text: string }
  | { type: "visible"; author: string; text: string; audience?: Audience }
  | { type: "part"; author: string; lane: string; part: LanePart; audience?: Audience }
  | { type: "status"; digest: string; timeline: string; shelf: string; trajectory: string; open: number; verified: number; returned: number; reports: number; lanes: LaneInfo[]; events: EventInfo[]; now_ms: number; spend?: SpendInfo; swarm?: SwarmStatus; limits?: AdmissionGauge; idle_more?: number }
  | { type: "budget"; view: BudgetView }
  | { type: "draft_check"; ok: boolean; errors: FieldError[]; alias?: string; id?: string }
  | { type: "models"; choices: ModelChoice[]; lanes: LaneRow[] }
  | { type: "notice"; text: string }
  | { type: "fallback"; lanes: FallbackLane[] }
  | ({ type: "proposal" } & Proposal)
  | { type: "proposal_closed"; id: string; outcome: string }
  | ({ type: "minions" } & MinionsPage)
  | ({ type: "minion" } & MinionBrief)
  | { type: "pasted"; insert: string }
  | { type: "browse"; shelf: ShelfRow[]; goals: Goal[]; reports: Report[] }
  | { type: "notes"; notes: NoteRow[] }
  | { type: "item"; key: string; revision: number; updated: number; content: string }
  | { type: "wipe_summary"; summary: WipeInfo }
  | { type: "wipe_done"; token: string }
  | { type: "land_summary"; summary: LandInfo }
  | { type: "land_dry_run"; dry: LandDryRun }
  | { type: "land_offer"; summary: string; token: string }
  | { type: "land_offer_closed"; token: string }
  | { type: "task_action"; result: TaskAction }
  | { type: "task_diff"; diff: TaskDiff }
  | { type: "task_why"; why: TaskWhy }
  | { type: "goal_proposal"; preview: GoalPreview }
  | { type: "goal_closed"; token: string; outcome: string }
  | { type: "git_init_proposal"; ask: GitInitAsk }
  | { type: "closed" }

/** One repo of a goal draft, as git looks now (`goal_proposal.rows`). `ok` false: the overlay has no Yes. */
export type GoalRepoRow = {
  repo: string; short: string; exists: boolean; from: string; base12: string
  default_branch: boolean; dirty: boolean; ok: boolean; problem: string
}
/** What one repo of the previous goal would lose when a new goal starts. */
export type CleanupRepo = { repo: string; short: string; worktrees: string[]; branches: string[] }
/** Everything a new goal deletes from the previous one. */
export type CleanupPreview = { repos: CleanupRepo[]; tasks: number; queue: number; unmerged: string[]; lanes_with_context: number; shelf_items: number }
/** The goal overlay's facts. `token` goes back in `set_goal` / `goal_decline`. A `refusal` means no Yes. */
export type GoalPreview = {
  token: string; branch: string; reason: string; by_chief: boolean
  rows: GoalRepoRow[]
  /** Every repo of the room (id, short), so the overlay can change the scope. */
  available: { repo: string; short: string }[]
  cleanup: CleanupPreview | null
  needs_default_confirm: boolean; refusal: string
}
/** The git-init overlay's facts. Only the user's yes runs `git init`. */
export type GitInitAsk = { token: string; dir: string; path: string; reason: string }
/** One repo of a land, when there are several (`land_dry_run.repos`). */
export type RepoLandRow = {
  repo: string; short: string; ok: boolean; problems: string[]; target_tip: string; integration_head: string
  new_branch: boolean; default_branch: boolean; tree_clean: boolean; tests_fresh: boolean; ff_possible: boolean
  tasks: number; commits: number; adds: number; dels: number; files: number; landed: boolean
}
/** One repo of the room's swarm, when there are several (`status.swarm.repos`). */
export type RepoStatus = { repo: string; short: string; branch: string; head: string; queue: number; test_command: string }

/** What a wipe would delete, from `WipeSummary`. `token` goes back in `wipe`. */
export type WipeInfo = {
  token: string; lanes_running: number; tasks_unmerged: number; files_changed: number; integration_ahead: number
  shelf_items: number; lanes: number; worktrees: { lane: string; branch: string; adds: number; dels: number; files: number }[]; empty: boolean
}

/** One member of the room's roster, from `hello.lineup`. `ink` names a theme color. */
export type LineupMember = { avatar: string; role: string; display: string; alias: string; origin: string; order: number; ink: string }
/** What the hello says about the preset: the layout to draw, the commands, the roster. Older daemons send none of it. */
export type HelloInfo = { preset: string; layout: string; commands: string[]; lineup: LineupMember[]; lineup_total: number }
/** What a checklist slot holds: a branch, a branch to create, or the workspace itself. */
export type TargetValue = { kind: string; name?: string; from?: string; scope?: string[] }
export type ChecklistSlot = { slot: string; hard: boolean; value?: TargetValue; set_by?: string; locked_by?: string }

/**
 * One task of the swarm, as the dashboard rows need it. Specs, diffs and test output are never here (design §11.5).
 * `held` .. `note` are optional only so older fixtures type-check: the parser always sets them.
 */
export type SwarmTask = {
  id: string; title: string; phase: string; owner: string; adds: number; dels: number; files: number; round: number
  /** The user holds this task, or the whole goal. */
  held?: boolean
  /** What the task has cost so far (coder, reviewers, testers). 0 when nothing is priced yet. */
  spend_usd?: number
  /** Unsettled tasks that wait on this one, in plan order: what a drop would block. For the drop confirm. */
  dependents?: string[]
  /** The task has a commit: a retry throws it away. For the retry confirm. */
  has_commits?: boolean
  /** Why a blocked or dropped task is so (first line). Empty otherwise. */
  note?: string
  /** The repo this task lives in. Absent in a room with one repo. */
  repo?: string
}
/** The machine's build load: how many heavy commands (builds, test runs) may run, run and wait; the free memory. */
export type SwarmResources = { slots: number; busy: number; waiting: number; mem_available_gb: number; low: boolean }
export type SwarmCounts = { total: number; queued: number; coding: number; review: number; test: number; merge: number; integrated: number; dropped: number; blocked?: number; held?: number }
/** What the swarm layout draws: the phase bar's counts, a window of tasks (at most 64), the merge queue (at most 32). */
export type SwarmStatus = {
  phase: string
  counts: SwarmCounts
  tasks: SwarmTask[]
  task_count: number
  merge_queue: { task: string; owner: string; state: string }[]
  queue_total: number
  integration: { branch: string; head: string; ahead: number }
  test_command: string
  /** The user paused everything. */
  goal_held?: boolean
  /** Every repo of the goal. Only sent when there are several. */
  repos?: RepoStatus[]
  /** Scouting runs (read-only investigations), newest first, at most 20. Absent when there are none. */
  scouts?: ScoutRun[]
  /** Something is integrated and not landed yet. False hides the Land row. Older daemons say nothing (read as true). */
  landable?: boolean
  /** The build load of the machine. Absent from older daemons. */
  resources?: SwarmResources
}
/** One scouting run: who, what (first line of the ask) and how it stands. */
export type ScoutRun = { avatar: string; summary: string; status: "running" | "done" | "failed" }

/** What a hold, resume, drop or retry did (`task_action`). `task` is empty for a goal-level action. */
export type TaskAction = {
  /** `hold`, `resume`, `hold_goal`, `resume_goal`, `drop`, `drop_goal` or `retry`. */
  action: string
  task: string
  ok: boolean
  /** The words for the user: what happened, or why not. */
  message: string
  /** `drop`: tasks that waited on the dropped one and are now blocked. */
  dependents: string[]
  /** `drop_goal`: every task dropped. */
  dropped: string[]
  /** `retry`: the task's branch was thrown away. */
  commits_lost: boolean
  adds: number
  dels: number
}

/** A task's frozen diff and its header facts (`task_diff`). `ok` false: `error` says why. */
export type TaskDiff = {
  task: string; ok: boolean; error: string
  /** The round shown (0 is the first commit) and how many there are. */
  round: number; rounds: number
  phase: string; owner: string; branch: string; base: string; head: string
  adds: number; dels: number; files: number
  changed: string[]
  /** Files changed outside the task's owned paths. */
  outside: string[]
  diff: string
  /** The diff was cut at 128 KiB. */
  truncated: boolean
}

/** One thing in a task's story. `kind`: review, test, test_run, conflict, retry, blocked, dropped. */
export type WhyEvent = { kind: string; round: number; who: string; verdict: string; text: string; must_fix: string[]; excerpt: string }
/** Why a task is where it is (`task_why`). */
export type TaskWhy = { task: string; ok: boolean; error: string; title: string; phase: string; held: boolean; review_round: number; conflict_round: number; events: WhyEvent[] }

/** What `/land` would do (`land_dry_run`). `token` goes back in `land` when `would_land`; empty otherwise. */
export type LandDryRun = {
  would_land: boolean
  /** Why it would not (the same words the real land refuses with). Empty when it would. */
  refusal: string
  target: string; target_tip: string; integration_branch: string; integration_head: string
  ff_possible: boolean; new_branch: boolean
  tasks: number; commits: number; adds: number; dels: number; files: number
  tests_fresh: boolean; tests_note: string
  tree_clean: boolean
  unfinished: string[]
  default_branch: boolean
  landed: boolean
  token: string
  /** One row per touched repo. Only when there are several. */
  repos?: RepoLandRow[]
}
/** The land prompt, from `LandSummary`. `token` goes back in `land`. */
export type LandInfo = {
  target: string; target_is_default: boolean; new_branch: boolean; integration_branch: string
  tasks: number; commits: number; adds: number; dels: number; files: number; tested_on: string; token: string
}

/** The swarm of a status frame with every field defaulted and every list cut to the wire's window. */
/** The admission gauge of a status frame; undefined when the room sent none (an older daemon). */
export function gaugeOf(v: unknown): AdmissionGauge | undefined {
  if (!v || typeof v !== "object") return undefined
  const g = v as Record<string, unknown>
  if (typeof g.live !== "number") return undefined
  return { live: g.live, running: num(g.running), ...(typeof g.coding === "number" ? { coding: g.coding } : {}), running_code: num(g.running_code) }
}

export function swarmOf(v: unknown): SwarmStatus | undefined {
  if (!v || typeof v !== "object") return undefined
  const r = v as Record<string, unknown>
  const rows = (x: unknown) => Array.isArray(x) ? x as Record<string, unknown>[] : []
  const c = r.counts && typeof r.counts === "object" ? r.counts as Record<string, unknown> : {}
  const i = r.integration && typeof r.integration === "object" ? r.integration as Record<string, unknown> : {}
  const tasks = rows(r.tasks).slice(0, 64).map((t) => ({
    id: String(t.id ?? ""), title: String(t.title ?? "").slice(0, 80), phase: String(t.phase ?? ""), owner: String(t.owner ?? ""),
    adds: num(t.adds), dels: num(t.dels), files: num(t.files), round: num(t.round),
    held: t.held === true, spend_usd: num(t.spend_usd), dependents: strings(t.dependents), has_commits: t.has_commits === true, note: String(t.note ?? ""),
    ...(typeof t.repo === "string" && t.repo ? { repo: t.repo } : {}),
  }))
  const repos = rows(r.repos).slice(0, 32).map((x) => {
    const integ = x.integration && typeof x.integration === "object" ? x.integration as Record<string, unknown> : {}
    return { repo: String(x.repo ?? ""), short: String(x.short ?? ""), branch: String(integ.branch ?? ""), head: String(integ.head ?? ""), queue: num(x.queue), test_command: String(x.test_command ?? "") }
  })
  const scouts = rows(r.scouts).slice(0, 20).map((x): ScoutRun => ({
    avatar: String(x.avatar ?? ""), summary: String(x.summary ?? "").slice(0, 80),
    status: x.status === "done" ? "done" : x.status === "failed" ? "failed" : "running",
  }))
  const res = r.resources && typeof r.resources === "object" ? r.resources as Record<string, unknown> : null
  const resources: SwarmResources | undefined = res ? { slots: num(res.slots), busy: num(res.busy), waiting: num(res.waiting), mem_available_gb: num(res.mem_available_gb), low: res.low === true } : undefined
  return {
    phase: String(r.phase ?? "plan"),
    counts: { total: num(c.total), queued: num(c.queued), coding: num(c.coding), review: num(c.review), test: num(c.test), merge: num(c.merge), integrated: num(c.integrated), dropped: num(c.dropped), blocked: num(c.blocked), held: num(c.held) },
    tasks,
    task_count: num(r.task_count, tasks.length),
    merge_queue: rows(r.merge_queue).slice(0, 32).map((q) => ({ task: String(q.task ?? ""), owner: String(q.owner ?? ""), state: String(q.state ?? "ready") })),
    queue_total: num(r.queue_total, rows(r.merge_queue).length),
    integration: { branch: String(i.branch ?? ""), head: String(i.head ?? ""), ahead: num(i.ahead) },
    test_command: String(r.test_command ?? ""),
    goal_held: r.goal_held === true,
    ...(repos.length ? { repos } : {}),
    ...(scouts.length ? { scouts } : {}),
    landable: r.landable !== false,
    ...(resources ? { resources } : {}),
  }
}

const strings = (x: unknown): string[] => Array.isArray(x) ? x.map((v) => String(v)) : []

/** A `task_action` frame's body with every field defaulted. */
export function taskActionOf(a: Record<string, unknown>): TaskAction {
  return {
    action: String(a.action ?? ""), task: String(a.task ?? ""), ok: a.ok === true, message: String(a.message ?? ""),
    dependents: strings(a.dependents), dropped: strings(a.dropped), commits_lost: a.commits_lost === true, adds: num(a.adds), dels: num(a.dels),
  }
}

/** A `task_diff` frame's body with every field defaulted. */
export function taskDiffOf(d: Record<string, unknown>): TaskDiff {
  return {
    task: String(d.task ?? ""), ok: d.ok === true, error: String(d.error ?? ""), round: num(d.round), rounds: num(d.rounds),
    phase: String(d.phase ?? ""), owner: String(d.owner ?? ""), branch: String(d.branch ?? ""), base: String(d.base ?? ""), head: String(d.head ?? ""),
    adds: num(d.adds), dels: num(d.dels), files: num(d.files), changed: strings(d.changed), outside: strings(d.outside),
    diff: String(d.diff ?? ""), truncated: d.truncated === true,
  }
}

/** A `task_why` frame's body with every field defaulted and at most 200 events. */
export function taskWhyOf(w: Record<string, unknown>): TaskWhy {
  const events = (Array.isArray(w.events) ? w.events as Record<string, unknown>[] : []).slice(0, 200).map((e) => ({
    kind: String(e.kind ?? ""), round: num(e.round), who: String(e.who ?? ""), verdict: String(e.verdict ?? ""), text: String(e.text ?? ""),
    must_fix: strings(e.must_fix), excerpt: String(e.excerpt ?? ""),
  }))
  return {
    task: String(w.task ?? ""), ok: w.ok === true, error: String(w.error ?? ""), title: String(w.title ?? ""), phase: String(w.phase ?? ""),
    held: w.held === true, review_round: num(w.review_round), conflict_round: num(w.conflict_round), events,
  }
}

/** A `land_dry_run` frame's body with every field defaulted. */
export function landDryRunOf(d: Record<string, unknown>): LandDryRun {
  return {
    would_land: d.would_land === true, refusal: String(d.refusal ?? ""), target: String(d.target ?? ""), target_tip: String(d.target_tip ?? ""),
    integration_branch: String(d.integration_branch ?? ""), integration_head: String(d.integration_head ?? ""),
    ff_possible: d.ff_possible !== false, new_branch: d.new_branch === true,
    tasks: num(d.tasks), commits: num(d.commits), adds: num(d.adds), dels: num(d.dels), files: num(d.files),
    tests_fresh: d.tests_fresh === true, tests_note: String(d.tests_note ?? ""), tree_clean: d.tree_clean !== false,
    unfinished: strings(d.unfinished), default_branch: d.default_branch === true, landed: d.landed === true, token: String(d.token ?? ""),
    ...(Array.isArray(d.repos) && d.repos.length ? { repos: (d.repos as Record<string, unknown>[]).slice(0, 32).map(repoLandRowOf) } : {}),
  }
}

/** One `repos` row of a `land_dry_run` with every field defaulted. */
export function repoLandRowOf(r: Record<string, unknown>): RepoLandRow {
  return {
    repo: String(r.repo ?? ""), short: String(r.short ?? ""), ok: r.ok === true, problems: strings(r.problems),
    target_tip: String(r.target_tip ?? ""), integration_head: String(r.integration_head ?? ""),
    new_branch: r.new_branch === true, default_branch: r.default_branch === true, tree_clean: r.tree_clean !== false,
    tests_fresh: r.tests_fresh === true, ff_possible: r.ff_possible !== false,
    tasks: num(r.tasks), commits: num(r.commits), adds: num(r.adds), dels: num(r.dels), files: num(r.files), landed: r.landed === true,
  }
}

/** A `goal_proposal` frame's body with every field defaulted and every list cut. */
export function goalPreviewOf(g: Record<string, unknown>): GoalPreview {
  const rows = (Array.isArray(g.rows) ? g.rows as Record<string, unknown>[] : []).slice(0, 64).map((r) => ({
    repo: String(r.repo ?? ""), short: String(r.short ?? ""), exists: r.exists === true, from: String(r.from ?? ""), base12: String(r.base12 ?? ""),
    default_branch: r.default_branch === true, dirty: r.dirty === true, ok: r.ok === true, problem: String(r.problem ?? ""),
  }))
  const available = (Array.isArray(g.available) ? g.available as unknown[] : []).slice(0, 64).map((a) => {
    const pair = Array.isArray(a) ? a : []
    return { repo: String(pair[0] ?? ""), short: String(pair[1] ?? pair[0] ?? "") }
  })
  const c = g.cleanup && typeof g.cleanup === "object" ? g.cleanup as Record<string, unknown> : null
  const cleanup = c ? {
    repos: (Array.isArray(c.repos) ? c.repos as Record<string, unknown>[] : []).slice(0, 64).map((r) => ({ repo: String(r.repo ?? ""), short: String(r.short ?? ""), worktrees: strings(r.worktrees).slice(0, 64), branches: strings(r.branches).slice(0, 64) })),
    tasks: num(c.tasks), queue: num(c.queue), unmerged: strings(c.unmerged).slice(0, 64), lanes_with_context: num(c.lanes_with_context), shelf_items: num(c.shelf_items),
  } : null
  return {
    token: String(g.token ?? ""), branch: String(g.branch ?? ""), reason: String(g.reason ?? ""), by_chief: g.by_chief === true,
    rows, available, cleanup, needs_default_confirm: g.needs_default_confirm === true, refusal: String(g.refusal ?? ""),
  }
}

/** One team note on the shelf (casual and ultracode). */
export type NoteRow = { key: string; revision: number; updated: number; kind: string; title: string; body: string; files: string[]; author: string }

/** One row of the shelf tree. */
export type ShelfRow = { key: string; revision: number; updated: number; kind: string; title: string; status: string }
export type GoalNode = { id: string; label: string; kind: string; status: string; severity: string; note: string; resource_key: string; rank: number; row: number }
export type GoalEdge = { from: string; to: string; rel: string }
/**
 * Several trajectories can carry the same goal name. The screens find a goal by that name, so two
 * of them would highlight together and Enter would open the first. Later ones get ` (2)`, ` (3)`.
 */
export function uniqueGoals(goals: Goal[]): Goal[] {
  const seen = new Map<string, number>()
  return goals.map((g) => {
    const n = (seen.get(g.goal_key) ?? 0) + 1
    seen.set(g.goal_key, n)
    return n === 1 ? g : { ...g, goal_key: `${g.goal_key} (${n})` }
  })
}

export type Goal = { goal_key: string; open: number; verified: number; returned: number; nodes: GoalNode[]; edges: GoalEdge[] }
export type Report = { key: string; revision: number; updated: number; title: string; audience: string; severity_summary: string; go_no_go: string; finding_keys: string[]; markdown: string }

/** One structured piece of a lane's turn: thinking, a tool call, a tool result. */
export type LanePart =
  | { kind: "reasoning"; text: string }
  | { kind: "text_delta"; text: string }
  | { kind: "reasoning_delta"; text: string }
  | { kind: "tool_call"; id: string; name: string; args: string }
  | { kind: "tool_result"; id: string; ok: boolean; result: string }

/** The room's admission limits and what runs against them. `coding` is absent when coding has no limit of its own. */
export type AdmissionGauge = { live: number; running: number; coding?: number; running_code: number }

/** One lane in the status table. */
export type LaneInfo = {
  avatar: string
  display: string
  /** A short tag, such as LR for Lab Red. */
  alias: string
  role: string
  /** `chat`, `work`, or empty for an avatar with no lane running. */
  lane: string
  /** `running`, `idle`, `paused`, `submitted`, `done` or `failed`. */
  phase: string
  task: string
  started_ms: number
  last_event_ms: number
  steps: number
  last_tool: string
  error: string
  /** Why a queued lane has not started: `live lanes 5/5`, `coding lanes 3/3` or `budget`. */
  waiting?: string
  spend_usd?: number
  spend_tokens?: number
  /** Some calls had no price: show "spend unknown", not `$0.00`. */
  spend_unknown?: boolean
  /** `soft` (amber) or `hard` (red) when this lane's own limit is reached. */
  spend_limit?: string
  /** The user holds this lane's task (or the goal): the phase reads `held`. */
  held?: boolean
}
/** What the goal has cost: the total, per phase, and the all-of-/ultra limits in force with the line the bar shows when one is reached. */
export type PhaseSpend = { usd: number; tokens: number; unpriced_calls: number }
export type Banner = { tone: "soft" | "hard"; text: string }
export type SpendInfo = { total: PhaseSpend; by_phase: Record<string, PhaseSpend>; soft?: number; hard?: number; banner?: Banner }

/** One lane row of the `/budget` panel. The daemon windows these like `hello.lineup`; `lanes_total` counts all. */
export type BudgetLaneRow = { avatar: string; display: string; origin: string; soft?: number; hard?: number; spent: number; tokens: number; spend_unknown: boolean; no_hard: boolean }
export type BudgetView = {
  preset: string
  preset_display: string
  all: { soft?: number; hard?: number; spent: number; unpriced: boolean }
  lanes: BudgetLaneRow[]
  lanes_total: number
  concurrency: { live: number; parallel_code?: number; default_live: number; default_parallel_code?: number; ceiling: number }
  goal_extra: number
  revision: string
  banner?: Banner
}
/** One cell edit; a `null` value clears the cell (no limit, or the preset default). */
export type BudgetEdit =
  | { kind: "all"; field: "soft" | "hard"; value: number | null }
  | { kind: "lane"; avatar: string; field: "soft" | "hard"; value: number | null }
  | { kind: "live"; value: number | null }
  | { kind: "parallel"; value: number | null }
export type FieldError = { field: string; text: string }

/** One milestone on the timeline. */
export type EventInfo = { at_ms: number; avatar: string; marker: string; label: string }

/** A lane whose model cannot be used and that would run on `now` (the free model) if the user agreed. `reason` is a code: provider_removed, model_removed, no_key, not_signed_in. */
export type FallbackLane = { avatar: string; display: string; lane: string; was: string; reason: string; now: string }

/** A model registered in the coding agent. `available: false` rows (ClaudeAI (Plan) in /ultra) are listed but cannot be picked. */
export type ModelChoice = { id: string; name: string; model_id: string; provider: string; available?: boolean; reason?: string }
/**
 * A save waiting for the user's yes or no. `base_revision` goes back unchanged in `decide`. `draft`
 * is what was proposed: a minion proposal carries its whole brief, so the card can show all of it.
 */
export type Proposal = { id: string; what: string; title: string; body: string; warnings: string[]; base_revision: string; draft?: Record<string, unknown> }

/** One row of the `/minion` panel. No brief: only its size. `chat`/`work` are model labels, `-` for a lane the member lacks. */
export type MinionRow = { id: string; display: string; alias: string; kind: string; origin: string; brief_bytes: number; focus: string; chat: string; work: string }
/** A kind of lane the preset lets the user add; `used` is a count for display, not a limit. */
export type MinionKind = { kind: string; prefix: string; used: number; tools: string[]; shelf: string[] }
/** One page of the team (at most 48 rows), with the revision of `minions.toml` it was read from. */
export type MinionsPage = { rows: MinionRow[]; kinds: MinionKind[]; total: number; offset: number; revision: string }
/** One minion's brief and narrowing, fetched for the edit card and dropped when it closes. */
export type MinionBrief = { id: string; brief: string; focus?: string; tools?: string[]; shelf?: string[] }
/** A minion as the add and edit steps build it. The role is never sent: it comes from the kind. */
export type MinionDraft = { id: string; kind: string; display?: string; alias?: string; brief?: string; focus?: string; tools?: string[]; shelf?: string[]; chat_model?: string; work_model?: string }
export type DraftError = { field: string; text: string }
/** The daemon's dry run of a minion: what is wrong, the alias the name would get, and the draft id it answers (stale answers are dropped). */
export type DraftResult = { ok: boolean; errors: DraftError[]; alias?: string; id?: string }
/** What one lane of one avatar runs. */
export type LaneRow = { avatar: string; display: string; lane: string; model: string }

function slotOf(r: Record<string, unknown>): ChecklistSlot {
  const value = r.value && typeof r.value === "object" ? r.value as Record<string, unknown> : null
  return {
    slot: String(r.slot ?? ""),
    hard: Boolean(r.hard),
    value: value ? { kind: String(value.kind ?? ""), name: typeof value.name === "string" ? value.name : undefined, from: typeof value.from === "string" ? value.from : undefined, ...(Array.isArray(value.scope) && value.scope.length ? { scope: strings(value.scope) } : {}) } : undefined,
    set_by: typeof r.set_by === "string" ? r.set_by : undefined,
    locked_by: typeof r.locked_by === "string" ? r.locked_by : undefined,
  }
}

/** A hello keeps only what was sent: an older daemon's is the bare kind, and the screen reads that as `security`. */
function helloFrame(hello: Record<string, unknown>): RoomFrame {
  const frame: RoomFrame = { type: "hello", kind: String(hello.kind ?? "") }
  if (typeof hello.layout !== "string" && typeof hello.preset !== "string") return frame
  const strings = (value: unknown) => Array.isArray(value) ? (value as unknown[]).map(String) : []
  return Object.assign(frame, {
    preset: String(hello.preset ?? ""),
    layout: String(hello.layout ?? ""),
    commands: strings(hello.commands),
    lineup: (Array.isArray(hello.lineup) ? hello.lineup as Record<string, unknown>[] : []).map((m, i) => ({
      avatar: String(m.avatar ?? ""), role: String(m.role ?? ""), display: String(m.display ?? ""), alias: String(m.alias ?? ""),
      origin: String(m.origin ?? "preset"), order: Number(m.order ?? i), ink: String(m.ink ?? "success"),
    })),
    lineup_total: Number(hello.lineup_total ?? 0),
  })
}

const num = (v: unknown, fallback = 0) => typeof v === "number" && Number.isFinite(v) ? v : fallback
const opt = (v: unknown) => typeof v === "number" && Number.isFinite(v) ? v : undefined

function phaseSpendOf(v: unknown): PhaseSpend {
  const r = v && typeof v === "object" ? v as Record<string, unknown> : {}
  return { usd: num(r.usd), tokens: num(r.tokens), unpriced_calls: num(r.unpriced_calls) }
}

function bannerOf(v: unknown): Banner | undefined {
  const r = v && typeof v === "object" ? v as Record<string, unknown> : null
  return r && typeof r.text === "string" && r.text ? { tone: r.tone === "hard" ? "hard" : "soft", text: r.text } : undefined
}

function spendOf(spend: Record<string, unknown>): SpendInfo {
  const phases = spend.by_phase && typeof spend.by_phase === "object" ? spend.by_phase as Record<string, unknown> : {}
  return {
    total: phaseSpendOf(spend.total),
    by_phase: Object.fromEntries(Object.entries(phases).map(([k, v]) => [k, phaseSpendOf(v)])),
    ...(opt(spend.soft) !== undefined ? { soft: opt(spend.soft) } : {}),
    ...(opt(spend.hard) !== undefined ? { hard: opt(spend.hard) } : {}),
    ...(bannerOf(spend.banner) ? { banner: bannerOf(spend.banner) } : {}),
  }
}

/** A budget view with every field defaulted, so an older or partial frame draws an empty panel instead of failing. */
function budgetOf(b: Record<string, unknown>): BudgetView {
  const all = b.all && typeof b.all === "object" ? b.all as Record<string, unknown> : {}
  const conc = b.concurrency && typeof b.concurrency === "object" ? b.concurrency as Record<string, unknown> : {}
  const lanes = Array.isArray(b.lanes) ? b.lanes as Record<string, unknown>[] : []
  return {
    preset: String(b.preset ?? ""),
    preset_display: String(b.preset_display ?? b.preset ?? ""),
    all: { soft: opt(all.soft), hard: opt(all.hard), spent: num(all.spent), unpriced: all.unpriced === true },
    lanes: lanes.map((l) => ({
      avatar: String(l.avatar ?? ""), display: String(l.display ?? l.avatar ?? ""), origin: String(l.origin ?? "preset"),
      soft: opt(l.soft), hard: opt(l.hard), spent: num(l.spent), tokens: num(l.tokens), spend_unknown: l.spend_unknown === true, no_hard: l.no_hard === true,
    })),
    lanes_total: num(b.lanes_total, lanes.length),
    concurrency: {
      live: num(conc.live, 1), parallel_code: opt(conc.parallel_code), default_live: num(conc.default_live, 1),
      default_parallel_code: opt(conc.default_parallel_code), ceiling: num(conc.ceiling, 16),
    },
    goal_extra: num(b.goal_extra),
    revision: String(b.revision ?? ""),
    banner: bannerOf(b.banner),
  }
}

/** One room wire value, or null when it is not a room frame. */
export function parseRoomFrame(value: unknown): RoomFrame | null {
  if (value === "hello") return { type: "hello", kind: "" }
  if (value === "closed") return { type: "closed" }
  if (!value || typeof value !== "object" || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  const body = (key: string) => {
    const found = record[key]
    return found && typeof found === "object" ? found as Record<string, unknown> : null
  }
  const hello = body("hello")
  if (hello) return helloFrame(hello)
  const checklist = body("checklist")
  if (checklist) {
    const slots = Array.isArray(checklist.slots) ? checklist.slots as Record<string, unknown>[] : []
    return { type: "checklist", slots: slots.map(slotOf) }
  }
  const chief = body("chief")
  if (chief) return { type: "chief", text: String(chief.text ?? "") }
  const lane = body("lane_chat")
  if (lane) return { type: "lane", avatar: String(lane.avatar ?? ""), text: String(lane.text ?? "") }
  const visible = body("visible")
  if (visible) return { type: "visible", author: String(visible.author ?? ""), text: String(visible.text ?? ""), audience: audienceOf(visible.audience) }
  const part = body("part")
  if (part) {
    const inner = part.part && typeof part.part === "object" ? part.part as Record<string, unknown> : undefined
    const kind = String(inner?.kind ?? "")
    const author = String(part.author ?? "")
    const lane = String(part.lane ?? "chat")
    const audience = audienceOf(part.audience)
    if (kind === "text_delta" || kind === "reasoning_delta") return { type: "part", author, lane, part: { kind, text: String(inner?.text ?? "") }, audience }
    if (kind === "reasoning") return { type: "part", author, lane, part: { kind, text: String(inner?.text ?? "") }, audience }
    if (kind === "tool_call") return { type: "part", author, lane, part: { kind, id: String(inner?.id ?? ""), name: String(inner?.name ?? ""), args: String(inner?.args ?? "") }, audience }
    if (kind === "tool_result") return { type: "part", author, lane, part: { kind, id: String(inner?.id ?? ""), ok: Boolean(inner?.ok), result: String(inner?.result ?? "") }, audience }
    return null
  }
  const status = body("status")
  if (status) {
    const rows = (value: unknown) => Array.isArray(value) ? value as Record<string, unknown>[] : []
    return {
      type: "status",
      digest: String(status.digest ?? ""),
      timeline: String(status.timeline ?? ""),
      shelf: String(status.shelf ?? ""),
      trajectory: String(status.trajectory ?? ""),
      open: Number(status.open ?? 0),
      verified: Number(status.verified ?? 0),
      returned: Number(status.returned ?? 0),
      reports: Number(status.reports ?? 0),
      lanes: rows(status.lanes).map((l) => ({
        avatar: String(l.avatar ?? ""), display: String(l.display ?? ""), alias: String(l.alias ?? ""), role: String(l.role ?? ""), lane: String(l.lane ?? ""),
        phase: String(l.phase ?? "idle"), task: String(l.task ?? ""), started_ms: Number(l.started_ms ?? 0), last_event_ms: Number(l.last_event_ms ?? 0),
        steps: Number(l.steps ?? 0), last_tool: String(l.last_tool ?? ""), error: String(l.error ?? ""),
        // Only what an ultra room sent, so a security room's rows stay as they were.
        ...(typeof l.waiting === "string" && l.waiting ? { waiting: l.waiting } : {}),
        ...(typeof l.spend_usd === "number" ? { spend_usd: l.spend_usd } : {}),
        ...(typeof l.spend_tokens === "number" ? { spend_tokens: l.spend_tokens } : {}),
        ...(l.spend_unknown === true ? { spend_unknown: true } : {}),
        ...(typeof l.spend_limit === "string" && l.spend_limit ? { spend_limit: l.spend_limit } : {}),
        ...(l.held === true ? { held: true } : {}),
      })),
      events: rows(status.events).map((e) => ({ at_ms: Number(e.at_ms ?? 0), avatar: String(e.avatar ?? ""), marker: String(e.marker ?? ""), label: String(e.label ?? "") })),
      now_ms: Number(status.now_ms ?? 0),
      ...(status.spend && typeof status.spend === "object" ? { spend: spendOf(status.spend as Record<string, unknown>) } : {}),
      ...(swarmOf(status.swarm) ? { swarm: swarmOf(status.swarm) } : {}),
      ...(gaugeOf(status.limits) ? { limits: gaugeOf(status.limits) } : {}),
      ...(num(status.idle_more) > 0 ? { idle_more: num(status.idle_more) } : {}),
    }
  }
  const budget = body("budget")
  if (budget) return { type: "budget", view: budgetOf(budget) }
  const draftCheck = body("draft_check")
  if (draftCheck) {
    const errors = Array.isArray(draftCheck.errors) ? draftCheck.errors as Record<string, unknown>[] : []
    return {
      type: "draft_check", ok: draftCheck.ok === true, errors: errors.map((e) => ({ field: String(e.field ?? ""), text: String(e.text ?? "") })),
      ...(typeof draftCheck.alias === "string" ? { alias: draftCheck.alias } : {}),
      ...(typeof draftCheck.id === "string" ? { id: draftCheck.id } : {}),
    }
  }
  const models = body("models")
  if (models) {
    const rows = (key: string) => Array.isArray(models[key]) ? models[key] as Record<string, unknown>[] : []
    return {
      type: "models",
      choices: rows("choices").map((c) => ({
        id: String(c.id ?? ""), name: String(c.name ?? ""), model_id: String(c.model_id ?? ""), provider: String(c.provider ?? ""),
        // Only a row the room cannot use carries these, so an older daemon's rows are unchanged.
        ...(c.available === false ? { available: false, reason: String(c.reason ?? "") } : {}),
      })),
      lanes: rows("lanes").map((l) => ({ avatar: String(l.avatar ?? ""), display: String(l.display ?? ""), lane: String(l.lane ?? ""), model: String(l.model ?? "") })),
    }
  }
  const notes = body("notes")
  if (notes) {
    const list = Array.isArray(notes.notes) ? notes.notes as Record<string, unknown>[] : []
    return {
      type: "notes",
      notes: list.map((n) => ({
        key: String(n.key ?? ""), revision: Number(n.revision ?? 0), updated: Number(n.updated ?? 0), kind: String(n.kind ?? ""), title: String(n.title ?? ""),
        body: String(n.body ?? ""), files: Array.isArray(n.files) ? n.files.map(String) : [], author: String(n.author ?? ""),
      })),
    }
  }
  const browse = body("browse")
  if (browse) {
    const rows = (key: string) => Array.isArray(browse[key]) ? browse[key] as Record<string, unknown>[] : []
    const text = (r: Record<string, unknown>, k: string) => String(r[k] ?? "")
    const num = (r: Record<string, unknown>, k: string) => Number(r[k] ?? 0)
    return {
      type: "browse",
      shelf: rows("shelf").map((r) => ({ key: text(r, "key"), revision: num(r, "revision"), updated: num(r, "updated"), kind: text(r, "kind"), title: text(r, "title"), status: text(r, "status") })),
      goals: uniqueGoals(rows("goals").map((g) => ({
        goal_key: text(g, "goal_key"), open: num(g, "open"), verified: num(g, "verified"), returned: num(g, "returned"),
        nodes: (Array.isArray(g.nodes) ? g.nodes as Record<string, unknown>[] : []).map((n) => ({ id: text(n, "id"), label: text(n, "label"), kind: text(n, "kind"), status: text(n, "status"), severity: text(n, "severity"), note: text(n, "note"), resource_key: text(n, "resource_key"), rank: num(n, "rank"), row: num(n, "row") })),
        edges: (Array.isArray(g.edges) ? g.edges as Record<string, unknown>[] : []).map((e) => ({ from: text(e, "from"), to: text(e, "to"), rel: text(e, "rel") })),
      }))),
      reports: rows("reports").map((r) => ({
        key: text(r, "key"), revision: num(r, "revision"), updated: num(r, "updated"), title: text(r, "title"), audience: text(r, "audience"),
        severity_summary: text(r, "severity_summary"), go_no_go: text(r, "go_no_go"), markdown: text(r, "markdown"),
        finding_keys: Array.isArray(r.finding_keys) ? (r.finding_keys as unknown[]).map(String) : [],
      })),
    }
  }
  const item = body("item")
  if (item) return { type: "item", key: String(item.key ?? ""), revision: Number(item.revision ?? 0), updated: Number(item.updated ?? 0), content: String(item.content ?? "") }
  const proposal = body("proposal")
  if (proposal) {
    return {
      type: "proposal", id: String(proposal.id ?? ""), what: String(proposal.what ?? ""), title: String(proposal.title ?? ""), body: String(proposal.body ?? ""),
      warnings: Array.isArray(proposal.warnings) ? (proposal.warnings as unknown[]).map(String) : [], base_revision: String(proposal.base_revision ?? ""),
      draft: proposal.draft && typeof proposal.draft === "object" && !Array.isArray(proposal.draft) ? proposal.draft as Record<string, unknown> : undefined,
    }
  }
  const proposalClosed = body("proposal_closed")
  if (proposalClosed) return { type: "proposal_closed", id: String(proposalClosed.id ?? ""), outcome: String(proposalClosed.outcome ?? "") }
  const minions = body("minions")
  if (minions) {
    const rows = Array.isArray(minions.rows) ? minions.rows as Record<string, unknown>[] : []
    const kinds = Array.isArray(minions.kinds) ? minions.kinds as Record<string, unknown>[] : []
    const strings = (value: unknown) => Array.isArray(value) ? (value as unknown[]).map(String) : []
    return {
      type: "minions",
      rows: rows.map((r) => ({
        id: String(r.id ?? ""), display: String(r.display ?? ""), alias: String(r.alias ?? ""), kind: String(r.kind ?? ""),
        origin: String(r.origin ?? "preset"), brief_bytes: Number(r.brief_bytes ?? 0), focus: String(r.focus ?? ""), chat: String(r.chat ?? "-"), work: String(r.work ?? "-"),
      })),
      kinds: kinds.map((k) => ({ kind: String(k.kind ?? ""), prefix: String(k.prefix ?? ""), used: Number(k.used ?? 0), tools: strings(k.tools), shelf: strings(k.shelf) })),
      total: Number(minions.total ?? rows.length),
      offset: Number(minions.offset ?? 0),
      revision: String(minions.revision ?? ""),
    }
  }
  const minion = body("minion")
  if (minion) {
    const list = (value: unknown) => Array.isArray(value) ? (value as unknown[]).map(String) : undefined
    return { type: "minion", id: String(minion.id ?? ""), brief: String(minion.brief ?? ""), focus: minion.focus === undefined || minion.focus === null ? undefined : String(minion.focus), tools: list(minion.tools), shelf: list(minion.shelf) }
  }
  const pasted = body("pasted")
  if (pasted) return { type: "pasted", insert: String(pasted.insert ?? "") }
  const wipe = body("wipe_summary")
  if (wipe) {
    const n = (k: string) => Number(wipe[k] ?? 0)
    return {
      type: "wipe_summary",
      summary: {
        token: String(wipe.token ?? ""), lanes_running: n("lanes_running"), tasks_unmerged: n("tasks_unmerged"), files_changed: n("files_changed"),
        integration_ahead: n("integration_ahead"), shelf_items: n("shelf_items"), lanes: n("lanes"), empty: wipe.empty === true,
        worktrees: (Array.isArray(wipe.worktrees) ? wipe.worktrees as Record<string, unknown>[] : []).map((w) => ({
          lane: String(w.lane ?? ""), branch: String(w.branch ?? ""), adds: Number(w.adds ?? 0), dels: Number(w.dels ?? 0), files: Number(w.files ?? 0),
        })),
      },
    }
  }
  const land = body("land_summary")
  if (land) {
    return {
      type: "land_summary",
      summary: {
        target: String(land.target ?? ""), target_is_default: land.target_is_default === true, new_branch: land.new_branch === true,
        integration_branch: String(land.integration_branch ?? ""), tasks: num(land.tasks), commits: num(land.commits), adds: num(land.adds),
        dels: num(land.dels), files: num(land.files), tested_on: String(land.tested_on ?? ""), token: String(land.token ?? ""),
      },
    }
  }
  const goal = body("goal_proposal")
  if (goal) return { type: "goal_proposal", preview: goalPreviewOf(goal) }
  const goalClosed = body("goal_closed")
  if (goalClosed) return { type: "goal_closed", token: String(goalClosed.token ?? ""), outcome: String(goalClosed.outcome ?? "") }
  const gitInit = body("git_init_proposal")
  if (gitInit) return { type: "git_init_proposal", ask: { token: String(gitInit.token ?? ""), dir: String(gitInit.dir ?? ""), path: String(gitInit.path ?? ""), reason: String(gitInit.reason ?? "") } }
  const offer = body("land_offer")
  if (offer) return { type: "land_offer", summary: String(offer.summary ?? ""), token: String(offer.token ?? "") }
  const offerClosed = body("land_offer_closed")
  if (offerClosed) return { type: "land_offer_closed", token: String(offerClosed.token ?? "") }
  const dry = body("land_dry_run")
  if (dry) return { type: "land_dry_run", dry: landDryRunOf(dry) }
  const action = body("task_action")
  if (action) return { type: "task_action", result: taskActionOf(action) }
  const diff = body("task_diff")
  if (diff) return { type: "task_diff", diff: taskDiffOf(diff) }
  const why = body("task_why")
  if (why) return { type: "task_why", why: taskWhyOf(why) }
  const wipeDone = body("wipe_done")
  if (wipeDone) return { type: "wipe_done", token: String(wipeDone.token ?? "") }
  const notice = body("notice")
  if (notice) return { type: "notice", text: String(notice.text ?? "") }
  const fallback = body("fallback")
  if (fallback) {
    const lanes = Array.isArray(fallback.lanes) ? fallback.lanes as Record<string, unknown>[] : []
    return {
      type: "fallback",
      lanes: lanes.map((l) => ({
        avatar: String(l.avatar ?? ""), display: String(l.display ?? ""), lane: String(l.lane ?? ""),
        was: String(l.was ?? ""), reason: String(l.reason ?? ""), now: String(l.now ?? ""),
      })),
    }
  }
  if ("closed" in record) return { type: "closed" }
  return null
}

/** Attach client for one secure daemon. */
export class RoomLink {
  private socket: Socket | null = null
  private reader = new FrameReader()
  private closed = false
  /** What was sent before the connection was up. A first message typed while the daemon starts is not lost. */
  private outbox: unknown[] = []
  private connected = false

  constructor(private readonly onFrame: (frame: RoomFrame) => void, private readonly onError: (text: string) => void) {}

  async start(sessionId: string): Promise<void> {
    if (this.closed) return
    const socket = createConnection({ path: socketPath(sessionId) })
    await new Promise<void>((resolve, reject) => {
      socket.once("connect", () => resolve())
      socket.once("error", reject)
    })
    this.attach(socket)
  }

  /** Use a connected socket: greet the daemon, then send what was queued while it was starting. */
  attach(socket: Socket): void {
    if (this.closed) { socket.destroy(); return }
    this.socket = socket
    socket.on("data", (data: Buffer) => this.onData(data))
    socket.on("close", () => { if (!this.closed) this.onError("the secure daemon closed the connection") })
    socket.on("error", (error) => { if (!this.closed) this.onError(error.message) })
    this.connected = true
    socket.write(encodeFrame("hello"))
    // This terminal can put the free-model question to the user.
    socket.write(encodeFrame("fallback_ready"))
    const waiting = this.outbox
    this.outbox = []
    for (const request of waiting) this.send(request)
  }

  sendUser(text: string): void {
    this.send({ user: { text } })
  }

  /** Text pasted into the composer. The daemon answers with what to insert. */
  paste(text: string): void {
    this.send({ paste: { text } })
  }

  /** Ctrl+V: the daemon reads an image off the clipboard. */
  pasteImage(): void {
    this.send("paste_image")
  }

  /** Ask for the shelf, goals and reports. */
  browse(): void {
    this.send("browse")
  }

  /** Ask for the team notes (casual and ultracode). */
  notes(): void {
    this.send("notes")
  }

  /** Delete one team note, after the user said yes. The daemon answers with the notes that are left. */
  deleteNote(key: string): void {
    this.send({ delete_note: { key } })
  }

  /** Ask for one shelf item in full. */
  open(key: string): void {
    this.send({ open: { key } })
  }

  /** Esc: stop what the Chief and the specialists are saying. Their work keeps running. */
  interrupt(): void {
    this.send("interrupt")
  }

  /** `/stop red` cuts off that specialist's lanes; `all` cuts off every lane. */
  stop(avatar: string): void {
    this.send({ control: { command: { stop: { avatar } } } })
  }

  /** Tell the daemon this terminal can ask the user about a lane that would use the free model. Without it such a lane fails instead of waiting. */
  fallbackReady(): void {
    this.send("fallback_ready")
  }

  /** `keep` true: the listed lanes run on the free model for this room session. False asks again later. */
  /** `lanes` are the ones the prompt showed: a keep covers only those. */
  fallbackAck(keep: boolean, lanes: { avatar: string; lane: string }[] = []): void {
    this.send({ fallback_ack: { keep, lanes: lanes.map(({ avatar, lane }) => ({ avatar, lane })) } })
  }

  requestModels(): void {
    this.send("models")
  }

  /** An empty `model` returns the lane to the session default. */
  setModel(avatar: string, lane: string, model: string): void {
    this.send({ set_model: { avatar, lane, model } })
  }

  getChecklist(): void {
    this.send("get_checklist")
  }

  /** The goal overlay's edits: a fresh preview of this branch and scope (repo ids). Answered by a `goal_proposal` frame. */
  goalDraft(branch: string, scope: string[]): void {
    this.send({ goal_draft: { branch, scope } })
  }

  /** The user's yes to the goal overlay. Only a user frame fills the slot. */
  setGoal(token: string, confirmDefaultBranch = false): void {
    this.send({ set_goal: { token, confirm_default_branch: confirmDefaultBranch } })
  }

  /** No, Esc or Enter on the goal overlay. */
  goalDecline(token: string): void {
    this.send({ goal_decline: { token } })
  }

  /** The answer to the git-init overlay. */
  gitInit(token: string, yes: boolean): void {
    this.send({ git_init: { token, yes } })
  }

  /** `/target` (optional): ask the daemon to open the goal overlay. */
  askGoal(): void {
    this.send("ask_target")
  }

  /** `/model` in an ultra room: ask what saving this choice for every project would change. An empty `choice` is the session default. Answered by a `proposal` frame; nothing is saved yet. */
  proposeModel(avatar: string, lane: string, choice: string): void {
    this.send({ propose_model: { avatar, lane, choice } })
  }

  /** The user's answer to a `proposal`. Send `yes: true` only after an explicit confirmation whose default is No. */
  decide(id: string, yes: boolean, baseRevision: string): void {
    this.send({ decide: { id, yes, base_revision: baseRevision } })
  }

  /** `/clear`: ask what a wipe would delete (`next` stays null: no preset follows). Answered by a `wipe_summary` frame; nothing is touched. */
  wipePreview(next: string | null = null): void {
    this.send({ wipe_preview: { next } })
  }

  /** The user's yes to the wipe confirm, with the token of the summary. Answered by `wipe_done`. */
  wipe(token: string): void {
    this.send({ wipe: { token } })
  }

  /** `/land`: ask for the land prompt. Answered by a `land_summary` frame, or a notice saying why not. */
  landPreview(): void {
    this.send("land_preview")
  }

  /** No, Back or Esc on the chief's land offer: the chief hears it on its next turn. Nothing lands. */
  landOfferNo(token: string): void {
    this.send({ land_offer_no: { token } })
  }

  /** `/tasks` land: what `/land` would do, without doing it. Answered by a `land_dry_run` frame; its `token` goes back in `land`. */
  landDryRun(): void {
    this.send("land_dry_run")
  }

  /** `/tasks`: hold a task. Nothing new starts for it; a running turn stops at its boundary. Answered by `task_action`. */
  holdTask(task: string): void {
    this.send({ hold_task: { task } })
  }

  /** Resume a held task. Never clears a budget pause. */
  resumeTask(task: string): void {
    this.send({ resume_task: { task } })
  }

  /** Hold everything: no new lane starts, running turns stop at their boundary, the chief chat stays live. */
  holdGoal(): void {
    this.send("hold_goal")
  }

  resumeGoal(): void {
    this.send("resume_goal")
  }

  /** Drop one task for the user's reason (default-No confirm first). Answered by `task_action`, with the dependents it blocked. */
  dropTask(task: string, reason: string): void {
    this.send({ drop_task: { task, reason } })
  }

  /** Drop every task that is not integrated. Integrated work stays, so `/land` still works. */
  dropGoal(reason: string): void {
    this.send({ drop_goal: { reason } })
  }

  /** Send a blocked or conflicting task back to the queue with a note for the next coder. Its branch is thrown away. */
  retryTask(task: string, note: string): void {
    this.send({ retry_task: { task, note } })
  }

  /** A task's frozen diff, on demand. `round` counts from 0; omit it for the latest. Answered by `task_diff`. */
  taskDiff(task: string, round?: number): void {
    this.send({ task_diff: round === undefined ? { task } : { task, round } })
  }

  /** Why a task is where it is, on demand. Answered by `task_why`. */
  taskWhy(task: string): void {
    this.send({ task_why: { task } })
  }

  /** The user's yes to the land prompt (No is the default), with the token of its summary. Fast-forward only; nothing is pushed. */
  land(token: string): void {
    this.send({ land: { token } })
  }

  /** `/budget`: ask for the panel's data. Answered by a `budget` frame. */
  getBudget(): void {
    this.send("get_budget")
  }

  /** A cell edit of the panel, as a dry run. Answered by a `draft_check` frame; nothing is written. */
  budgetDraft(edits: BudgetEdit[]): void {
    this.send({ budget_draft: { edits } })
  }

  /** `s` in the panel: ask what saving these edits for every project would change. Answered by a `proposal` frame. */
  proposeBudget(edits: BudgetEdit[]): void {
    this.send({ propose_budget: { edits } })
  }

  /** `/budget +5`: ask to raise this goal's limits. Answered by a `proposal` frame; only `decide` applies it. */
  goalBudget(delta: number): void {
    this.send({ goal_budget: { delta } })
  }

  /** `/minion`: one page of the team (rows carry no briefs), from `offset`. */
  listMinions(offset = 0): void {
    this.send({ list_minions: { offset } })
  }

  /** One minion's brief, for the edit card. */
  getMinion(id: string): void {
    this.send({ get_minion: { id } })
  }

  /** A dry run of a minion being typed; answered by `draft_check`. Nothing is written. */
  minionDraft(draft: MinionDraft): void {
    this.send({ minion_draft: { draft } })
  }

  /** Ask what saving a minion for every project would do; answered by a `proposal`. Nothing is saved yet. */
  proposeMinion(draft: MinionDraft): void {
    this.send({ propose_minion: { draft } })
  }

  /** Ask what deleting one of the user's own minions would do; answered by a `proposal`. */
  removeMinion(id: string): void {
    this.send({ remove_minion: { id } })
  }

  close(): void {
    this.closed = true
    this.socket?.end()
    this.socket = null
  }

  private send(request: unknown): void {
    if (this.closed) return
    if (!this.connected || !this.socket) {
      this.outbox.push(request)
      return
    }
    this.socket.write(encodeFrame(request))
  }

  private onData(data: Uint8Array): void {
    let frames: unknown[]
    try {
      frames = this.reader.push(data)
    } catch (error) {
      this.onError(error instanceof Error ? error.message : String(error))
      return
    }
    for (const frame of frames) {
      const parsed = parseRoomFrame(frame)
      if (parsed) this.onFrame(parsed)
    }
  }
}


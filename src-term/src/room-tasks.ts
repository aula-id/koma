import type { LaneInfo, LineupMember, SpendInfo, SwarmStatus, SwarmTask, TaskDiff, TaskWhy } from "./room-link.ts"
import { clip, type Tone } from "./room-status.ts"
import { money } from "./room-budget.ts"
import { phaseRows, scoutingNow, taskMark, taskWord } from "./room-swarm.ts"
import { shortName } from "./room-agents.ts"

/**
 * The `/tasks` dashboard (ultracode only) as plain data: the list, the menu a task offers in its
 * state, the confirms' copy and the two reads (diff, why) as capped text rows. The view mounts
 * only what is on screen, and `/tasks` closing drops every read.
 */

const SETTLED = ["integrated", "dropped"]

export type ReadRow = { text: string; tone: Tone | "fg" }

// ---- the list ----

/** The goal line: the phases in one row, then what the goal has cost and whether it is paused. */
export function goalLine(swarm: SwarmStatus | undefined, spend: SpendInfo | null | undefined): string {
  if (!swarm) return "Goal  none yet · tell the chief what to build"
  const phases = phaseRows(swarm).map((p) => `${p.label} ${p.value}`).join(" · ")
  const cost = spend ? ` · ${money(spend.total.usd)}` : ""
  return `Goal  ${phases}${cost}${swarm?.goal_held ? " · paused" : ""}`
}

/** The short repo name a task row shows, or undefined (no column) unless the goal has several repos. */
export function repoColumn(task: SwarmTask, swarm: SwarmStatus | undefined): string | undefined {
  const repos = swarm?.repos
  if (!repos || repos.length < 2) return undefined
  const id = task.repo ?? ""
  return repos.find((r) => r.repo === id)?.short || id.split("/").filter(Boolean).pop() || "."
}

/**
 * The table of `/tasks`: `task · repo · title · coder · state · +/- · files · cost`. Every column has
 * its own width and is cut on its own with `…`; columns are one space apart, so a long id or repo never
 * runs into the next one. The repo column exists only when `repo` is given (several repos). The title takes
 * what the others leave.
 */
export type TaskCols = { id: number; repo: number; title: number; coder: number; state: number; delta: number; files: number; cost: number }

const COL_CAPS = { id: 12, repo: 14, coder: 9, state: 8, delta: 11, files: 5, cost: 8 }
const COL_MINS = { id: 4, repo: 4, coder: 5, state: 5, delta: 6, files: 5, cost: 5 }
/** Columns before the cells: the glyph and its space. */
const GLYPH = 2
const TITLE_MIN = 8

type Cells = { id: string; repo: string; title: string; coder: string; state: string; delta: string; files: string; cost: string }

function cellsOf(task: SwarmTask, repo?: string): Cells {
  return {
    id: task.id,
    repo: repo ?? "",
    title: task.title,
    coder: shortName(task.owner || "—"),
    state: task.held ? "held" : taskWord(task),
    delta: task.adds || task.dels ? `+${task.adds} −${task.dels}` : "",
    files: task.files ? `${task.files}f` : "",
    cost: money(task.spend_usd ?? 0),
  }
}

/** Column widths for these rows in `width` characters (the glyph included). `repos`: the table has a repo column. */
export function taskCols(rows: { task: SwarmTask; repo?: string }[], repos: boolean, width: number): TaskCols {
  const all = rows.map((r) => cellsOf(r.task, r.repo))
  const fit = (name: keyof typeof COL_CAPS) => Math.min(COL_CAPS[name], Math.max(COL_MINS[name], ...all.map((c) => [...c[name]].length)))
  const cols = { id: fit("id"), repo: repos ? fit("repo") : 0, coder: fit("coder"), state: fit("state"), delta: fit("delta"), files: fit("files"), cost: fit("cost"), title: 0 }
  const gaps = (repos ? 8 : 7)
  const spend = () => GLYPH + cols.id + cols.repo + cols.coder + cols.state + cols.delta + cols.files + cols.cost + gaps
  // A narrow screen: the columns give back their slack in turn, the title keeps a minimum.
  for (const name of ["repo", "coder", "delta", "state", "id"] as const) {
    const floor = name === "repo" ? (repos ? 4 : 0) : 3
    while (width - spend() < TITLE_MIN && cols[name] > floor) cols[name]--
  }
  cols.title = Math.max(TITLE_MIN, width - spend())
  return cols
}

const cut = (text: string, width: number) => clip(text, width)
const left = (text: string, width: number) => cut(text, width).padEnd(width)
const right = (text: string, width: number) => cut(text, width).padStart(width)

/** The heading row over the table, in the same columns. */
export function taskHeader(cols: TaskCols): string {
  const parts = [left("task", cols.id)]
  if (cols.repo) parts.push(left("repo", cols.repo))
  parts.push(left("title", cols.title), left("coder", cols.coder), left("state", cols.state), left("+/-", cols.delta), right("files", cols.files), right("cost", cols.cost))
  return `${" ".repeat(GLYPH)}${parts.join(" ")}`.trimEnd()
}

/** One task row in the table's columns. With `cols.repo` set, `repo` is its short name. */
export function taskRow(task: SwarmTask, cols: TaskCols, repo?: string): { text: string; tone: Tone } {
  const mark = taskMark(task)
  const c = cellsOf(task, repo)
  const parts = [left(c.id, cols.id)]
  if (cols.repo) parts.push(left(c.repo, cols.repo))
  parts.push(left(c.title, cols.title), left(c.coder, cols.coder), left(c.state, cols.state), left(c.delta, cols.delta), right(c.files, cols.files), right(c.cost, cols.cost))
  return { text: `${task.held ? "‖" : mark.glyph} ${parts.join(" ")}`.trimEnd(), tone: task.held ? "warn" : mark.tone }
}

/** One task row alone, cut to `width` (the task menu's heading): the same columns as the list. */
export function taskLine(task: SwarmTask, width: number, repo?: string): { text: string; tone: Tone } {
  return taskRow(task, taskCols([{ task, repo }], repo !== undefined, width), repo)
}

export type GoalAction = "hold" | "resume" | "drop" | "land"
export type ListItem = { kind: "task"; task: SwarmTask } | { kind: "goal"; action: GoalAction; label: string }

/** The selectable rows: every task of the window, then the goal rows. */
export function listItems(swarm: SwarmStatus | undefined, branch: string): ListItem[] {
  const items: ListItem[] = (swarm?.tasks ?? []).map((task) => ({ kind: "task" as const, task }))
  // With no goal there is nothing to pause or drop, so only the (inert) land row stays.
  if (swarm) {
    items.push({ kind: "goal", action: swarm.goal_held ? "resume" : "hold", label: swarm.goal_held ? "Resume everything" : "Pause everything" })
    items.push({ kind: "goal", action: "drop", label: "Drop the goal" })
  }
  // Nothing integrated (or nothing left to land): no Land row to press. Older daemons do not say, and keep the row.
  if (swarm && swarm.landable !== false) items.push({ kind: "goal", action: "land", label: branch ? `Land onto ${branch}` : "Land the work" })
  return items
}

// ---- the menu of a task ----

export type TaskPick = "diff" | "why" | "hold" | "resume" | "retry" | "drop"
export type MenuRow = { action: TaskPick; label: string }

/** A task the user may send back: blocked or in a merge conflict (all the engine accepts). */
export function retryable(task: SwarmTask, _lanes: LaneInfo[]): boolean {
  return task.phase === "blocked" || task.phase === "conflict"
}

/** What a task offers, by its state. The engine refuses the rest, so it is not shown. */
export function taskMenu(task: SwarmTask, lanes: LaneInfo[]): MenuRow[] {
  const rows: MenuRow[] = []
  if (task.phase !== "queued" && task.phase !== "dropped" && (task.has_commits || task.files > 0)) rows.push({ action: "diff", label: "See the diff" })
  rows.push({ action: "why", label: "Why is it here (reviews, tests, conflicts)" })
  if (!SETTLED.includes(task.phase)) rows.push(task.held ? { action: "resume", label: "Resume this task" } : { action: "hold", label: "Pause this task" })
  if (retryable(task, lanes)) rows.push({ action: "retry", label: "Retry with a note…" })
  // A task being tested or merged cannot be dropped: the engine would refuse.
  if (!SETTLED.includes(task.phase) && task.phase !== "testing" && task.phase !== "merging") rows.push({ action: "drop", label: "Drop this task" })
  return rows
}

// ---- the confirms ----

export type Confirm = { title: string; lines: string[]; no: string; yes: string }

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`
const worth = (task: SwarmTask) => `${money(task.spend_usd ?? 0)} spent so far`

/** The default-No confirm for dropping one task: its cost and the tasks that wait on it. */
export function dropConfirm(task: SwarmTask): Confirm {
  const deps = task.dependents ?? []
  return {
    title: `Drop ${task.id} ${clip(task.title, 40)}?`,
    lines: [
      `${worth(task)}${task.adds || task.dels ? `; its work (+${task.adds} −${task.dels} in ${plural(task.files, "file")}) is thrown away` : ""}.`,
      deps.length ? `${plural(deps.length, "task")} wait${deps.length === 1 ? "s" : ""} on it and will be blocked: ${deps.join(", ")}.` : "Nothing waits on it.",
      "The chief is told not to add it back.",
    ],
    no: "No, keep it",
    yes: `Yes, drop ${task.id}`,
  }
}

/** The default-No confirm for dropping the whole goal: what is thrown away and what stays. */
export function dropGoalConfirm(swarm: SwarmStatus | undefined, spend: SpendInfo | null | undefined): Confirm {
  const tasks = swarm?.tasks ?? []
  const open = tasks.filter((t) => !SETTLED.includes(t.phase))
  const kept = tasks.filter((t) => t.phase === "integrated")
  const lost = open.reduce((n, t) => n + (t.has_commits ? 1 : 0), 0)
  return {
    title: "Drop the whole goal?",
    lines: [
      `${plural(open.length, "task")} stop${open.length === 1 ? "s" : ""} and ${open.length === 1 ? "its" : "their"} branches are removed${lost ? ` (${plural(lost, "task")} with commits)` : ""}.`,
      `${spend ? `${money(spend.total.usd)} spent so far. ` : ""}${kept.length ? `${plural(kept.length, "integrated task")} stay, so /land still works.` : "Nothing is integrated yet."}`,
    ],
    no: "No, keep going",
    yes: "Yes, drop the goal",
  }
}

/** The default-No confirm for a retry that throws a branch away. */
export function retryConfirm(task: SwarmTask, note: string): Confirm {
  return {
    title: `Retry ${task.id} ${clip(task.title, 40)}?`,
    lines: [
      task.has_commits ? `Its branch is thrown away (+${task.adds} −${task.dels} in ${plural(task.files, "file")}); the next coder starts from the base.` : "It goes back to the queue.",
      `${worth(task)}. A different coder is preferred.`,
      `Your note: ${clip(note, 120)}`,
    ],
    no: "No, leave it",
    yes: `Yes, retry ${task.id}`,
  }
}

// ---- the two reads ----

/** Most rows a read keeps. The wire already caps the diff at 128 KiB; this caps what is split into rows. */
export const READ_ROWS = 4000

/** `/tasks` see diff: the header facts, then the diff with its +/- lines coloured. */
export function diffLines(diff: TaskDiff): ReadRow[] {
  if (!diff.ok) return [{ text: diff.error || "No diff for this task.", tone: "warn" }]
  const rows: ReadRow[] = [
    { text: `${diff.task} · ${diff.owner || "—"} · ${diff.branch} @ ${diff.head.slice(0, 7)}${diff.rounds > 1 ? ` · round ${diff.round + 1}/${diff.rounds}` : ""}`, tone: "fg" },
    { text: `+${diff.adds} −${diff.dels} in ${plural(diff.files, "file")}: ${diff.changed.slice(0, 8).join(", ")}${diff.changed.length > 8 ? ` … +${diff.changed.length - 8}` : ""}`, tone: "dim" },
  ]
  if (diff.outside.length) rows.push({ text: `⚠ outside the task's paths: ${diff.outside.join(", ")}`, tone: "warn" })
  rows.push({ text: "", tone: "dim" })
  const body = diff.diff.split("\n")
  for (const text of body.slice(0, READ_ROWS)) {
    const tone: Tone | "fg" = text.startsWith("+++") || text.startsWith("---") || text.startsWith("diff ") ? "dim" : text.startsWith("@@") ? "info" : text.startsWith("+") ? "success" : text.startsWith("-") ? "error" : "fg"
    rows.push({ text, tone })
  }
  if (body.length > READ_ROWS || diff.truncated) rows.push({ text: "… the diff is cut here (see the branch for the rest)", tone: "warn" })
  return rows
}

/** `/tasks` why: the timeline of reviews, tests and conflicts, one block per event. */
export function whyLines(why: TaskWhy): ReadRow[] {
  if (!why.ok) return [{ text: why.error || "Nothing to say about this task.", tone: "warn" }]
  const rows: ReadRow[] = [{ text: `${why.task} ${why.title} · ${why.phase}${why.held ? " · paused by you" : ""}`, tone: "fg" }]
  const rounds = [why.review_round ? `review round ${why.review_round}` : "", why.conflict_round ? `conflict round ${why.conflict_round}` : ""].filter(Boolean).join(" · ")
  if (rounds) rows.push({ text: rounds, tone: "dim" })
  if (!why.events.length) rows.push({ text: "", tone: "dim" }, { text: "Nothing has happened to it yet.", tone: "dim" })
  for (const e of why.events) {
    rows.push({ text: "", tone: "dim" })
    const bad = /reject|fail|conflict|block|drop/i.test(`${e.kind} ${e.verdict}`)
    rows.push({ text: `${e.round ? `r${e.round} ` : ""}${e.kind}${e.who ? ` · ${e.who}` : ""}${e.verdict ? ` · ${e.verdict}` : ""}`, tone: bad ? "error" : "success" })
    for (const text of e.text.split("\n").filter(Boolean).slice(0, 12)) rows.push({ text: `  ${text}`, tone: "fg" })
    for (const fix of e.must_fix.slice(0, 12)) rows.push({ text: `  • ${fix}`, tone: "warn" })
    for (const text of e.excerpt.split("\n").filter(Boolean).slice(0, 12)) rows.push({ text: `  │ ${text}`, tone: "dim" })
  }
  return rows.slice(0, READ_ROWS)
}

/** The window of a read the pager shows: `top` is clamped, and the rows are what fits. */
export function pageOf<T>(rows: T[], top: number, height: number): { start: number; rows: T[] } {
  const start = Math.max(0, Math.min(top, rows.length - Math.max(1, height)))
  return { start: Math.max(0, start), rows: rows.slice(Math.max(0, start), Math.max(0, start) + Math.max(1, height)) }
}

// ---- scouting ----

/** Scouting rows the list shows before `+N more`. */
export const SCOUT_SHOWN = 5

const display = (avatar: string, lineup?: LineupMember[]) => lineup?.find((m) => m.avatar === avatar)?.display || shortName(avatar).replace(/^./, (c) => c.toUpperCase())

/**
 * The Scouting section above the tasks: `◐ Alice · map the player service · running`, newest first.
 * Empty when nobody has scouted. `width` cuts each row; the summary takes the slack.
 */
export function scoutLines(swarm: SwarmStatus | undefined, lineup: LineupMember[] | undefined, width: number): { title: string; rows: { text: string; tone: Tone }[] } | null {
  const scouts = swarm?.scouts ?? []
  if (!scouts.length) return null
  const running = scoutingNow(swarm)
  const shown = scouts.slice(0, SCOUT_SHOWN)
  const name = Math.min(12, Math.max(...shown.map((s) => [...display(s.avatar, lineup)].length)))
  const word = (status: string) => (status === "running" ? "scouting" : status === "done" ? "done" : "failed")
  const rows = shown.map((s) => {
    const state = word(s.status)
    const room = Math.max(8, width - 2 - name - 3 - 3 - state.length)
    return {
      text: `${s.status === "running" ? "◐" : s.status === "done" ? "✓" : "✕"} ${clip(display(s.avatar, lineup), name).padEnd(name)} · ${clip(s.summary, room)} · ${state}`,
      tone: (s.status === "running" ? "info" : s.status === "done" ? "success" : "error") as Tone,
    }
  })
  if (scouts.length > shown.length) rows.push({ text: `  +${scouts.length - shown.length} more`, tone: "dim" })
  return { title: running ? `Scouting · ${running} running` : "Scouting", rows }
}

/** What the list says while there are no tasks: it does not claim there is nothing going on while scouts run. */
export function noTasksText(swarm: SwarmStatus | undefined): string {
  const running = scoutingNow(swarm)
  if (running) return `${running === 1 ? "A coder is" : `${running} coders are`} scouting. The tasks show up here once the chief plans them.`
  if ((swarm?.scouts ?? []).length) return "Scouting is done. Tell the chief a goal and it will plan the tasks."
  return "No tasks yet. Tell the chief a goal and it will plan them."
}

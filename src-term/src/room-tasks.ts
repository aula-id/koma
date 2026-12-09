import type { LaneInfo, SpendInfo, SwarmStatus, SwarmTask, TaskDiff, TaskWhy } from "./room-link.ts"
import { clip, type Tone } from "./room-status.ts"
import { money } from "./room-budget.ts"
import { phaseRows, taskMark, taskWord } from "./room-swarm.ts"
import { shortName, tailPath } from "./room-agents.ts"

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

/** Width of the repo column: a short name of at most 12 characters and a space. */
export const REPO_COL = 13

/** The short repo name a task row shows, or undefined (no column) unless the goal has several repos. */
export function repoColumn(task: SwarmTask, swarm: SwarmStatus | undefined): string | undefined {
  const repos = swarm?.repos
  if (!repos || repos.length < 2) return undefined
  const id = task.repo ?? ""
  const short = repos.find((r) => r.repo === id)?.short || id.split("/").filter(Boolean).pop() || "."
  return tailPath(short, REPO_COL - 1)
}

/** One task row, cut to `width`: `● t2  token refresh   alice  code    +120 −4  5f  $0.84`.
 * With `repo` (several repos only) a short-name column follows the id: `● t2  player      token refresh …`. */
export function taskLine(task: SwarmTask, width: number, repo?: string): { text: string; tone: Tone } {
  const mark = taskMark(task)
  const glyph = task.held ? "‖" : mark.glyph
  const word = (task.held ? "held" : taskWord(task)).padEnd(8)
  const delta = (task.adds || task.dels ? `+${task.adds} −${task.dels}` : "").padEnd(10)
  const files = (task.files ? `${task.files}f` : "").padEnd(4)
  const cost = money(task.spend_usd ?? 0).padStart(7)
  const owner = shortName(task.owner || "—").slice(0, 9).padEnd(9)
  const fixed = 2 + 4 + 1 + 9 + 1 + 8 + 1 + 10 + 1 + 4 + 1 + 7 + 1 + (repo === undefined ? 0 : REPO_COL)
  const title = clip(task.title, Math.max(8, width - fixed)).padEnd(Math.max(8, Math.min(30, width - fixed)))
  return { text: `${glyph} ${task.id.padEnd(4)}${repo === undefined ? "" : repo.padEnd(REPO_COL)}${title} ${owner} ${word} ${delta} ${files} ${cost}`.trimEnd(), tone: task.held ? "warn" : mark.tone }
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
  items.push({ kind: "goal", action: "land", label: branch ? `Land onto ${branch}` : "Land (no goal yet)" })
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

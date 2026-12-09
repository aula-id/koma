import type { LaneInfo, LandDryRun, SwarmStatus, SwarmTask, TargetAsk, TargetValue } from "./room-link.ts"
import type { Tone } from "./room-status.ts"

/**
 * The ultracode (swarm) layout's words, as plain data: what a task's phase reads as, the goal box's
 * rows, the land report and the target ask. Everything here is a pure function of the wire frames.
 * The agents and changes boxes are in room-agents.ts.
 */

const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
export const spinGlyph = (tick: number) => SPIN[tick % SPIN.length]!

const SETTLED = ["integrated", "dropped"]

/** What a task's phase reads as on its author's tile and in the queue line. */
export function taskMark(task: SwarmTask): { glyph: string; text: string; tone: Tone } {
  switch (task.phase) {
    case "queued": return { glyph: "◷", text: `queued: ${task.id}`, tone: "dim" }
    case "coding": return { glyph: "●", text: "coding", tone: "info" }
    case "rework": return { glyph: "↺", text: `rework r${task.round}`, tone: "warn" }
    case "review": return { glyph: "◐", text: "review", tone: "info" }
    case "review_passed": return { glyph: "✓", text: "review passed", tone: "success" }
    case "testing": return { glyph: "◐", text: "test", tone: "info" }
    case "merge_ready": return { glyph: "✓", text: "ready to merge", tone: "success" }
    case "merging": return { glyph: "◐", text: "merging", tone: "info" }
    case "conflict": return { glyph: "!", text: "merge conflict", tone: "warn" }
    case "integrated": return { glyph: "✓", text: "merged", tone: "success" }
    case "dropped": return { glyph: "✕", text: "dropped", tone: "dim" }
    case "blocked": return { glyph: "✕", text: "blocked", tone: "error" }
    default: return { glyph: "○", text: task.phase, tone: "dim" }
  }
}


/** The short word for a task's state in the agents box and the goal box: `code`, `fix`, `review`, `ready`. */
export function taskWord(task: SwarmTask): string {
  if (task.held) return "held"
  switch (task.phase) {
    case "queued": return "wait"
    case "coding": return "code"
    case "rework": return "fix"
    case "review": return "review"
    case "review_passed": return "ok"
    case "testing": return "test"
    case "merge_ready": return "ready"
    case "merging": return "merge"
    case "conflict": return "conflict"
    case "integrated": return "done"
    default: return task.phase
  }
}

/** The goal box's phase rows: `plan ✓`, `fan-out 3/5`, `review 1`, `test ○`, `integrate 1/5`. */
export function phaseRows(swarm: SwarmStatus | undefined): { label: string; value: string; tone: Tone | "fg" }[] {
  const c = swarm?.counts
  if (!swarm || !c || c.total === 0) {
    return [["plan", swarm ? "●" : "○"], ["fan-out", "○"], ["review", "○"], ["test", "○"], ["integrate", "○"]].map(([label, value]) => ({ label: label!, value: value!, tone: "dim" as const }))
  }
  const started = c.total - c.queued
  // A stage is done (✓) when nothing is still waiting before it and something went past it.
  const stage = (n: number, earlier: number, later: number) => (n > 0 ? String(n) : earlier === 0 && later > 0 ? "✓" : "○")
  const fan = c.queued + c.coding > 0 ? `${started}/${c.total}` : "✓"
  const rows: [string, string][] = [
    ["plan", "✓"],
    ["fan-out", fan],
    ["review", stage(c.review, c.queued + c.coding, c.test + c.merge + c.integrated)],
    ["test", stage(c.test, c.queued + c.coding + c.review, c.merge + c.integrated)],
    ["integrate", swarm.phase === "landed" ? "landed ✓" : `${c.integrated}/${c.total - c.dropped}`],
  ]
  return rows.map(([label, value]) => ({ label, value, tone: value === "✓" || value === "landed ✓" ? "success" as const : value === "○" ? "dim" as const : "fg" as const }))
}

export type GoalRow = { text: string; tone: Tone | "fg" }

const ORDER = ["coding", "rework", "review", "review_passed", "testing", "conflict", "merging", "merge_ready"]
const flight = (phase: string) => ORDER.indexOf(phase)
const who = (owner: string) => owner.replace(/^code(?:r)?-/, "") || "—"

/**
 * Everything the goal box scrolls: the phases, a blank row, then the merge queue (ready tasks first,
 * then what is in flight, then what waits, then what merged). At most one row per task of the window.
 */
export function goalRows(swarm: SwarmStatus | undefined): GoalRow[] {
  const pad = (a: string, b: string) => `${a.padEnd(10)}${b}`
  const rows: GoalRow[] = phaseRows(swarm).map((p) => ({ text: pad(p.label, p.value), tone: p.tone === "fg" ? "fg" : p.tone }))
  if (!swarm) return rows
  rows.push({ text: "", tone: "dim" }, { text: swarm.queue_total ? `merge queue · ${swarm.queue_total} ready` : "merge queue", tone: "dim" })
  const queued = new Set(swarm.merge_queue.map((q) => q.task))
  const owner = new Map(swarm.tasks.map((t) => [t.id, t.owner]))
  const line = (id: string, by: string, glyph: string, text: string, tone: Tone | "fg") => ({ text: `${id.padEnd(3)} ${who(by).slice(0, 8).padEnd(8)} ${glyph} ${text}`, tone })
  for (const q of swarm.merge_queue) rows.push(line(q.task, q.owner || owner.get(q.task) || "", "✓", "ready", "success"))
  const live = swarm.tasks.filter((t) => !queued.has(t.id) && !SETTLED.includes(t.phase) && t.phase !== "queued").sort((a, b) => flight(b.phase) - flight(a.phase))
  for (const t of live) { const m = taskMark(t); rows.push(line(t.id, t.owner, t.held ? "‖" : m.glyph, t.held ? "held" : taskWord(t), t.held ? "warn" : m.tone)) }
  for (const t of swarm.tasks.filter((t) => t.phase === "queued" && !queued.has(t.id))) rows.push(line(t.id, t.owner, t.held ? "‖" : "○", t.held ? "held" : "queued", t.held ? "warn" : "dim"))
  for (const t of swarm.tasks.filter((t) => t.phase === "integrated")) rows.push(line(t.id, t.owner, "✓", "merged", "success"))
  if (swarm.task_count > swarm.tasks.length) rows.push({ text: `… ${swarm.task_count - swarm.tasks.length} more`, tone: "dim" })
  return rows
}

// ---- the land report (§8.7) ----

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** The land confirm's copy: the dry run's report above the buttons. No is the default everywhere. */
export function landCard(dry: LandDryRun): { title: string; lines: string[]; verdict: string; no: string; yes: string; keys: string; canLand: boolean } {
  const lines = [
    `${dry.target}${dry.new_branch ? " (new)" : dry.target_tip ? ` @ ${dry.target_tip.slice(0, 7)}` : ""}  ←  ${dry.integration_branch}${dry.integration_head ? ` @ ${dry.integration_head.slice(0, 7)}` : ""}`,
    `Moves    ${plural(dry.tasks, "task")}, ${plural(dry.commits, "commit")}, +${dry.adds} −${dry.dels} in ${plural(dry.files, "file")}`,
    `Fast-forward  ${dry.ff_possible ? "possible" : "not possible: the target moved on"}`,
    `Tests    ${dry.tests_fresh ? "fresh on the integration head" : `not fresh${dry.tests_note ? `: ${dry.tests_note}` : ""}`}`,
    `Tree     ${dry.tree_clean ? "clean" : "has uncommitted changes"}`,
  ]
  if (dry.unfinished.length) lines.push(`Unfinished  ${dry.unfinished.join(", ")} will not be part of this land`)
  if (dry.default_branch) lines.push(`⚠ This fast-forwards ${dry.target}, your default branch. Nothing is pushed.`)
  return {
    title: `Land Ultracode's work onto ${dry.target}?`,
    lines,
    verdict: dry.would_land ? "Would land." : `Would refuse: ${dry.refusal || "nothing to land"}`,
    no: `No, keep it on ${dry.integration_branch}`,
    yes: "Yes, land it",
    keys: dry.would_land ? "Enter = No · y = Yes · Esc = No" : "Enter or Esc = back",
    canLand: dry.would_land && Boolean(dry.token),
  }
}

// ---- the target ask (§3.10, ultracode) ----

export type TargetRow = { kind: "branch" | "new"; name: string; note: string }

/** The picker's rows: current branch, default branch, the others, then the new-branch row. */
export function targetRows(ask: TargetAsk): TargetRow[] {
  const rows: TargetRow[] = []
  const seen = new Set<string>()
  const add = (name: string, note: string) => { if (name && !seen.has(name)) { seen.add(name); rows.push({ kind: "branch", name, note }) } }
  add(ask.current, "current branch")
  add(ask.default_branch, "default branch")
  for (const name of ask.candidates) add(name, "")
  if (ask.current) rows.push({ kind: "new", name: "", note: `new branch from ${ask.current}` })
  return rows
}

/** Why a typed new-branch name cannot be used, or "". */
export function newBranchProblem(name: string, ask: TargetAsk): string {
  const n = name.trim()
  if (!n) return "Type a name for the new branch."
  if (/\s|\.\.|[~^:?*[\\]|\/$|^\/|\.lock$|^-/.test(n)) return `${n} is not a valid branch name.`
  if ([ask.current, ask.default_branch, ...ask.candidates].includes(n)) return `${n} already exists.`
  return ""
}

export type TargetConfirm = { title: string; lines: string[]; target: TargetValue; confirmDefault: boolean; yes: string }

/** The No-default confirm after a row is picked. For the default branch it adds the warning above the buttons. */
export function targetConfirm(row: TargetRow, ask: TargetAsk, name: string): TargetConfirm {
  if (row.kind === "new") {
    const n = name.trim()
    return {
      title: `Create ${n} from ${ask.current} when you land?`,
      lines: [`Code work starts from ${ask.current} and lands on the new branch ${n}, which is created only at land time.`, "Setting it writes nothing to git."],
      target: { kind: "new", name: n, from: ask.current },
      confirmDefault: false,
      yes: `Yes, use ${n}`,
    }
  }
  const lines = [`Code work starts from ${row.name} and lands there after you confirm the land.`]
  const isDefault = Boolean(ask.default_branch) && row.name === ask.default_branch
  if (isDefault) lines.push(`⚠ ${row.name} is your default branch. Landing will fast-forward ${row.name} itself`, "  (still only after a separate land confirm; nothing is pushed).")
  return { title: `Set the target branch to ${row.name}?`, lines, target: { kind: "branch", name: row.name }, confirmDefault: isDefault, yes: `Yes, use ${row.name}` }
}

/** The intro of the ask card. */
export function askIntro(integration: string): string[] {
  const branch = integration || "its own ultra/…/integration branch"
  return [`Ultracode works on ${branch}. When you say so, koma fast-forwards the target branch to it. Nothing lands without a separate confirm.`]
}

/** The avatar a `/lane <name>` means: by id, alias or display name, or the id without its `coder-` style prefix. */
export function findLane(rows: LaneInfo[], wanted: string): string {
  const w = wanted.toLowerCase().replace(/^@/, "")
  const row = rows.find((r) => r.avatar.toLowerCase() === w)
    ?? rows.find((r) => r.alias.toLowerCase() === w || r.display.toLowerCase() === w)
    ?? rows.find((r) => r.avatar.toLowerCase().endsWith(`-${w}`))
  return row?.avatar ?? ""
}

import type { LaneInfo, LandInfo, LineupMember, SwarmStatus, SwarmTask, TargetAsk, TargetValue } from "./room-link.ts"
import { clip, type Tone } from "./room-status.ts"
import { money } from "./room-budget.ts"

/**
 * The swarm (ultracode) layout, as plain data (design §11.3, §11.5). Everything here is a pure
 * function of the wire frames, so the view mounts only text rows: the number of native renderables
 * does not depend on how many lanes are defined. At most TILE_LIMIT tiles are built; the rest of
 * the lanes are one summary line.
 */

/** The most tiles the grid draws, whatever the number of defined lanes. */
export const TILE_LIMIT = 12
/** The merge-queue line names at most this many entries. */
export const QUEUE_SHOWN = 8
/** Below this many rows the grid is one summary line. */
export const COLLAPSE_BELOW = 24

const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
export const spinGlyph = (tick: number) => SPIN[tick % SPIN.length]!

const SETTLED = ["integrated", "dropped"]
const taskOwned = (t: SwarmTask) => t.owner !== "" && !SETTLED.includes(t.phase)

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

/** The one-line phase bar: `plan ✓ ── fan-out ● 3/5 ── review ◐ 1 ── test ○ ── integrate 1/5`. */
export function phaseBar(swarm: SwarmStatus | undefined): string {
  const c = swarm?.counts
  if (!swarm || !c || c.total === 0) return `plan ${swarm ? "●" : "○"} ── fan-out ○ ── review ○ ── test ○ ── integrate ○`
  const started = c.total - c.queued
  // A stage is done (✓) when nothing is still waiting before it and something went past it.
  const stage = (n: number, earlier: number, later: number) => (n > 0 ? "◐" : earlier === 0 && later > 0 ? "✓" : "○")
  const fan = c.queued + c.coding > 0 ? "●" : "✓"
  const review = stage(c.review, c.queued + c.coding, c.test + c.merge + c.integrated)
  const test = stage(c.test, c.queued + c.coding + c.review, c.merge + c.integrated)
  const integrate = `${c.integrated}/${c.total - c.dropped}`
  const tail = swarm.phase === "landed" ? " ── landed ✓" : ""
  return `plan ✓ ── fan-out ${fan} ${started}/${c.total} ── review ${review}${c.review ? ` ${c.review}` : ""} ── test ${test}${c.test ? ` ${c.test}` : ""} ── integrate ${integrate}${tail}`
}

export type TileView = {
  avatar: string
  alias: string
  name: string
  /** The glyph before the status text; the braille spinner replaces `●` while `spinning`. */
  mark: string
  spinning: boolean
  tone: Tone
  status: string
  task: string
  stats: string
  /** The task id this lane holds, for the collapsed line. */
  taskId: string
  adds: number
  dels: number
  rank: number
}

const tagOf = (row: LaneInfo) => (row.alias || (row.display || row.avatar).replace(/[^A-Za-z0-9]/g, "").slice(0, 2)).toUpperCase()

const verbOf = (task: string): string => {
  const kind = /^(\w[\w-]*):/.exec(task)?.[1] ?? ""
  return kind === "review" ? "reviewing" : kind === "test" ? "testing" : kind === "code" ? "coding" : kind === "investigation" ? "reading" : "working"
}

/** The words after a lane's glyph while it works: its verb, then the step count. */
function runningText(row: LaneInfo, task: SwarmTask | undefined): string {
  const verb = task && (task.phase === "rework" || task.phase === "conflict") ? taskMark(task).text : verbOf(row.task)
  return `${verb}${row.steps ? `  step ${row.steps}` : ""}`
}

const worth = (rows: LaneInfo[], phase: string) => rows.find((r) => r.phase === phase)

/**
 * The tiles to draw, in order: running lanes, then waiting or blocked ones, then lanes holding a
 * task, then idle ones in roster order. The chief and the clerk are not tiles (the chief is the
 * transcript). `folded` counts what is left out: lanes the cap cut, and the daemon's own `idle_more`.
 */
export function swarmTiles(rows: LaneInfo[], swarm: SwarmStatus | undefined, opts: { idleMore?: number; limit?: number; lineup?: LineupMember[] } = {}): { tiles: TileView[]; folded: { idle: number; busy: number } } {
  const limit = opts.limit ?? TILE_LIMIT
  const byAvatar = new Map<string, LaneInfo[]>()
  for (const row of rows) {
    if (row.role === "chief" || row.role === "clerk") continue
    byAvatar.set(row.avatar, [...(byAvatar.get(row.avatar) ?? []), row])
  }
  const holding = new Map<string, SwarmTask>()
  for (const t of swarm?.tasks ?? []) if (taskOwned(t) && !holding.has(t.owner)) holding.set(t.owner, t)
  const origin = new Map((opts.lineup ?? []).map((m) => [m.avatar, m.origin]))
  const all: TileView[] = []
  for (const [avatar, own] of byAvatar) {
    const row = own.find((r) => r.lane === "work") ?? own[0]!
    const running = worth(own, "running")
    const waiting = own.find((r) => r.waiting || r.phase === "waiting")
    const failed = worth(own, "failed")
    const paused = worth(own, "paused")
    const task = holding.get(avatar)
    let mark = "○", tone: Tone = "dim", status = "idle", rank = 3, spinning = false
    if (running) { mark = "●"; tone = "info"; status = runningText(running, task); rank = 0; spinning = true }
    else if (failed) { mark = "✕"; tone = "error"; status = failed.error || "failed"; rank = 1 }
    else if (paused) { mark = "‖"; tone = "warn"; status = "paused"; rank = 1 }
    else if (waiting) { mark = "◷"; tone = "warn"; status = `waiting: ${waiting.waiting || "a slot"}`; rank = 1 }
    else if (task) { const m = taskMark(task); mark = m.glyph; tone = m.tone; status = task.phase === "review" ? "submitted → review" : m.text; rank = 2 }
    const limitTone: Tone | "" = own.some((r) => r.spend_limit === "hard") ? "error" : own.some((r) => r.spend_limit === "soft") ? "warn" : ""
    if (limitTone && tone !== "error") tone = limitTone
    const spend = own.reduce((sum, r) => sum + (r.spend_usd ?? 0), 0)
    const unknown = own.some((r) => r.spend_unknown)
    const delta = task ? `+${task.adds} −${task.dels}  ${task.files} file${task.files === 1 ? "" : "s"}` : ""
    const cost = unknown ? "spend unknown" : spend > 0 ? money(spend) : ""
    all.push({
      avatar, alias: tagOf(row), name: `${row.display || avatar}${origin.get(avatar) === "user" ? " (yours)" : ""}`,
      mark, spinning, tone, status, task: task ? `${task.id} ${task.title}`.trim() : "—",
      stats: [delta, cost].filter(Boolean).join("  ") || "—", taskId: task?.id ?? "", adds: task?.adds ?? 0, dels: task?.dels ?? 0, rank,
    })
  }
  // Stable: roster order inside a rank.
  const ordered = all.map((t, i) => ({ t, i })).sort((a, b) => a.t.rank - b.t.rank || a.i - b.i).map((x) => x.t)
  const tiles = ordered.slice(0, limit)
  const cut = ordered.slice(limit)
  return { tiles, folded: { idle: cut.filter((t) => t.rank === 3).length + (opts.idleMore ?? 0), busy: cut.filter((t) => t.rank < 3).length } }
}

/** The line under the grid for lanes that are not tiles: `+9 idle lanes (/lane <name>)`. */
export function foldedLine(folded: { idle: number; busy: number }): string {
  const parts: string[] = []
  if (folded.busy) parts.push(`+${folded.busy} more busy lane${folded.busy === 1 ? "" : "s"}`)
  if (folded.idle) parts.push(`+${folded.idle} idle lane${folded.idle === 1 ? "" : "s"}`)
  return parts.length ? `${parts.join(" · ")} (/lane <name>)` : ""
}

/** One tile as four text rows of exactly `width` columns: a box in box-drawing characters. */
export function tileRows(tile: TileView, width: number, spin: string): { text: string; tone: Tone | "head" }[] {
  const inner = Math.max(4, width - 2)
  const cell = (text: string) => `│${clip(text, inner).padEnd(inner)}│`
  const title = clip(`${tile.alias} ${tile.name}`, inner - 2)
  const top = `┌ ${title} ${"─".repeat(Math.max(0, inner - [...title].length - 2))}┐`
  const glyph = tile.spinning ? spin : tile.mark
  return [
    { text: top, tone: "head" },
    { text: cell(` ${glyph} ${tile.status}`), tone: tile.tone },
    { text: cell(` ${tile.task}`), tone: "dim" },
    { text: cell(` ${tile.stats}`), tone: "dim" },
    { text: `└${"─".repeat(inner)}┘`, tone: "head" },
  ]
}

/** How many tiles fit on a row of `width` columns (each at least 26 wide, at most four). */
export function tilesPerRow(width: number): number {
  return Math.max(1, Math.min(4, Math.floor(width / 26)))
}

/** Rows the grid takes for `count` tiles. */
export const gridRows = (count: number, perRow: number) => Math.ceil(count / perRow) * 5

/** The collapsed grid under 24 rows: `AL ⠋ t2 +120−4 │ BO ✓ t1 │ …`, as many as fit, `+N` for the rest. */
export function summaryLine(tiles: TileView[], width: number, spin: string, extra = 0): string {
  const parts = tiles.map((t) => `${t.alias} ${t.spinning ? spin : t.mark}${t.taskId ? ` ${t.taskId}` : ""}${t.adds || t.dels ? ` +${t.adds}−${t.dels}` : ""}`)
  let out = ""
  let used = 0
  for (const part of parts) {
    const next = out ? `${out} │ ${part}` : part
    if ([...next].length > width - 8) break
    out = next
    used++
  }
  const more = parts.length - used + extra
  return more > 0 ? `${out}${out ? " │ " : ""}+${more}` : out
}

/** The merge-queue line: queued candidates first, then what is in flight, at most eight, with `(+N more)`. */
export function queueLine(swarm: SwarmStatus | undefined): string {
  if (!swarm) return "merge queue  —"
  const items: string[] = swarm.merge_queue.map((q) => `${q.task} ${q.owner || ""} ✓ ready`.replace(/ {2,}/g, " "))
  const queued = new Set(swarm.merge_queue.map((q) => q.task))
  const flight = swarm.tasks.filter((t) => !queued.has(t.id) && !SETTLED.includes(t.phase) && t.phase !== "queued")
    .sort((a, b) => order(b.phase) - order(a.phase))
  for (const t of flight) items.push(`${t.id} ${t.owner} ${taskMark(t).glyph} ${taskMark(t).text}`.replace(/ {2,}/g, " "))
  const total = swarm.queue_total + flight.length
  const shown = items.slice(0, QUEUE_SHOWN)
  const done = swarm.counts.integrated
  const merged = done ? `${done} merged` : ""
  if (!shown.length) return `merge queue  ${merged || "empty"}`
  const more = Math.max(0, total - shown.length)
  return `merge queue  ${shown.join(" · ")}${merged ? ` · ${merged}` : ""}   (+${more} more)`
}

const ORDER = ["coding", "rework", "review", "review_passed", "testing", "conflict", "merging", "merge_ready"]
const order = (phase: string) => ORDER.indexOf(phase)

/** `/queue`: the merge queue and every task of the window, one row each, capped. */
export function queueRows(swarm: SwarmStatus | undefined): string[] {
  if (!swarm) return ["No plan yet. Ask the chief for one."]
  const rows = [`Merge queue (${swarm.queue_total})`]
  if (!swarm.merge_queue.length) rows.push("  empty")
  swarm.merge_queue.forEach((q, i) => rows.push(`  ${i + 1}. ${q.task}  ${q.owner || "—"}  ready to merge`))
  rows.push("", `Integration  ${swarm.integration.branch || "—"} @ ${swarm.integration.head || "—"}  ${swarm.integration.ahead} task${swarm.integration.ahead === 1 ? "" : "s"} integrated`)
  if (swarm.test_command) rows.push(`Test command  ${swarm.test_command}`)
  return rows
}

/** `/plan`: the plan's tasks (a window of at most 64) with who has them and where they are. */
export function planRows(swarm: SwarmStatus | undefined): string[] {
  if (!swarm || swarm.task_count === 0) return ["No plan yet. Ask the chief for one."]
  const c = swarm.counts
  const rows = [`${swarm.task_count} task${swarm.task_count === 1 ? "" : "s"} · ${c.integrated} integrated · ${c.dropped} dropped`, ""]
  for (const t of swarm.tasks) {
    const m = taskMark(t)
    rows.push(`${m.glyph} ${t.id.padEnd(4)} ${(t.owner || "—").padEnd(14)} ${m.text.padEnd(16)} ${t.adds || t.dels ? `+${t.adds} −${t.dels} ${t.files}f  ` : ""}${t.title}`)
  }
  if (swarm.task_count > swarm.tasks.length) rows.push("", `… ${swarm.task_count - swarm.tasks.length} more not shown`)
  return rows
}

// ---- the land prompt (§8.7) ----

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** The land prompt's copy. No is the default everywhere. */
export function landCard(info: LandInfo): { title: string; lines: string[]; no: string; yes: string; keys: string } {
  const lines = [
    `${plural(info.tasks, "task")}, ${plural(info.commits, "commit")}, +${info.adds} −${info.dels} in ${plural(info.files, "file")}.${info.tested_on ? ` Tests passed on ${info.tested_on.slice(0, 7)}.` : ""}`,
    "Your working tree must be clean; koma will fast-forward only.",
  ]
  if (info.new_branch) lines.push(`${info.target} does not exist yet: it is created now, at the plan's base.`)
  if (info.target_is_default) lines.push(`⚠ This fast-forwards ${info.target}, your default branch. Nothing is pushed.`)
  return {
    title: `Land Ultracode's work onto ${info.target}?`,
    lines,
    no: `No, keep it on ${info.integration_branch}`,
    yes: "Yes, land it",
    keys: "Enter = No · y = Yes · Esc = No",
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

/** The one lane `/lane` opens, as a tile (not capped by the grid's twelve). */
export function laneTile(rows: LaneInfo[], swarm: SwarmStatus | undefined, avatar: string, lineup?: LineupMember[]): TileView | null {
  return swarmTiles(rows.filter((r) => r.avatar === avatar), swarm, { limit: 1, lineup }).tiles[0] ?? null
}

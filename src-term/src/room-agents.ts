import type { LaneInfo, LineupMember, SpendInfo, SwarmStatus, SwarmTask } from "./room-link.ts"
import type { Line } from "./room-turns.ts"
import { clip, type Tone } from "./room-status.ts"
import { money } from "./room-budget.ts"
import { taskMark, taskWord } from "./room-swarm.ts"

/**
 * The approved /ultra layouts as plain data: the agents box, the changes box and the widths of the
 * columns. Every function here is pure; the views mount only text rows, so the number of native
 * renderables does not depend on how many lanes are defined or how long the chat is.
 */

/** /ultra is for wide terminals. Below either number the room shows one screen whose Esc goes back to the coding agent (no collapsed layout). */
export const MIN_WIDTH = 110
export const MIN_HEIGHT = 24

export const tooSmall = (width: number, height: number) => width < MIN_WIDTH || height < MIN_HEIGHT

/** The one line shown instead of the layout on a terminal that is too small. */
export const SMALL_LINE = `Widen the terminal (${MIN_WIDTH}x${MIN_HEIGHT} or more) for /ultra, or press Esc to go back to the coding agent.`

/** The lines of the /ultra too-small screen. */
export function tooSmallLines(width: number, height: number): string[] {
  return [
    `/ultra needs a terminal at least ${MIN_WIDTH} columns wide and ${MIN_HEIGHT} rows tall.`,
    `This one is ${width}x${height}.`,
    "",
    "Widen the terminal, or press Esc to go back to the coding agent.",
    "The room keeps working; /ultra brings you back to it.",
  ]
}

/** Rows of the changes box's content: the six newest files, never more, never scrolling. */
export const CHANGE_ROWS = 6

/** Casual: the chat (A, about 70%) and the sidebar. */
export function casualWidths(width: number): { chat: number; side: number } {
  const side = Math.max(28, Math.min(44, Math.round(width * 0.3)))
  return { chat: Math.max(1, width - side), side }
}

/** Ultracode: the chat (about 55%), the agents box and the goal box. */
export function swarmWidths(width: number): { chat: number; agents: number; goal: number } {
  const chat = Math.max(40, Math.min(Math.round(width * 0.55), width - 30 - 24))
  const rest = width - chat
  const agents = Math.max(30, Math.min(36, Math.round(rest * 0.55)))
  return { chat, agents, goal: Math.max(1, rest - agents) }
}

/** A coloured piece of a text row. `head` is the dim ink of borders and dividers. */
export type Seg = { text: string; tone: Tone | "fg" }

const BOTS = ["chief", "clerk", "code-reviewer", "code-tester"]
const SETTLED = ["integrated", "dropped"]

export type AgentRow = {
  avatar: string
  name: string
  bot: boolean
  glyph: string
  spinning: boolean
  tone: Tone
  state: string
  spend: string
  spendTone: Tone
  /** The second line of a coder: its task. */
  sub: string
}

/** `coder-alice` reads `alice`, `code-reviewer` reads `reviewer`; `coder` stays. */
export const shortName = (avatar: string) => avatar.replace(/^code(?:r)?-/, "")

/** The first task an avatar holds that is not settled, else its newest integrated one. */
function taskOf(swarm: SwarmStatus | undefined, avatar: string): SwarmTask | undefined {
  const own = (swarm?.tasks ?? []).filter((t) => t.owner === avatar)
  return own.find((t) => !SETTLED.includes(t.phase)) ?? [...own].reverse().find((t) => t.phase === "integrated")
}

/** The task a reviewer or tester is on: the first task in its phase. */
function checking(swarm: SwarmStatus | undefined, phase: string): SwarmTask | undefined {
  return (swarm?.tasks ?? []).find((t) => t.phase === phase)
}

const taskKind = (task: string) => /^(\w[\w-]*):\s*/.exec(task)?.[1] ?? ""
const plainTask = (task: string) => task.replace(/^\w[\w-]*:\s*/, "")

/** What a lane's state reads as for the box: `code`, `edit`, `idle`. */
function laneState(rows: LaneInfo[], role: string, task: SwarmTask | undefined, ultra: boolean, swarm: SwarmStatus | undefined): { glyph: string; spinning: boolean; tone: Tone; state: string } {
  const running = rows.find((r) => r.phase === "running")
  const failed = rows.find((r) => r.phase === "failed")
  const paused = rows.find((r) => r.phase === "paused")
  const waiting = rows.find((r) => r.waiting || r.phase === "waiting")
  const done = rows.find((r) => r.phase === "done" || r.phase === "submitted")
  const held = rows.some((r) => r.held) || Boolean(task?.held)
  const word = task ? `${task.id} ${taskWord(task)}` : ""
  if (role === "code-reviewer" || role === "code-tester") {
    const phase = role === "code-reviewer" ? "review" : "testing"
    const on = running ? checking(swarm, phase) : undefined
    if (running) return { glyph: "", spinning: true, tone: "info", state: on ? `${on.id}${on.round ? ` r${on.round}` : ""}` : "work" }
  }
  if (failed && !running) return { glyph: "✕", spinning: false, tone: "error", state: "failed" }
  if (held) return { glyph: "‖", spinning: false, tone: "warn", state: "held" }
  if (running) {
    if (role === "chief") return { glyph: "", spinning: true, tone: "info", state: "talk" }
    if (role === "clerk") return { glyph: "", spinning: true, tone: "info", state: "note" }
    if (ultra && task) return { glyph: "", spinning: true, tone: "info", state: `${task.id} ${task.phase === "queued" ? "code" : taskWord(task)}` }
    return { glyph: "", spinning: true, tone: "info", state: clip(running.last_tool || taskKind(running.task) || "work", 8) }
  }
  if (paused) return { glyph: "‖", spinning: false, tone: "warn", state: "paused" }
  if (waiting) return { glyph: "◷", spinning: false, tone: "warn", state: ultra && task ? word : waiting.waiting?.startsWith("coding") ? "queue" : "wait" }
  if (ultra && task) {
    const m = taskMark(task)
    return { glyph: m.glyph, spinning: false, tone: m.tone, state: task.phase === "integrated" ? `${task.id} done` : word }
  }
  if (done) return { glyph: "✓", spinning: false, tone: "success", state: "done" }
  return { glyph: "·", spinning: false, tone: "dim", state: "idle" }
}

/** The rows of the agents box: bots in a fixed order, then coders (preset first, then the user's). */
export function agentRows(table: LaneInfo[], lineup: LineupMember[] | undefined, swarm: SwarmStatus | undefined, ultra: boolean): { bots: AgentRow[]; coders: AgentRow[] } {
  type Entry = { avatar: string; role: string; rank: number; user: boolean; rows: LaneInfo[] }
  const entries = new Map<string, Entry>()
  ;(lineup ?? []).forEach((m, i) => entries.set(m.avatar, { avatar: m.avatar, role: m.role, rank: i, user: m.origin === "user", rows: [] }))
  table.forEach((row, i) => {
    const entry = entries.get(row.avatar) ?? { avatar: row.avatar, role: row.role, rank: 100000 + i, user: false, rows: [] }
    entry.rows.push(row)
    entries.set(row.avatar, entry)
  })
  // The chief and the clerk are always on the box, even before the first status frame.
  for (const [i, role] of ["chief", "clerk"].entries()) if (![...entries.values()].some((e) => e.role === role)) entries.set(role, { avatar: role, role, rank: -10 + i, user: false, rows: [] })
  const build = (entry: Entry): AgentRow => {
    const task = ultra && !BOTS.includes(entry.role) ? taskOf(swarm, entry.avatar) : undefined
    const state = laneState(entry.rows, entry.role, task, ultra, swarm)
    const spend = entry.rows.reduce((sum, r) => sum + (r.spend_usd ?? 0), 0)
    const unknown = entry.rows.some((r) => r.spend_unknown)
    const limit = entry.rows.some((r) => r.spend_limit === "hard") ? "error" : entry.rows.some((r) => r.spend_limit === "soft") ? "warn" : "dim"
    const live = entry.rows.find((r) => r.phase === "running") ?? entry.rows.find((r) => r.lane === "work") ?? entry.rows[0]
    let sub = ""
    if (!BOTS.includes(entry.role)) {
      if (ultra) sub = task ? [clip(task.title, 40), task.round > 0 ? `r${task.round}` : live?.steps ? `s${live.steps}` : ""].filter(Boolean).join(" · ") : ""
      else sub = live ? plainTask(live.task) : ""
    }
    return {
      avatar: entry.avatar, name: shortName(entry.avatar), bot: BOTS.includes(entry.role), ...state,
      spend: unknown ? "$?" : spend === 0 && /(^| )wait$/.test(state.state) ? "—" : money(spend), spendTone: limit as Tone, sub,
    }
  }
  const all = [...entries.values()]
  const bots = all.filter((e) => BOTS.includes(e.role)).sort((a, b) => BOTS.indexOf(a.role) - BOTS.indexOf(b.role) || a.rank - b.rank).map(build)
  const coders = all.filter((e) => !BOTS.includes(e.role)).sort((a, b) => Number(a.user) - Number(b.user) || a.rank - b.rank).map(build)
  return { bots, coders }
}

/** The total in the box title: the goal's spend when the status frame has it, else what the lanes add up to. */
export function agentsTitle(spend: SpendInfo | null | undefined, table: LaneInfo[]): string {
  if (spend) {
    if (spend.total.unpriced_calls > 0 && spend.total.usd === 0) return "agents · spend unknown"
    return `agents · ${money(spend.total.usd)}`
  }
  return `agents · ${money(table.reduce((sum, r) => sum + (r.spend_usd ?? 0), 0))}`
}

/** The pinned last line: `no limit · /budget`, or `$x / $y`, amber near the limit and red at it. */
export function limitLine(spend: SpendInfo | null | undefined): Seg {
  const limit = spend?.hard ?? spend?.soft
  if (!spend || limit === undefined) return { text: "no limit · /budget", tone: "dim" }
  const used = spend.total.usd
  const tone: Tone = spend.banner?.tone === "hard" || (spend.hard !== undefined && used >= spend.hard) ? "error" : spend.banner?.tone === "soft" || used >= limit * 0.8 ? "warn" : "dim"
  return { text: `${money(used)} / ${money(limit)}`, tone }
}

/** Column widths of the agents box for rows of `inner` characters. */
export function agentCols(rows: AgentRow[], inner: number): { name: number; spend: number } {
  const spend = Math.max(5, ...rows.map((r) => [...r.spend].length))
  const wanted = Math.max(4, ...rows.map((r) => [...r.name].length))
  return { name: Math.max(3, Math.min(wanted, 9, inner - 2 - 1 - 1 - spend - 4)), spend }
}

/** The first line of a row: `⠋ alice   t2 code $0.84`, exactly `inner` characters. */
export function agentLine(row: AgentRow, inner: number, cols: { name: number; spend: number }, spin: string): Seg[] {
  const state = Math.max(0, inner - 2 - cols.name - 1 - 1 - cols.spend)
  return [
    { text: row.spinning ? spin : row.glyph, tone: row.tone },
    { text: ` ${clip(row.name, cols.name).padEnd(cols.name)} `, tone: "fg" },
    { text: clip(row.state, state).padEnd(state), tone: row.tone === "dim" ? "dim" : "fg" },
    { text: ` ${row.spend.padStart(cols.spend)}`, tone: row.spendTone },
  ]
}

/** The coder's second line: its task, indented under the name. */
export function agentSub(row: AgentRow, inner: number): Seg[] {
  return [{ text: `  ${clip(row.sub, Math.max(0, inner - 2))}`, tone: "dim" }]
}

/** What `/lane <name>` heads its screen with. */
export type LaneCard = { name: string; mark: string; status: string; task: string; stats: string; /** Why the lane has not started, in full (`coding lanes 1/1`). Absent when it runs. */ waits?: string }

/** The one lane `/lane` opens, as a card; null when no lane has that avatar. */
export function laneCard(table: LaneInfo[], lineup: LineupMember[] | undefined, swarm: SwarmStatus | undefined, avatar: string, ultra: boolean): LaneCard | null {
  const rows = agentRows(table, lineup, swarm, ultra)
  const row = [...rows.bots, ...rows.coders].find((r) => r.avatar === avatar)
  const waits = table.find((r) => r.avatar === avatar && r.waiting)?.waiting
  return row ? { name: row.name, mark: row.glyph, status: row.state, task: row.sub || "—", stats: row.spend, ...(waits ? { waits } : {}) } : null
}

/** The coder lines that fit: the window and what is left below it. `top` is clamped to a real start. */
export function coderWindow(count: number, slots: number, top: number): { start: number; shown: number; below: number; above: number } {
  const shown = Math.max(0, Math.min(count, slots))
  const start = Math.max(0, Math.min(top, count - shown))
  return { start, shown, below: Math.max(0, count - start - shown), above: start }
}

/** Rows a coder takes in the box: its line, and a second one only when it has a task to show. */
export const coderHeight = (row: AgentRow): number => (row.sub ? 2 : 1)

/**
 * The coders that fit in `room` rows, from the wheel's `top` (clamped so the last window is full).
 * A coder with nothing to say is one row; no blank line is left under it.
 */
export function coderFit(coders: AgentRow[], room: number, top: number): { start: number; shown: number; below: number; above: number } {
  const budget = Math.max(0, room)
  // The first start from which everything after it fits: scrolling further down shows nothing new.
  let last = coders.length
  let used = 0
  while (last > 0 && used + coderHeight(coders[last - 1]!) <= budget) { last--; used += coderHeight(coders[last]!) }
  const start = Math.max(0, Math.min(top, last))
  let shown = 0
  used = 0
  while (start + shown < coders.length && used + coderHeight(coders[start + shown]!) <= budget) { used += coderHeight(coders[start + shown]!); shown++ }
  return { start, shown, below: Math.max(0, coders.length - start - shown), above: start }
}

// ---- the changes box ----

export type ChangeRow = { coder: string; task: string; file: string; adds: number; dels: number; deleted: boolean; /** The holder task's repo (short name). Only with several repos. */ repo?: string }

const linesOf = (text: unknown) => (typeof text === "string" && text.length ? text.split("\n").length - (text.endsWith("\n") ? 1 : 0) : 0)

type Touch = { path: string; adds: number; dels: number; deleted: boolean }
const seen = new WeakMap<object, Touch | null>()

/** What one finished write, edit or delete call did to which file. Cached per item: its args are parsed once. */
function touchOf(item: { name: string; args: string; result?: { ok: boolean } }): Touch | null {
  if (!item.result?.ok) return null
  if (item.name !== "write" && item.name !== "edit" && item.name !== "delete") return null
  const cached = seen.get(item)
  if (cached !== undefined) return cached
  let out: Touch | null = null
  try {
    const args = JSON.parse(item.args) as Record<string, unknown>
    const path = typeof args.path === "string" ? args.path.replace(/^\.\//, "") : ""
    if (path) out = item.name === "write" ? { path, adds: linesOf(args.content), dels: 0, deleted: false } : item.name === "edit" ? { path, adds: linesOf(args.new), dels: linesOf(args.old), deleted: false } : { path, adds: 0, dels: 0, deleted: true }
  } catch {
    out = null
  }
  seen.set(item, out)
  return out
}

/** How many of the newest messages are read for edits. */
const SCAN = 400

/**
 * The six newest files lanes changed, newest first. A file edited again by the same author is one
 * row with its totals. Read from the finished write/edit/delete calls in the transcript, so the
 * daemon sends nothing extra and nothing here outlives the transcript's own cap.
 */
export function changeRows(lines: Line[], swarm?: SwarmStatus): ChangeRow[] {
  const out = new Map<string, ChangeRow>()
  const holder = new Map<string, string>()
  const several = (swarm?.repos?.length ?? 0) > 1
  const repoOf = new Map<string, string>()
  for (const t of swarm?.tasks ?? []) {
    if (t.owner && !SETTLED.includes(t.phase) && !holder.has(t.owner)) {
      holder.set(t.owner, t.id)
      if (several && t.repo) repoOf.set(t.owner, swarm!.repos!.find((r) => r.repo === t.repo)?.short || t.repo.split("/").filter(Boolean).pop() || t.repo)
    }
  }
  const from = Math.max(0, lines.length - SCAN)
  for (let i = lines.length - 1; i >= from; i--) {
    const line = lines[i]!
    if (line.author === "you") continue
    for (let j = line.items.length - 1; j >= 0; j--) {
      const item = line.items[j]!
      if (item.kind !== "tool") continue
      const touch = touchOf(item)
      if (!touch) continue
      const key = `${line.author}\0${touch.path}`
      const row = out.get(key)
      if (row) { row.adds += touch.adds; row.dels += touch.dels; row.deleted ||= touch.deleted }
      else out.set(key, { coder: shortName(line.author), task: holder.get(line.author) ?? "", file: touch.path, adds: touch.adds, dels: touch.dels, deleted: touch.deleted, ...(repoOf.has(line.author) ? { repo: repoOf.get(line.author) } : {}) })
    }
  }
  return [...out.values()].slice(0, CHANGE_ROWS)
}

const base = (path: string) => path.slice(path.lastIndexOf("/") + 1) || path

/** The tail of a path: `…/auth/refresh.ts`, so the file name always shows. */
export function tailPath(path: string, width: number): string {
  const chars = [...path]
  if (chars.length <= width) return path
  return width <= 1 ? "…" : `…${chars.slice(chars.length - (width - 1)).join("")}`
}

/** One changes row of `inner` characters. Casual: `coder login.tsx +14−2`. Ultracode: `alice t2 src/auth/refresh.ts +12 −1`; with several repos `alice t2 player · src/auth/refresh.ts +12 −1`. */
export function changeLine(row: ChangeRow, inner: number, swarm: boolean, nameW: number): Seg[] {
  const delta = row.deleted ? "deleted" : swarm ? `+${row.adds} −${row.dels}` : `+${row.adds}−${row.dels}`
  const where = swarm && row.repo ? `${tailPath(row.repo, 10)} · ` : ""
  const head = `${clip(row.coder, nameW).padEnd(nameW)} ${swarm ? `${row.task.padEnd(3)} ${where}` : ""}`
  const room = Math.max(1, inner - [...head].length - [...delta].length - 1)
  const file = swarm ? tailPath(row.file, room) : clip(base(row.file), room)
  const gap = Math.max(1, inner - [...head].length - [...file].length - [...delta].length)
  return [
    { text: head, tone: "fg" },
    { text: file, tone: "fg" },
    { text: " ".repeat(gap), tone: "dim" },
    { text: delta, tone: row.deleted ? "warn" : "success" },
  ]
}

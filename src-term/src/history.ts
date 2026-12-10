/**
 * The mounted transcript is bounded in row units and in rendered weight.
 * A row is one user band or one assistant card with its markdown and tool cards.
 *
 * Measured in the real app (production build, 8 MB of history, 6 rows per turn):
 * footprint is about 82.7 MB + 0.236 MB per mounted row. A row with a fenced code
 * block costs about three times a plain row, so it counts as `CODE_ROW_COST` units.
 * 48 units at the tail cost about 11 MB; 72 units scrolled back about 17 MB.
 * `KOMA_TERM_WINDOW_ROWS` overrides the tail units (at least `MIN_TAIL_ROWS`);
 * mount and page units follow it.
 */
export const CODE_ROW_COST = 3
/** Smallest tail budget: two halves of it must each hold one code row, or paging could unmount its own anchor. */
const MIN_TAIL_ROWS = CODE_ROW_COST * 2
export const CHAT_TAIL_ROWS = Math.max(MIN_TAIL_ROWS, positiveInt(process.env.KOMA_TERM_WINDOW_ROWS) ?? 48)
/** Row units mounted while scrolled back: the tail plus one page. */
export const CHAT_MOUNT_ROWS = Math.ceil(CHAT_TAIL_ROWS * 1.5)
/** Row units one scroll page moves the window by. */
export const CHAT_PAGE_ROWS = Math.max(1, Math.ceil(CHAT_TAIL_ROWS / 2))
/** Rendered-weight budget for the tail, in UTF-16 units. `KOMA_TERM_WINDOW_BYTES` overrides it. */
export const CHAT_WINDOW_BYTES = positiveInt(process.env.KOMA_TERM_WINDOW_BYTES) ?? 384 * 1024

export type WindowBudget = {
  tailRows: number
  mountRows: number
  pageRows: number
  tailBytes: number
  mountBytes: number
}

const FULL_BUDGET: WindowBudget = budget(1)
const REDUCED_BUDGET: WindowBudget = budget(2)

/** Window budgets. Memory pressure halves rows and bytes. One object per mode, so it is a stable prop. */
export function windowBudget(reduced = false): WindowBudget {
  return reduced ? REDUCED_BUDGET : FULL_BUDGET
}

/**
 * One budget. A page always holds the heaviest single row and the mount holds the
 * tail plus a page, so a page back never unmounts the row it anchored on.
 */
function budget(divisor: number): WindowBudget {
  const tailRows = Math.max(CODE_ROW_COST, Math.floor(CHAT_TAIL_ROWS / divisor))
  const pageRows = Math.max(CODE_ROW_COST, Math.floor(CHAT_PAGE_ROWS / divisor))
  const tailBytes = Math.max(1, Math.floor(CHAT_WINDOW_BYTES / divisor))
  return {
    tailRows,
    mountRows: Math.max(tailRows + pageRows, Math.floor(CHAT_MOUNT_ROWS / divisor)),
    pageRows,
    tailBytes,
    mountBytes: Math.floor(tailBytes * 1.5),
  }
}

function weightOf(row: HistoryRow): number {
  return row.weight ?? 0
}

/** Row units of one row: 1, or `CODE_ROW_COST` for a row with a fenced code block. */
export function rowCost(row: HistoryRow): number {
  return row.cost ?? 1
}

/**
 * First row of the tail window: at most `maxRows` row units and `bytes` rendered weight.
 * The newest row always mounts, however heavy. The window may start inside a turn.
 */
export function tailFrom(rows: readonly HistoryRow[], maxRows = CHAT_TAIL_ROWS, bytes = CHAT_WINDOW_BYTES): number {
  const want = Math.max(1, Math.floor(maxRows) || 1)
  let weight = 0
  let units = 0
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i]!
    const cost = rowCost(row)
    const heft = weightOf(row)
    if (i < rows.length - 1 && (units + cost > want || weight + heft > bytes)) return i + 1
    weight += heft
    units += cost
  }
  return 0
}

/**
 * Exclusive row boundary for a forward window of `maxRows` row units and `bytes` rendered weight.
 * The first row always fits. One row counts at most a third of `bytes`: a page back crosses
 * at most half the tail budget (a third of the mount budget) plus one forced row, so a row
 * heavier than the whole budget above the window cannot push out the row a page anchored on.
 */
export function windowEnd(rows: readonly HistoryRow[], from: number, maxRows = CHAT_MOUNT_ROWS, bytes = Infinity): number {
  const start = Math.max(0, from)
  const cap = bytes / 3
  let weight = 0
  let units = 0
  for (let i = start; i < rows.length; i++) {
    const row = rows[i]!
    const cost = rowCost(row)
    const heft = Math.min(cap, weightOf(row))
    if (i > start && (units + cost > maxRows || weight + heft > bytes)) return i
    weight += heft
    units += cost
  }
  return rows.length
}

/**
 * Slot for each mounted turn. A turn that was already on screen keeps its slot,
 * so the native widget is updated in place. A turn that enters takes a free slot.
 */
export function assignSlots(previous: ReadonlyMap<number, number>, indexes: readonly number[]): Map<number, number> {
  const next = new Map<number, number>()
  const used = new Set<number>()
  for (const index of indexes) {
    const slot = previous.get(index)
    if (slot === undefined || used.has(slot)) continue
    next.set(index, slot)
    used.add(slot)
  }
  let slot = 0
  for (const index of indexes) {
    if (next.has(index)) continue
    while (used.has(slot)) slot++
    next.set(index, slot)
    used.add(slot)
    slot++
  }
  return next
}

/**
 * Move the window start by up to `step` row units, crossing at most half of `bytes`
 * rendered weight. Always moves one row when one is there.
 */
export function shiftWindow(rows: readonly HistoryRow[], from: number, direction: -1 | 1, step = CHAT_PAGE_ROWS, bytes = Infinity): number {
  if (rows.length === 0) return 0
  let at = Math.min(Math.max(0, from), rows.length - 1)
  let crossed = 0
  let units = 0
  for (let n = 0; ; n++) {
    const next = at + direction
    if (next < 0 || next >= rows.length) break
    const row = rows[direction < 0 ? next : at]!
    crossed += weightOf(row)
    units += rowCost(row)
    if (n > 0 && (units > step || crossed > bytes / 2)) break
    at = next
  }
  return at
}

const sizes = new WeakMap<object, number>()

/** Content weight of one message. Cached per message object, so a snapshot never rescans history. */
export function messageSize(message: SnapshotMessage): number {
  const cached = sizes.get(message)
  if (cached !== undefined) return cached
  let size = (message.content?.length ?? 0) + (message.reasoning?.length ?? 0) + (message.attachments?.length ?? 0) * 256
  for (const call of message.tool_calls ?? []) size += (call.function?.name?.length ?? 0) + (call.function?.arguments?.length ?? 0)
  sizes.set(message, size)
  return size
}

const costs = new WeakMap<object, number>()

/** Row units of one message, cached per message object like `messageSize`. */
function messageCost(message: SnapshotMessage): number {
  const cached = costs.get(message)
  if (cached !== undefined) return cached
  const content = message.content ?? ""
  const cost = content.includes("```") || content.includes("~~~") ? CODE_ROW_COST : 1
  costs.set(message, cost)
  return cost
}

function positiveInt(raw: string | undefined): number | null {
  const n = Number(raw)
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : null
}

const SHELL_MARK = "\u2064"
const BASH_NUDGE_MARK = "\u2061"
const EXT_PROMPT_MARK = "\u2060\u2060"

export type HistoryRow = {
  role: string
  content: string
  /** Absolute index in the daemon's history (loaded base + local index). Stable across appends and pages. */
  sourceIndex: number
  /** Content weight of this row plus the tool results that follow it. */
  size?: number
  /**
   * Rendered weight: content, reasoning and tool-call arguments of this row.
   * Tool results are drawn only when a card opens, and then capped, so they do not count.
   */
  weight?: number
  /** Row units for the mount budget: `CODE_ROW_COST` when the content has a fenced code block, else 1. */
  cost?: number
}

type SnapshotMessage = {
  role: string
  content?: string
  reasoning?: string
  attachments?: readonly unknown[]
  tool_calls?: readonly { function?: { name?: string; arguments?: string } }[]
}

/**
 * Rows the transcript can draw. Tool results stay on the assistant card.
 * `base` is the absolute history index of `messages[0]`, so `sourceIndex` is absolute.
 */
export function historyRows(messages: readonly SnapshotMessage[], base = 0): HistoryRow[] {
  const rows: HistoryRow[] = []
  messages.forEach((message, i) => {
    const sourceIndex = base + i
    if (message.role === "system") return
    if (message.role === "tool") {
      const owner = rows[rows.length - 1]
      if (owner) owner.size = (owner.size ?? 0) + messageSize(message)
      return
    }
    const weight = messageSize(message)
    rows.push({ role: message.role, content: message.content ?? "", sourceIndex, size: weight, weight, cost: messageCost(message) })
  })
  return rows
}

/**
 * For each row, the `sourceIndex` of the row that opens its transcript group:
 * the nearest user row at or before it, as the transcript groups turns.
 * Rows before the first user row belong to the first row. A turn keeps this
 * index even when its head is not mounted.
 */
export function turnOwners(rows: readonly HistoryRow[]): number[] {
  const owners = new Array<number>(rows.length)
  let owner = rows[0]?.sourceIndex ?? 0
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i]!
    if (row.role === "user") owner = row.sourceIndex
    owners[i] = owner
  }
  return owners
}

/** A turn starts at a plain user prompt. Shell lines and bash nudges stay with the turn they follow. */
export function isTurnStart(row: HistoryRow): boolean {
  if (row.role !== "user") return false
  const content = row.content
  if (content.startsWith(SHELL_MARK) || content.startsWith(BASH_NUDGE_MARK) || content.startsWith(EXT_PROMPT_MARK)) {
    return false
  }
  return true
}

export function countTurns(rows: readonly HistoryRow[]): number {
  let n = 0
  for (const row of rows) if (isTurnStart(row)) n++
  return n
}

/**
 * Next mount index when the transcript array is replaced.
 * Following the tail, a session switch or an empty history snaps to the tail window.
 * Any other update keeps the anchor row by its `sourceIndex`.
 */
export function nextRenderFrom(
  prev: readonly HistoryRow[],
  next: readonly HistoryRow[],
  from: number,
  stick: boolean,
  sessionChanged: boolean,
  tailRows = CHAT_TAIL_ROWS,
  bytes = CHAT_WINDOW_BYTES,
): number {
  if (sessionChanged || stick || next.length === 0) return tailFrom(next, tailRows, bytes)
  const anchor = prev[from]
  if (anchor == null) return Math.min(Math.max(0, from), Math.max(0, next.length - 1))
  const found = next.findIndex((row) => row.sourceIndex === anchor.sourceIndex)
  if (found >= 0) return found
  return tailFrom(next, tailRows, bytes)
}

// ─── loaded history range ────────────────────────────────────────────────────
//
// With a `history_window` daemon the client holds one contiguous range of each
// session's messages, never the whole history. Snapshots carry the tail; older and
// newer ranges arrive as `GetHistory` pages while the reader scrolls.

const MIB = 1024 * 1024
/**
 * Most message content (`messageSize`, tool results included) one session may hold,
 * apart from the mounted window and its one-page margins. `KOMA_TERM_LOADED_BYTES` overrides it.
 */
export const LOADED_BYTES = positiveInt(process.env.KOMA_TERM_LOADED_BYTES) ?? 3 * MIB
/**
 * The tail every full snapshot carries (`sync.history_window` on Attach). It covers the
 * mounted tail (`CHAT_TAIL_ROWS`, `CHAT_WINDOW_BYTES`) plus a margin; older rows page in.
 * Every full snapshot is parsed whole, so this sets the startup peak and the cost of each
 * resync while a reply streams. Measured at 30 MB of history (production build): 1.5 MiB
 * peaked at 96-104 MB in the first seconds.
 */
export const ATTACH_TAIL_MESSAGES = 160
export const ATTACH_TAIL_BYTES = 512 * 1024
/**
 * A loaded tool result is a preview: at most `TOOL_PREVIEW_LINES` lines and
 * `TOOL_PREVIEW_CHARS` UTF-16 units, cut at ingest (`toolPreview` in `protocol.ts`).
 * The card draws at most 14 lines of it, so the rest of a result (up to 200,000
 * characters each) is never read by the client.
 */
export const TOOL_PREVIEW_LINES = 16
export const TOOL_PREVIEW_CHARS = 4096
/** One `GetHistory` page while scrolling and while streaming `/select`. */
export const PAGE_MESSAGES = 200
export const PAGE_BYTES = 512 * 1024

/** A loaded range: `messages` is the absolute range [base, base + messages.length) of `total`. */
export type LoadedRange<M extends SnapshotMessage = SnapshotMessage> = {
  base: number
  total: number
  messages: M[]
}

/** Message content held by a range, tool results included. */
export function loadedBytes(range: { messages: readonly SnapshotMessage[] }): number {
  let bytes = 0
  for (const message of range.messages) bytes += messageSize(message)
  return bytes
}

/** The newest part of the history is not loaded: the reader scrolled far back. */
export function isDetached(range: { base: number; total: number; messages: readonly unknown[] }): boolean {
  return range.base + range.messages.length < range.total
}

/**
 * Drop messages outside [keepFrom, keepTo) until the range holds at most `budget`
 * bytes. The side farther from the kept window goes first: the head while following
 * the tail, the newest part while reading far back (which detaches the view).
 * The head never stops on a tool result; the newest part goes a whole call at a time.
 * Returns `range` itself when nothing is dropped.
 */
export function trimLoaded<R extends LoadedRange>(range: R, keepFrom: number, keepTo: number, budget = LOADED_BYTES): R {
  const messages = range.messages
  if (messages.length <= 1) return range
  let bytes = loadedBytes(range)
  if (bytes <= budget) return range
  const loadedEnd = range.base + messages.length
  // Local indexes: the window kept is [keepLo, keepHi), the range kept is [start, stop).
  const keepLo = Math.max(range.base, Math.min(keepFrom, loadedEnd)) - range.base
  const keepHi = Math.max(keepLo + range.base, Math.min(keepTo, loadedEnd)) - range.base
  let start = 0
  let stop = messages.length
  // The new start after dropping the head message and the tool results that would lead.
  const head = (): number | null => {
    let next = start + 1
    while (next < stop && messages[next]!.role === "tool") next++
    return next > keepLo || next >= stop ? null : next
  }
  // The new stop after dropping the last call: its trailing tool results and the message that made them.
  const tail = (): number | null => {
    let cut = stop - 1
    while (cut > start && messages[cut]!.role === "tool") cut--
    return cut < keepHi || cut <= start ? null : cut
  }
  while (bytes > budget) {
    const headFirst = keepLo - start >= stop - keepHi
    const next = headFirst ? head() : null
    const cut = next == null ? tail() : null
    if (next != null) {
      for (let i = start; i < next; i++) bytes -= messageSize(messages[i]!)
      start = next
    } else if (cut != null) {
      for (let i = cut; i < stop; i++) bytes -= messageSize(messages[i]!)
      stop = cut
    } else if (!headFirst) {
      const late = head()
      if (late == null) break
      for (let i = start; i < late; i++) bytes -= messageSize(messages[i]!)
      start = late
    } else break
  }
  if (start === 0 && stop === messages.length) return range
  return { ...range, base: range.base + start, messages: messages.slice(start, stop) }
}

/**
 * The absolute range a mounted window [from, end) of `rows` must keep loaded: the
 * window plus a margin on each side of at most one page (`pageRows` units) and half of
 * `bytes` of content, tool results included. Each margin holds at least one row when
 * one is loaded, however heavy: with a zero margin a page that lands next to the
 * window would be trimmed again before the window moves into it, and paging would
 * never progress. `loadedEnd` is the absolute end of the loaded range.
 */
export function keepRange(rows: readonly HistoryRow[], from: number, end: number, loadedEnd: number, pageRows = CHAT_PAGE_ROWS, bytes = CHAT_WINDOW_BYTES): { keepFrom: number; keepTo: number } {
  if (rows.length === 0) return { keepFrom: loadedEnd, keepTo: loadedEnd }
  const first = Math.min(Math.max(0, from), rows.length - 1)
  const last = Math.min(Math.max(first + 1, end), rows.length)
  const cap = bytes / 2
  let before = first
  for (let units = 0, size = 0; before > 0; before--) {
    const row = rows[before - 1]!
    units += rowCost(row)
    size += row.size ?? weightOf(row)
    if (before < first && (units > pageRows || size > cap)) break
  }
  let after = last
  for (let units = 0, size = 0; after < rows.length; after++) {
    const row = rows[after]!
    units += rowCost(row)
    size += row.size ?? weightOf(row)
    if (after > last && (units > pageRows || size > cap)) break
  }
  return { keepFrom: rows[before]!.sourceIndex, keepTo: rows[after]?.sourceIndex ?? loadedEnd }
}

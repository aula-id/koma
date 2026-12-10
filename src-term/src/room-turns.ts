import type { Audience, LanePart, RoomFrame } from "./room-link.ts"

/** One piece of a message, in the order the lane produced it. */
export type Item =
  | { kind: "text"; text: string; streaming?: boolean; to?: Audience }
  | { kind: "reasoning"; text: string; streaming?: boolean; to?: Audience }
  | { kind: "tool"; id: string; name: string; args: string; result?: { ok: boolean; text: string }; to?: Audience }

/**
 * One message in the room. A lane's consecutive pieces fold into one message, so a turn
 * with thinking, tool calls and a reply reads as one block, not a line per model step.
 */
export type Line = { id: string; author: string; lane?: string; items: Item[] }

const MERGE_LIMIT = 200

export function say(author: string, text: string, lane?: string, to?: Audience): Line {
  return { id: crypto.randomUUID(), author, lane, items: [{ kind: "text", text, to }] }
}

/** True for a message the user typed. */
export function isYou(line: Line): boolean {
  return line.author === "you"
}

/** Plain text of a message, for search and tests. */
export function plain(line: Line): string {
  return line.items.map((item) => item.kind === "tool" ? `${item.name} ${item.args}` : item.text).join("\n")
}

function append(lines: Line[], author: string, lane: string, item: Item): Line[] {
  const last = lines[lines.length - 1]
  if (last && last.author === author && last.lane === lane && !isYou(last)) {
    const items = [...last.items]
    const tail = items[items.length - 1]
    // Text that arrives right after text of the same turn joins it.
    if (item.kind === "text" && !item.streaming && tail?.kind === "text" && !tail.streaming) items[items.length - 1] = { kind: "text", text: `${tail.text}\n\n${item.text}` }
    else items.push(item)
    return [...lines.slice(0, -1), { ...last, items }]
  }
  return [...lines, { id: crypto.randomUUID(), author, lane, items: [item] }]
}

/** The lane's most recent line, within the merge window, that has an open live item of this kind: [line, item] or null. */
function openItem(lines: Line[], author: string, lane: string, kind: "text" | "reasoning"): [number, number] | null {
  for (let i = lines.length - 1; i >= Math.max(0, lines.length - MERGE_LIMIT); i--) {
    const line = lines[i]!
    if (line.author !== author || line.lane !== lane || isYou(line)) continue
    for (let j = line.items.length - 1; j >= 0; j--) {
      const item = line.items[j]!
      if (item.kind === kind && item.streaming) return [i, j]
    }
  }
  return null
}

function replaceItem(lines: Line[], at: number, index: number, item: Item): Line[] {
  const line = lines[at]!
  const items = [...line.items]
  items[index] = item
  return [...lines.slice(0, at), { ...line, items }, ...lines.slice(at + 1)]
}

/** Add a live piece to the lane's open item of its kind, wherever other lanes' lines landed since, or start one. */
function stream(lines: Line[], author: string, lane: string, kind: "text" | "reasoning", piece: string, to?: Audience): Line[] {
  const open = openItem(lines, author, lane, kind)
  if (open) {
    const tail = lines[open[0]]!.items[open[1]] as Extract<Item, { kind: "text" | "reasoning" }>
    return replaceItem(lines, open[0], open[1], { kind, text: tail.text + piece, streaming: true, to: tail.to ?? to })
  }
  return append(lines, author, lane, { kind, text: piece, streaming: true, to })
}

/** The whole reply arrived: it replaces the lane's live item of its kind in place, or is added. */
function settle(lines: Line[], author: string, lane: string, kind: "text" | "reasoning", whole: string, to?: Audience): Line[] {
  const open = openItem(lines, author, lane, kind)
  if (open) {
    const item = lines[open[0]]!.items[open[1]] as Extract<Item, { kind: "text" | "reasoning" }>
    return replaceItem(lines, open[0], open[1], { kind, text: whole, to: item.to ?? to })
  }
  return append(lines, author, lane, { kind, text: whole, to })
}

/** Nothing more is coming for this author: close any open live item. */
function settleAll(lines: Line[], author: string): Line[] {
  return lines.map((line) => line.author === author && line.items.some((item) => "streaming" in item && item.streaming)
    ? { ...line, items: line.items.map((item) => "streaming" in item && item.streaming ? { ...item, streaming: false } : item) }
    : line)
}

function setResult(lines: Line[], part: Extract<LanePart, { kind: "tool_result" }>): Line[] {
  for (let i = lines.length - 1; i >= Math.max(0, lines.length - MERGE_LIMIT); i--) {
    const line = lines[i]
    if (!line) continue
    const at = line.items.findIndex((item) => item.kind === "tool" && item.id === part.id)
    if (at < 0) continue
    const items = [...line.items]
    const found = items[at]
    if (found?.kind === "tool") items[at] = { ...found, result: { ok: part.ok, text: part.result } }
    return [...lines.slice(0, i), { ...line, items }, ...lines.slice(i + 1)]
  }
  return lines
}

/** Fold one daemon frame into the message list. Frames that are not messages leave it unchanged. */
export function reduceLines(lines: Line[], frame: RoomFrame): Line[] {
  switch (frame.type) {
    // What the Chief or a specialist says in chat is addressed to the user.
    case "chief":
      return settle(lines, "chief", "chat", "text", frame.text, "user")
    case "lane":
      return settle(lines, frame.avatar, "chat", "text", frame.text, "user")
    case "visible":
      return [...settleAll(lines, frame.author), say(frame.author, frame.text, undefined, frame.audience ?? audienceOfVisible(frame.author, frame.text))]
    case "part": {
      const part = frame.part
      const to = frame.audience ?? (frame.lane === "work" ? "team" : "user")
      if (part.kind === "text_delta") return stream(lines, frame.author, frame.lane, "text", part.text, to)
      if (part.kind === "reasoning_delta") return stream(lines, frame.author, frame.lane, "reasoning", part.text, to)
      if (part.kind === "reasoning") return settle(lines, frame.author, frame.lane, "reasoning", part.text, to)
      if (part.kind === "tool_call") return append(lines, frame.author, frame.lane, { kind: "tool", id: part.id, name: part.name, args: part.args, to })
      return setResult(lines, part)
    }
    default:
      return lines
  }
}

/**
 * An older saved line has no audience, so it is worked out from who spoke: the room's own answers
 * to a command are the user's, the Chief's dispatches and a lane's lines are the team's, and
 * anything else the Chief says is the final report.
 */
export function audienceOfVisible(author: string, text: string): Audience {
  if (author === "you" || author === "shell" || author === "room") return "user"
  if (author === "chief") return text.startsWith("Assignment for ") ? "team" : "user"
  return text.startsWith("stopped by you") ? "user" : "team"
}

export type Screen = "combine" | "split" | "user" | "team"
export const SCREENS: Screen[] = ["combine", "split", "user", "team"]

const sides: Record<Audience, WeakMap<Line, Line | null>> = { user: new WeakMap(), team: new WeakMap() }

/**
 * The part of a message that is for one side, or null when none of it is. A message is replaced, never
 * changed in place, so the answer is kept per message object and a long room does not rebuild every
 * message on every frame.
 */
function partOf(line: Line, side: Audience): Line | null {
  const cache = sides[side]
  const hit = cache.get(line)
  if (hit !== undefined) return hit
  // A user's own message has no audience; it is part of their conversation.
  const items = line.items.filter((item) => (item.to ?? "user") === side)
  const made = items.length === 0 ? null : items.length === line.items.length ? line : { ...line, items }
  cache.set(line, made)
  return made
}

/** The messages for one side. A message with pieces for both sides appears in both, each with its own pieces. */
export function forSide(lines: Line[], side: Audience): Line[] {
  const out: Line[] = []
  for (const line of lines) {
    const part = partOf(line, side)
    if (part) out.push(part)
  }
  return out
}

/** How many messages carry the user's side that is not their own words: replies to them and the final report. */
export function userCount(lines: Line[]): number {
  let n = 0
  for (const line of lines) if (line.author !== "you" && line.items.some((item) => (item.to ?? "user") === "user")) n++
  return n
}

/** How many messages carry team activity. The strip shows the new ones while the user watches only their side. */
export function teamCount(lines: Line[]): number {
  let n = 0
  for (const line of lines) if (line.items.some((item) => item.to === "team")) n++
  return n
}

/** What the screen keeps. The daemon holds the whole transcript; the screen only needs the recent part. */
export const KEEP_LINES = 400
export const KEEP_CHARS = 1_500_000
/** A tool result shown in a card. The lane's own transcript has the rest. */
export const RESULT_CHARS = 12_000
/** The newest lines drawn at once, and the smaller count used under memory pressure. */
export const MOUNT_LINES = 80
export const MOUNT_LINES_REDUCED = 30

function weigh(line: Line): number {
  let n = 0
  for (const item of line.items) n += item.kind === "tool" ? item.args.length + (item.result?.text.length ?? 0) : item.text.length
  return n
}

/** Drop the oldest lines past the limits and clip huge tool results. Returns the same array when nothing changes. */
export function capLines(lines: Line[]): Line[] {
  let out = lines
  const last = out[out.length - 1]
  if (last && last.items.some((item) => item.kind === "tool" && (item.result?.text.length ?? 0) > RESULT_CHARS)) {
    const items = last.items.map((item) => item.kind === "tool" && item.result && item.result.text.length > RESULT_CHARS
      ? { ...item, result: { ...item.result, text: `${item.result.text.slice(0, RESULT_CHARS)}\n… clipped` } }
      : item)
    out = [...out.slice(0, -1), { ...last, items }]
  }
  let chars = 0
  let keep = 0
  for (let i = out.length - 1; i >= 0 && keep < KEEP_LINES; i--) {
    chars += weigh(out[i]!)
    if (chars > KEEP_CHARS && keep > 0) break
    keep++
  }
  return keep < out.length ? out.slice(out.length - keep) : out
}

/** How many of the oldest lines stay unmounted. */
export function mountedFrom(lines: Line[], reduced: boolean): number {
  return Math.max(0, lines.length - (reduced ? MOUNT_LINES_REDUCED : MOUNT_LINES))
}

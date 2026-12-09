import type { DraftError, MinionDraft, MinionKind, MinionRow, MinionsPage, ModelChoice } from "./room-link.ts"
import { paletteWindow } from "./palette.ts"

/** How many rows one page holds: the daemon's page size. */
export const PAGE = 48
/** The tool every lane keeps; the work protocol needs it, so the tools step shows it locked. */
export const ALWAYS_TOOL = "group_task_complete"
/** The line shown when `e` or `d` is pressed on a locked row. */
export const LOCKED = "Preset members are locked. m changes the model."

export type Step = "kind" | "name" | "brief" | "tools" | "models"

/** What the add and edit steps hold. The brief lives in the editor until the step is left. */
export type Form = {
  editing: boolean
  step: Step
  kind: string
  /** What follows the kind's prefix. */
  suffix: string
  brief: string
  /** The kind's tools the lane keeps; `null` keeps all of them (no narrowing). */
  tools: string[] | null
  /** A model id from the choices, `""` for the session default, `null` to leave it as it is. */
  chat: string | null
  work: string | null
}

export function newForm(kinds: MinionKind[]): Form {
  const only = kinds.length === 1 ? kinds[0]! : null
  return { editing: false, step: only ? "name" : "kind", kind: only?.kind ?? "", suffix: "", brief: "", tools: null, chat: "", work: "" }
}

/** An edit starts at the brief: the name and kind of a minion do not change. */
export function editForm(row: MinionRow, kinds: MinionKind[]): Form {
  const prefix = kinds.find((k) => k.kind === row.kind)?.prefix ?? ""
  return { editing: true, step: "brief", kind: row.kind, suffix: row.id.startsWith(prefix) ? row.id.slice(prefix.length) : row.id, brief: "", tools: null, chat: null, work: null }
}

export const kindOf = (form: Form, kinds: MinionKind[]): MinionKind | undefined => kinds.find((k) => k.kind === form.kind)

/** The draft the daemon checks. The brief rides along only when asked: name keystrokes never carry it. */
export function draftOf(form: Form, kinds: MinionKind[], withBrief: boolean): MinionDraft {
  const kind = kindOf(form, kinds)
  const draft: MinionDraft = { id: `${kind?.prefix ?? ""}${form.suffix}`, kind: form.kind }
  if (withBrief && form.brief.trim()) draft.brief = form.brief
  if (form.tools) draft.tools = form.tools
  if (form.chat) draft.chat_model = form.chat
  if (form.work) draft.work_model = form.work
  return draft
}

/** Turn one tool on or off. Narrowing only: the work protocol tool stays, and all-on is "no narrowing". */
export function toggleTool(all: string[], current: string[] | null, name: string): string[] | null {
  if (name === ALWAYS_TOOL || !all.includes(name)) return current
  const set = new Set(current ?? all)
  if (set.has(name)) set.delete(name)
  else set.add(name)
  const next = all.filter((t) => set.has(t))
  return next.length === all.length ? null : next
}

const ORDER: Step[] = ["kind", "name", "brief", "tools", "models"]

/** The step after `step`, skipping the kind step when the preset has one kind. `null` after the last. */
export function nextStep(form: Form, kinds: MinionKind[]): Step | null {
  const at = ORDER.indexOf(form.step)
  const next = ORDER[at + 1]
  if (!next) return null
  if (next === "name" && form.editing) return "brief"
  return next
}

export function prevStep(form: Form, kinds: MinionKind[]): Step | null {
  const at = ORDER.indexOf(form.step)
  let prev: Step | null = ORDER[at - 1] ?? null
  if (form.editing && prev === "name") prev = null
  if (prev === "kind" && kinds.length <= 1) prev = null
  return prev
}

/** The errors that belong to the step being filled in, so each shows up where it was caused. */
export function errorsFor(step: Step, errors: DraftError[]): DraftError[] {
  const fields: Record<Step, string[]> = { kind: ["kind"], name: ["name", "alias", "display"], brief: ["brief"], tools: ["tools", "shelf"], models: ["models"] }
  return errors.filter((e) => fields[step].includes(e.field))
}

/** Which page holds row `at`. */
export const pageStart = (at: number): number => Math.floor(Math.max(0, at) / PAGE) * PAGE

/** `Added coders: 1 (no limit)`, one clause per kind. */
export function addedLine(kinds: MinionKind[]): string {
  if (kinds.length === 0) return "Added minions: 0 (no limit)"
  return kinds.map((k) => `Added ${k.kind}s: ${k.used} (no limit)`).join(" · ")
}

/** One panel row as a line of plain text. `lock` is the glyph for a preset member. */
export function rowLine(row: MinionRow, lock: string, width: number): string {
  const who = row.origin === "user" ? `${row.kind}  (yours)` : row.kind
  const mark = row.origin === "user" ? "  " : `${lock} `
  const name = row.id.length > 18 ? `${row.id.slice(0, 17)}…` : row.id
  const line = `${mark}${name.padEnd(19)}${(row.alias || "").padEnd(4)}${who.padEnd(22)}${row.chat.padEnd(16)}${row.work}`
  return [...line].length > width ? `${[...line].slice(0, Math.max(1, width - 1)).join("")}…` : line
}

/** The lock glyph: emoji where the terminal draws them, `[L]` where it does not. */
export function lockGlyph(env: Record<string, string | undefined> = process.env): string {
  return env.KOMA_NO_EMOJI === "1" || env.TERM === "linux" ? "[L]" : "🔒"
}

/** The model step's options for one lane: leave it (edit) or the session default, then every usable choice. */
export function modelOptions(choices: ModelChoice[], editing: boolean): { id: string | null; label: string }[] {
  return [
    editing ? { id: null, label: "keep as it is" } : { id: "", label: "session default" },
    ...(editing ? [{ id: "", label: "session default" }] : []),
    ...choices.filter((c) => c.available !== false).map((c) => ({ id: c.id, label: c.name })),
  ]
}

export function modelIndex(options: { id: string | null }[], value: string | null): number {
  return Math.max(0, options.findIndex((o) => o.id === value))
}

/** How many tool rows the tools step shows at a time. */
export const TOOL_ROWS = 5

/** The tools whose name contains `query` (case-insensitive); an empty query keeps them all, in order. */
export function filterTools(names: string[], query: string): string[] {
  const q = query.trim().toLowerCase()
  return q ? names.filter((n) => n.toLowerCase().includes(q)) : names
}

/** The window of at most TOOL_ROWS tools around the cursor, with how many sit above and below it. */
export function toolWindow(length: number, cursor: number): { first: number; count: number; above: number; below: number } {
  const first = paletteWindow(0, cursor, length, TOOL_ROWS)
  const count = Math.max(0, Math.min(TOOL_ROWS, length - first))
  return { first, count, above: first, below: Math.max(0, length - first - count) }
}

import type { DraftError, DraftResult, MinionDraft, MinionKind, MinionRow, MinionsPage, ModelChoice } from "./room-link.ts"
import { paletteWindow } from "./palette.ts"

/** How many rows one page holds: the daemon's page size. */
export const PAGE = 48
/** The tool every lane keeps; the work protocol needs it, so the tools step shows it locked. */
export const ALWAYS_TOOL = "group_task_complete"
/** The line shown when `e` or `d` is pressed on a locked row. */
export const LOCKED = "Preset members are locked. m changes the model."

/** The fields of the form, top to bottom. `save` is the row that asks to save for every project. */
export type Field = "name" | "focus" | "brief" | "tools" | "chat" | "work" | "save"
/** What the form is showing: the kind pick, the field list, one typing field, one field's own screen, or the discard card. */
export type Mode = "kind" | "list" | "name" | "focus" | "brief" | "tools" | "chat" | "work" | "discard"

/** What the add and edit form holds. The brief lives in the editor until it is closed. */
export type Form = {
  editing: boolean
  mode: Mode
  /** The row the field list stands on. */
  field: Field
  kind: string
  /** What follows the kind's prefix. */
  suffix: string
  /** One line saying what the lane is for (at most 120 characters); empty means none. */
  focus: string
  brief: string
  /** The kind's tools the lane keeps; `null` keeps all of them (no narrowing). */
  tools: string[] | null
  /** A model id from the choices, `""` for the session default, `null` to leave it as it is. */
  chat: string | null
  work: string | null
  /** What the form held when it opened (or when the saved brief arrived): "changed" means it differs. */
  base: string
}

const signature = (f: Pick<Form, "suffix" | "focus" | "brief" | "tools" | "chat" | "work">): string => JSON.stringify([f.suffix, f.focus, f.brief, f.tools, f.chat, f.work])

/** A new minion: the kind first when the preset has several, else straight into typing the name. */
export function newForm(kinds: MinionKind[]): Form {
  const only = kinds.length === 1 ? kinds[0]! : null
  const form = { editing: false, mode: (only ? "name" : "kind") as Mode, field: "name" as Field, kind: only?.kind ?? "", suffix: "", focus: "", brief: "", tools: null, chat: "", work: "" }
  return { ...form, base: signature(form) }
}

/**
 * The manual form, prefilled with a draft the chief proposed: the name's suffix, the brief, the
 * narrowed tools and the chat and work models (a model said as id, model id or name becomes its id).
 * It is a new minion's form standing on the field list, and it counts as changed, so leaving it asks.
 */
export function formFromDraft(draft: MinionDraft, kinds: MinionKind[], choices: ModelChoice[]): Form {
  const kind = kinds.find((k) => k.kind === draft.kind)
  const prefix = kind?.prefix ?? ""
  const pick = (said: string | undefined): string => {
    const want = (said ?? "").trim().toLowerCase()
    if (!want) return ""
    const hit = choices.find((c) => c.id.toLowerCase() === want) ?? choices.find((c) => c.model_id.toLowerCase() === want || c.name.toLowerCase() === want)
    return hit?.id ?? ""
  }
  const all = kind?.tools ?? []
  const narrowed = draft.tools && draft.tools.length < all.length ? all.filter((t) => draft.tools!.includes(t) || t === ALWAYS_TOOL) : null
  const base = signature({ suffix: "", focus: "", brief: "", tools: null, chat: "", work: "" })
  return {
    editing: false, mode: "list", field: "name", kind: draft.kind,
    suffix: draft.id.startsWith(prefix) ? draft.id.slice(prefix.length) : draft.id,
    focus: draft.focus ?? "", brief: draft.brief ?? "", tools: narrowed, chat: pick(draft.chat_model), work: pick(draft.work_model), base,
  }
}

/** An edit starts on the brief: the name and kind of a minion do not change. */
export function editForm(row: MinionRow, kinds: MinionKind[]): Form {
  const prefix = kinds.find((k) => k.kind === row.kind)?.prefix ?? ""
  const form = { editing: true, mode: "list" as Mode, field: "brief" as Field, kind: row.kind, suffix: row.id.startsWith(prefix) ? row.id.slice(prefix.length) : row.id, focus: "", brief: "", tools: null, chat: null, work: null }
  return { ...form, base: signature(form) }
}

/** The same form with its current values as the baseline (the saved brief has just arrived). */
export const rebase = (f: Form): Form => ({ ...f, base: signature(f) })

/** Whether anything was typed or picked since the form opened. */
export const isDirty = (f: Form): boolean => signature(f) !== f.base

/** The rows of the field list: an edit leaves the name out, since it does not change. */
export const fieldsOf = (editing: boolean): Field[] => editing ? ["focus", "brief", "tools", "chat", "work", "save"] : ["name", "focus", "brief", "tools", "chat", "work", "save"]

/** One row up or down, stopping at both ends. */
export function moveField(editing: boolean, field: Field, by: -1 | 1): Field {
  const list = fieldsOf(editing)
  const at = Math.max(0, list.indexOf(field))
  return list[Math.max(0, Math.min(list.length - 1, at + by))]!
}

/** The most characters of a full name, prefix included (the daemon's limit). */
export const MAX_ID_LEN = 48

/** The words the daemon uses for a name that does not fit; checked on every key so the user sees it at once. `""` when the name is fine or still empty. */
export function nameError(prefix: string, suffix: string): string {
  if (!suffix) return ""
  const ok = /^[a-z][a-z0-9_]*$/.test(suffix) && (prefix + suffix).length <= MAX_ID_LEN
  return ok ? "" : `Name must be ${prefix}<name>.`
}

/** The most characters of a focus line (the daemon's limit). */
export const MAX_FOCUS = 120

/** The focus rule the daemon enforces (one line, at most 120 characters), in its words; `""` when fine or empty. */
export function focusError(focus: string): string {
  const f = focus.trim()
  if (f && ([...f].length > MAX_FOCUS || f.includes("{{") || hasBlocked(f))) return `A focus is one line of at most ${MAX_FOCUS} characters.`
  return ""
}

/** The brief rules the daemon enforces (`{{` and control bytes), in its words; `""` when the brief is fine. */
export function briefError(brief: string): string {
  if (brief.includes("{{")) return "Briefs can't contain {{."
  if (hasBlocked(brief.replace(/[\n\t]/g, ""))) return "Briefs can't contain control bytes."
  return ""
}

/** Control characters (C0, DEL, C1) plus Unicode format/bidi/invisible ones: the daemon refuses them in briefs and display names. The zero-width joiner is allowed (emoji sequences), as in the daemon. */
const CONTROL_OR_FORMAT = /[\p{Cc}\p{Cf}\u2028\u2029]/u
const hasBlocked = (text: string): boolean => CONTROL_OR_FORMAT.test(text.replace(/\u200d/g, ""))

/** The display-name rule the daemon enforces; `""` when fine. */
export function displayError(display: string): string {
  const d = display.trim()
  if (d && ([...d].length > 32 || hasBlocked(d))) return "A display name is at most 32 printable characters."
  return ""
}

/** The daemon's check, only when it answers the draft being shown: a late answer for an older name is dropped. */
export function freshCheck(check: DraftResult | null, id: string): DraftResult | null {
  return check && (check.id === undefined || check.id === id) ? check : null
}

/** Why the form cannot be saved yet, one line each; empty when it can. Local rules first, then the daemon's. */
export function blockers(form: Form, kinds: MinionKind[], check: DraftResult | null, loaded = true): string[] {
  const kind = kindOf(form, kinds)
  const prefix = kind?.prefix ?? ""
  const id = `${prefix}${form.suffix}`
  const out: string[] = []
  if (form.editing && !loaded) out.push(LOADING)
  if (!form.editing) {
    if (!form.suffix) out.push("Give it a name first.")
    const e = nameError(prefix, form.suffix)
    if (e) out.push(e)
  }
  const fe = focusError(form.focus)
  if (fe) out.push(fe)
  const be = briefError(form.brief)
  if (be) out.push(be)
  for (const e of freshCheck(check, id)?.errors ?? []) if (!out.includes(e.text)) out.push(e.text)
  return out
}

/** What the Save row says while an edit still waits for the saved minion. */
export const LOADING = "Loading the saved minion…"

/**
 * Which minion proposal the form itself made. The form asks, the next minion proposal frame is its
 * own and its id is remembered; a proposal the chief made is never the form's, so its save must not close the form.
 */
export class OwnProposal {
  private asked = false
  private id: string | null = null
  ask(): void { this.asked = true }
  seen(frame: { id: string; what: string }): void {
    if (this.asked && frame.what === "minion") { this.asked = false; this.id = frame.id }
  }
  /** True when the proposal that closed is the form's own (and forgets it). */
  closed(id: string): boolean {
    if (this.id !== id) return false
    this.id = null
    return true
  }
}

export const kindOf = (form: Form, kinds: MinionKind[]): MinionKind | undefined => kinds.find((k) => k.kind === form.kind)

/** The draft the daemon checks. The brief rides along only when asked: name keystrokes never carry it. */
export function draftOf(form: Form, kinds: MinionKind[], withBrief: boolean): MinionDraft {
  const kind = kindOf(form, kinds)
  const draft: MinionDraft = { id: `${kind?.prefix ?? ""}${form.suffix}`, kind: form.kind }
  if (form.focus.trim()) draft.focus = form.focus.trim()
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

/** The daemon's errors that belong to one field, so each shows on the row that caused it. */
export function errorsFor(field: Field, errors: DraftError[]): DraftError[] {
  const fields: Record<Field, string[]> = { name: ["kind", "name", "alias", "display"], focus: ["focus"], brief: ["brief"], tools: ["tools", "shelf"], chat: ["models"], work: ["models"], save: [] }
  return errors.filter((e) => fields[field].includes(e.field))
}

/** The question of the discard card: `Discard the new coder-mia?`, or the changes to an existing minion. */
export function discardTitle(form: Form, kinds: MinionKind[]): string {
  const id = `${kindOf(form, kinds)?.prefix ?? ""}${form.suffix}`
  return form.editing ? `Discard the changes to ${id}?` : `Discard the new ${form.suffix ? id : form.kind || "minion"}?`
}

/** The row's current value as one line: a size, a count or a model name. */
export function fieldValue(form: Form, kinds: MinionKind[], choices: ModelChoice[], field: "focus" | "brief" | "tools" | "chat" | "work", bytes: (s: string) => string): string {
  if (field === "focus") return form.focus.trim() || "none"
  if (field === "brief") return form.brief.trim() ? bytes(form.brief) : "none"
  if (field === "tools") return form.tools ? `${form.tools.length} of ${kindOf(form, kinds)?.tools.length ?? 0}` : "all"
  const options = modelOptions(choices, form.editing)
  return options[modelIndex(options, form[field])]?.label ?? "session default"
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

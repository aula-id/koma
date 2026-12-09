import type { ChecklistSlot, TargetValue } from "./room-link.ts"

/** The canonical strings (§3.9). One per state; the header, strip, card and tests reuse them. */
export const NO_TARGET_HEADER = "✗ no target · /target"
export const NO_TARGET_STRIP = "✗ target branch not set · code work waits · /target"
export const NO_TARGET_ROW = "✗ Target branch   not set        required · code work waits"
/** The same three states in a room with several repos (or none): there the user sets a goal, not a branch. */
export const NO_GOAL_HEADER = "✗ no goal · /target"
export const NO_GOAL_STRIP = "✗ goal not set · team work waits · /target"

/** The card row while no goal is set, in a room with several repos or with none. Plain: the chief may code now. */
export const NO_GOAL_CHAT = "No goal yet. Tell the chief what to build and in which repos."
export const NO_REPO_CHAT = "No git repository here. The chief can help you set one up."

const LABELS: Record<string, string> = { target_branch: "Target branch", test_command: "Test command" }

export const targetSlot = (slots: ChecklistSlot[]): ChecklistSlot | undefined => slots.find((s) => s.slot === "target_branch")

/** True while a hard target slot exists and holds nothing: code work waits. */
export function targetEmpty(slots: ChecklistSlot[]): boolean {
  const slot = targetSlot(slots)
  return Boolean(slot && slot.hard && !slot.value)
}

/** The repos a goal covers, as the daemon wrote them. Empty for a slot with no scope and for the one repo `.`. */
export function scopeOf(value: TargetValue | undefined): string[] {
  const scope = value?.scope ?? []
  return scope.length === 1 && scope[0] === "." ? [] : scope
}

/** What the user calls a repo: the last part of its path, cut to 12 characters. */
export function repoShort(id: string): string {
  const last = id.split("/").filter(Boolean).pop() ?? id
  return last.length > 12 ? `${last.slice(0, 11)}…` : last
}

/** What a slot's value reads as. */
export function valueLabel(value: TargetValue | undefined): string {
  if (!value) return ""
  if (value.kind === "workspace") return "workspace"
  if (value.kind === "new") return `${value.name ?? ""} (new)`
  return value.name ?? ""
}

/** The header item next to `ram`: `✓ target feat/login`, or the red no-target text. Null when the preset has no target slot.
 * With a goal over several repos: `✓ feat/x · gateway, player` (three names, then `+N`). `repos` is how many repos the room has:
 * only more than one swaps the empty text for the goal wording, so the one-repo room reads as before. */
export function headerTarget(slots: ChecklistSlot[], repos = 0): { text: string; tone: "success" | "error" } | null {
  const slot = targetSlot(slots)
  if (!slot) return null
  if (!slot.value) return { text: repos > 1 ? NO_GOAL_HEADER : NO_TARGET_HEADER, tone: "error" }
  const scope = scopeOf(slot.value)
  if (!scope.length) return { text: `✓ target ${valueLabel(slot.value)}`, tone: "success" }
  const names = scope.slice(0, 3).map(repoShort).join(", ")
  const more = scope.length > 3 ? ` +${scope.length - 3}` : ""
  return { text: `✓ ${valueLabel(slot.value)} · ${names}${more}`, tone: "success" }
}

/** The target branch's name for the `/tasks` land row; empty when none is set. */
export function targetName(slots: ChecklistSlot[]): string {
  const value = targetSlot(slots)?.value
  return value && value.kind !== "workspace" ? value.name ?? "" : ""
}

/** The one-line strip above the composer while the hard slot is empty. */
export function targetStrip(slots: ChecklistSlot[], repos = 0): string | null {
  return targetEmpty(slots) ? (repos > 1 ? NO_GOAL_STRIP : NO_TARGET_STRIP) : null
}

const pad = (text: string, width: number) => text.padEnd(width)

/** The card's rows, one per slot, in the §3.10 layout. */
export function checklistRows(slots: ChecklistSlot[], repos = 0, noRepo = false): string[] {
  return slots.map((slot) => {
    const label = LABELS[slot.slot] ?? slot.slot
    if (slot.slot === "target_branch" && !slot.value && slot.hard && noRepo) return NO_REPO_CHAT
    if (slot.slot === "target_branch" && !slot.value && slot.hard && repos > 1) return NO_GOAL_CHAT
    if (slot.slot === "target_branch" && !slot.value) return slot.hard ? NO_TARGET_ROW : `· ${pad(label, 13)}   ${pad("not set", 15)}/target`
    const count = slot.slot === "target_branch" ? scopeOf(slot.value).length : 0
    const value = (valueLabel(slot.value) || "none") + (count > 1 ? ` · ${count} repos` : "")
    const note = slot.locked_by ? "locked for this goal" : slot.set_by ? `set by ${slot.set_by}` : slot.slot === "target_branch" ? "" : "detected"
    return `${slot.value ? "✓" : "·"} ${pad(label, 13)}   ${pad(`${value} `, 15)}${note}`.trimEnd()
  })
}

/** How many repos the room has: the swarm status says first (it is always current), then what a goal draft said. 0 = not known. */
export function repoCountOf(swarm: { repos?: unknown[] } | undefined, known: number): number {
  return swarm?.repos?.length ? swarm.repos.length : known
}

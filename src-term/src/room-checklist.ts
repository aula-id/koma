import type { ChecklistSlot, TargetValue } from "./room-link.ts"

/** The canonical strings (§3.9). Having no goal is normal: the chief codes on its own, so these read dim, never as an error. */
export const NO_GOAL_HEADER = "· no goal"
export const NO_GOAL_STRIP = "no goal yet · tell the chief what to build"
export const NO_REPO_STRIP = "no git repo here · the chief can set one up"

/** The card rows while no goal is set. Plain: the chief may code now. */
export const NO_GOAL_CHAT = "No goal yet. Tell the chief what to build and in which repos."
export const NO_REPO_CHAT = "No git repo here. The chief can set one up."
export const NO_GOAL_ROW = "· Goal           none yet       tell the chief what to build"

const LABELS: Record<string, string> = { target_branch: "Goal branch", test_command: "Test command" }

export const targetSlot = (slots: ChecklistSlot[]): ChecklistSlot | undefined => slots.find((s) => s.slot === "target_branch")

/** True while the goal slot exists and holds nothing: no goal yet. Informational only; the chief codes without one. */
export function noGoal(slots: ChecklistSlot[]): boolean {
  const slot = targetSlot(slots)
  return Boolean(slot && !slot.value)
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

/** The header item next to `ram`: `✓ goal feat/login`, or the dim `· no goal`. Null when the preset has no goal slot.
 * With a goal over several repos: `✓ feat/x · gateway, player` (three names, then `+N`). */
export function headerTarget(slots: ChecklistSlot[]): { text: string; tone: "success" | "dim" } | null {
  const slot = targetSlot(slots)
  if (!slot) return null
  if (!slot.value) return { text: NO_GOAL_HEADER, tone: "dim" }
  const scope = scopeOf(slot.value)
  if (!scope.length) return { text: `✓ goal ${valueLabel(slot.value)}`, tone: "success" }
  const names = scope.slice(0, 3).map(repoShort).join(", ")
  const more = scope.length > 3 ? ` +${scope.length - 3}` : ""
  return { text: `✓ ${valueLabel(slot.value)} · ${names}${more}`, tone: "success" }
}

/** The goal branch's name for the `/tasks` land row; empty when there is no goal. */
export function goalBranch(slots: ChecklistSlot[]): string {
  const value = targetSlot(slots)?.value
  return value && value.kind !== "workspace" ? value.name ?? "" : ""
}

/** The one-line dim strip above the composer while there is no goal. `repos` is how many repos the room has (0 = not known),
 * `noRepo` says the daemon found none. */
export function targetStrip(slots: ChecklistSlot[], repos = 0, noRepo = false): string | null {
  if (!noGoal(slots)) return null
  if (noRepo && repos === 0) return NO_REPO_STRIP
  return repos > 1 ? `${NO_GOAL_STRIP} · ${repos} repos` : NO_GOAL_STRIP
}

const pad = (text: string, width: number) => text.padEnd(width)

/** The card's rows, one per slot, in the §3.10 layout. */
export function checklistRows(slots: ChecklistSlot[], repos = 0, noRepo = false): string[] {
  return slots.map((slot) => {
    const label = LABELS[slot.slot] ?? slot.slot
    if (slot.slot === "target_branch" && !slot.value && noRepo) return NO_REPO_CHAT
    if (slot.slot === "target_branch" && !slot.value && repos > 1) return NO_GOAL_CHAT
    if (slot.slot === "target_branch" && !slot.value) return NO_GOAL_ROW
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

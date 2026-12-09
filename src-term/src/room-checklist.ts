import type { ChecklistSlot, TargetAsk, TargetValue } from "./room-link.ts"

/** The canonical strings (§3.9). One per state; the header, strip, card and tests reuse them. */
export const NO_TARGET_HEADER = "✗ no target · /target"
export const NO_TARGET_STRIP = "✗ target branch not set · code work waits · /target"
export const NO_TARGET_ROW = "✗ Target branch   not set        required · code work waits"

const LABELS: Record<string, string> = { target_branch: "Target branch", test_command: "Test command" }

export const targetSlot = (slots: ChecklistSlot[]): ChecklistSlot | undefined => slots.find((s) => s.slot === "target_branch")

/** True while a hard target slot exists and holds nothing: code work waits. */
export function targetEmpty(slots: ChecklistSlot[]): boolean {
  const slot = targetSlot(slots)
  return Boolean(slot && slot.hard && !slot.value)
}

/** What a slot's value reads as. */
export function valueLabel(value: TargetValue | undefined): string {
  if (!value) return ""
  if (value.kind === "workspace") return "workspace"
  if (value.kind === "new") return `${value.name ?? ""} (new)`
  return value.name ?? ""
}

/** The header item next to `ram`: `✓ target feat/login`, or the red no-target text. Null when the preset has no target slot. */
export function headerTarget(slots: ChecklistSlot[]): { text: string; tone: "success" | "error" } | null {
  const slot = targetSlot(slots)
  if (!slot) return null
  return slot.value ? { text: `✓ target ${valueLabel(slot.value)}`, tone: "success" } : { text: NO_TARGET_HEADER, tone: "error" }
}

/** The target branch's name for the `/tasks` land row; empty when none is set. */
export function targetName(slots: ChecklistSlot[]): string {
  const value = targetSlot(slots)?.value
  return value && value.kind !== "workspace" ? value.name ?? "" : ""
}

/** The one-line strip above the composer while the hard slot is empty. */
export function targetStrip(slots: ChecklistSlot[]): string | null {
  return targetEmpty(slots) ? NO_TARGET_STRIP : null
}

const pad = (text: string, width: number) => text.padEnd(width)

/** The card's rows, one per slot, in the §3.10 layout. */
export function checklistRows(slots: ChecklistSlot[]): string[] {
  return slots.map((slot) => {
    const label = LABELS[slot.slot] ?? slot.slot
    if (slot.slot === "target_branch" && !slot.value) return slot.hard ? NO_TARGET_ROW : `· ${pad(label, 13)}   ${pad("not set", 15)}/target`
    const value = valueLabel(slot.value) || "none"
    const note = slot.locked_by ? "locked for this goal" : slot.set_by ? `set by ${slot.set_by}` : slot.slot === "target_branch" ? "" : "detected"
    return `${slot.value ? "✓" : "·"} ${pad(label, 13)}   ${pad(`${value} `, 15)}${note}`.trimEnd()
  })
}

/** What the target card says and what Yes does, from the daemon's facts. */
export type TargetCardView = {
  title: string
  lines: string[]
  /** The Yes button's label, or null when there is no Yes (a detached HEAD). */
  yes: string | null
  target: TargetValue | null
  /** True when Yes lands on the repo's default branch (the daemon then needs the explicit confirm). */
  confirmDefault: boolean
}

export function targetCard(ask: TargetAsk): TargetCardView {
  if (!ask.repo) {
    return {
      title: "Code changes go in this folder?",
      lines: ["This folder is not a git repository. Coders will edit files in place."],
      yes: "Yes, edit in place",
      target: { kind: "workspace" },
      confirmDefault: false,
    }
  }
  if (ask.detached) {
    return {
      title: "Where should code changes go?",
      lines: [`You're not on a branch (detached at ${ask.detached}). Switch to a branch in the chat first.`],
      yes: null,
      target: null,
      confirmDefault: false,
    }
  }
  const lines = [
    "Casual's coders edit files in this folder, on the branch that is",
    `checked out now: ${ask.current}. You commit from the chat as usual.`,
    "To use another branch, switch to it in the chat first, then /target.",
  ]
  const confirmDefault = Boolean(ask.default_branch) && ask.current === ask.default_branch
  if (confirmDefault) lines.push(`⚠ ${ask.current} is your default branch. Code changes will be made on it.`)
  const title = ask.reason && /^You switched to /.test(ask.reason) ? ask.reason : `Code changes go on ${ask.current}?`
  return { title, lines, yes: `Yes, use ${ask.current}`, target: { kind: "branch", name: ask.current }, confirmDefault }
}

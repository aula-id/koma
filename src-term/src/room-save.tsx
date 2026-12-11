import { useMemo, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { ConfirmOverlay } from "./room-overlay.tsx"
import { OVERLAY_CHROME, overlayCap, overlayWrapped, type OverlayLine, type OverlaySpec } from "./room-overlay.ts"
import type { Proposal } from "./room-link.ts"
import { atEnd, briefRows, maxOffset, READ_FIRST, scrollOffset, sizeLabel, wrapBrief } from "./room-brief.ts"

/** The brief a proposal carries, if any. Only a minion's has one, and only a non-empty one is shown. */
export function briefOf(proposal: Proposal): string {
  const brief = proposal.draft?.brief
  return proposal.what === "minion" && typeof brief === "string" ? brief : ""
}

/** The short facts of a minion proposal that sit above its brief. */
export function draftFacts(proposal: Proposal): string[] {
  const draft = proposal.draft
  if (!draft || proposal.what !== "minion") return []
  const list = (value: unknown) => Array.isArray(value) ? (value as unknown[]).map(String) : null
  const tools = list(draft.tools)
  const lines = [`${String(draft.id ?? "")}  (${String(draft.kind ?? "")})${draft.alias ? ` · alias ${String(draft.alias)}` : ""}`]
  if (typeof draft.focus === "string" && draft.focus.trim()) lines.push(`Focus: ${draft.focus.trim()}`)
  const models = [draft.chat_model ? `chat ${String(draft.chat_model)}` : "", draft.work_model ? `work ${String(draft.work_model)}` : ""].filter(Boolean)
  if (models.length) lines.push(`Models: ${models.join(" · ")}`)
  lines.push(tools ? `Tools: ${tools.length ? tools.join(", ") : "none beyond the work protocol"}` : "Tools: all of the kind's tools")
  return lines
}

/**
 * The save prompt every global save shares, as an overlay: the title, what it does, then No and Yes
 * with No highlighted. Nothing is saved until Yes is answered; the answer goes to `onAnswer`.
 *
 * A proposal that carries a brief shows all of it, because that text will end up in a system
 * prompt. A brief taller than its window scrolls (↓, space, PgUp/PgDn, or the wheel), and Yes is ignored, with a flash,
 * until the last row has been shown. No and Esc are never held back.
 *
 * With `onEdit`, a minion proposal also answers `e`: the caller opens the manual form with the
 * draft in it, so the user fixes one field instead of declining and asking again.
 */
export function SaveOverlay({ theme, proposal, onAnswer, onEdit }: { theme: Theme; proposal: Proposal; onAnswer: (yes: boolean) => void; onEdit?: () => void }) {
  const { width, height } = useTerminalDimensions()
  const [offset, setOffset] = useState(0)
  const [flash, setFlash] = useState("")
  const brief = briefOf(proposal)
  const editable = Boolean(onEdit) && proposal.what === "minion"
  const facts = draftFacts(proposal)
  const room = Math.max(10, width - 8)
  const rows = useMemo(() => (brief ? wrapBrief(brief, room) : []), [brief, room])
  const [no, yes] = proposal.what === "remove" ? ["No, keep", "Yes, delete"] : ["No, discard", "Yes, save"]
  const spec = useMemo<OverlaySpec>(() => ({
    title: proposal.title,
    lines: [
      ...facts.flatMap((text) => text.split("\n")).map((text): OverlayLine => ({ text })),
      { text: proposal.body, tone: "dim" },
      ...proposal.warnings.map((text): OverlayLine => ({ text, tone: "warn" })),
    ],
    no,
    yes,
    keys: `enter answers · tab switches · y saves · esc discards${editable ? " · e edits" : ""}${brief && rows.length > 3 ? " · ↓/space reads" : ""}`,
  }), [proposal, facts, no, yes, brief, rows.length, editable])
  // The overlay keeps its lines, chips and hint on screen; the brief takes what is left of its 60%.
  const used = brief ? overlayWrapped(spec, width).length : 0
  const visible = Math.max(3, Math.min(14, overlayCap(height) - OVERLAY_CHROME - used - 2))
  const answer = (isYes: boolean) => {
    if (isYes && brief && !atEnd(offset, rows.length, visible)) {
      setFlash(READ_FIRST)
      return
    }
    onAnswer(isYes)
  }
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (editable && key.name === "e" && !key.ctrl && !key.meta) { onEdit!(); return }
    if (!brief) return
    const moved = scrollOffset(offset, key, rows.length, visible)
    if (moved !== null) {
      setOffset(moved)
      setFlash("")
    }
  })
  const wheel = (event: { scroll?: { direction?: string } }) => {
    const d = event.scroll?.direction
    const dir = d === "up" ? -1 : d === "down" ? 1 : 0
    if (!dir || !brief) return
    setOffset(Math.max(0, Math.min(maxOffset(rows.length, visible), offset + dir * 3)))
    setFlash("")
  }
  const shown = briefRows(rows, offset, visible)
  const more = rows.length > visible
  return (
    <ConfirmOverlay theme={theme} spec={spec} onAnswer={answer} extra={brief ? visible + 2 + (flash ? 1 : 0) : flash ? 1 : 0}>
      {brief ? (
        <box flexDirection="column" flexShrink={0} onMouseScroll={wheel}>
          <text fg={theme.dim} wrapMode="none">{`Brief (added after the lane's own instructions) · ${sizeLabel(brief.length)}${more ? ` · rows ${offset + 1}-${offset + shown.length} of ${rows.length}` : ""}`}</text>
          <text fg={theme.fg} wrapMode="none">{shown.map((row) => `│ ${row}`).join("\n")}</text>
          {more && offset < maxOffset(rows.length, visible) ? <text fg={theme.dim} wrapMode="none">… ↓ or space for more</text> : null}
        </box>
      ) : null}
      {flash ? <text fg={theme.warn} wrapMode="none">{flash}</text> : null}
    </ConfirmOverlay>
  )
}

/** The old name, kept for callers that have not moved. */
export const SavePrompt = SaveOverlay

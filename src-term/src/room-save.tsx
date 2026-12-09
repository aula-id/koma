import { useMemo, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { saveKey, type SaveChoice } from "./room-model.ts"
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
  const models = [draft.chat_model ? `chat ${String(draft.chat_model)}` : "", draft.work_model ? `work ${String(draft.work_model)}` : ""].filter(Boolean)
  if (models.length) lines.push(`Models: ${models.join(" · ")}`)
  lines.push(tools ? `Tools: ${tools.length ? tools.join(", ") : "none beyond the work protocol"}` : "Tools: all of the kind's tools")
  return lines
}

/**
 * The save prompt every global save shares: the title, what it does, then No and Yes with No
 * highlighted. Nothing is saved until Yes is answered; the answer goes to `onAnswer`.
 *
 * A proposal that carries a brief shows all of it, because that text will end up in a system
 * prompt. A brief taller than the card scrolls inside it (PgUp/PgDn), and Yes is ignored, with a
 * flash, until the last row has been shown. No and Esc are never held back.
 */
export function SavePrompt({ theme, proposal, onAnswer }: { theme: Theme; proposal: Proposal; onAnswer: (yes: boolean) => void }) {
  const { width, height } = useTerminalDimensions()
  const [selected, setSelected] = useState<SaveChoice>("no")
  const [offset, setOffset] = useState(0)
  const [flash, setFlash] = useState("")
  const brief = briefOf(proposal)
  const facts = draftFacts(proposal)
  const room = Math.max(10, width - 8)
  const rows = useMemo(() => (brief ? wrapBrief(brief, room) : []), [brief, room])
  // The card keeps the title, facts, chips and hint on screen; the brief takes what is left.
  const visible = Math.max(3, Math.min(14, height - 14 - facts.length - proposal.warnings.length))
  const answer = (yes: boolean) => {
    if (yes && brief && !atEnd(offset, rows.length, visible)) {
      setFlash(READ_FIRST)
      return
    }
    onAnswer(yes)
  }
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (brief) {
      const moved = scrollOffset(offset, key, rows.length, visible)
      if (moved !== null) {
        setOffset(moved)
        setFlash("")
        return
      }
    }
    const next = saveKey(selected, key)
    if (next.answer === "yes" && brief && !atEnd(offset, rows.length, visible)) {
      setFlash(READ_FIRST)
      return
    }
    setSelected(next.selected)
    if (next.answer) onAnswer(next.answer === "yes")
  })
  const [no, yes] = proposal.what === "remove" ? ["No, keep", "Yes, delete"] : ["No, discard", "Yes, save"]
  const chip = (which: SaveChoice, label: string) => (
    <text
      fg={selected === which ? theme.selFg : theme.fg}
      bg={selected === which ? theme.selBg : undefined}
      onMouseDown={() => answer(which === "yes")}
    >{selected === which ? `▸ [ ${label} ]` : `  [ ${label} ]`}</text>
  )
  const shown = briefRows(rows, offset, visible)
  const more = rows.length > visible
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingLeft={2} gap={1}>
      <text fg={theme.accent} wrapMode="word">{proposal.title}</text>
      {facts.length ? <text fg={theme.fg} wrapMode="none">{facts.join("\n")}</text> : null}
      {brief ? (
        <box flexDirection="column" flexShrink={0}>
          <text fg={theme.dim} wrapMode="none">{`Brief (added after the lane's own instructions) · ${sizeLabel(brief.length)}${more ? ` · rows ${offset + 1}-${offset + shown.length} of ${rows.length}` : ""}`}</text>
          <text fg={theme.fg} wrapMode="none">{shown.map((row) => `│ ${row}`).join("\n")}</text>
          {more && offset < maxOffset(rows.length, visible) ? <text fg={theme.dim} wrapMode="none">… PgDn for more</text> : null}
        </box>
      ) : null}
      <text fg={theme.dim} wrapMode="word">{proposal.body}</text>
      {proposal.warnings.map((w, i) => <text key={i} fg={theme.warn} wrapMode="word">{w}</text>)}
      <box flexDirection="row" gap={4}>
        {chip("no", no)}
        {chip("yes", yes)}
      </box>
      {flash ? <text fg={theme.warn} wrapMode="none">{flash}</text> : null}
      <text fg={theme.dim} wrapMode="none">{brief && more ? "enter answers · tab switches · y saves · esc discards · pgup/pgdn reads" : "enter answers · tab switches · y saves · esc discards"}</text>
    </box>
  )
}

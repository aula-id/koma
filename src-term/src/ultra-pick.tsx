import { useState } from "react"
import { useKeyboard } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { UltraCard } from "./protocol.ts"
import type { WipeInfo } from "./room-link.ts"
import { saveKey, type SaveChoice } from "./room-model.ts"
import { LEGACY_STOP, LEGACY_STOP_KEYS, firstRow, pickKey, wipeCopy } from "./ultra-pick.ts"

/** The /ultra and /preset picker: one row per preset, the current one marked, rows that cannot be used shown with their reason. */
export function PresetPicker({ theme, cards, current, title, onPick, onCancel }: { theme: Theme; cards: UltraCard[]; current: string | null; title: string; onPick: (id: string) => void; onCancel: () => void }) {
  const [selected, setSelected] = useState(() => firstRow(cards, current))
  useKeyboard((key) => {
    if (key.eventType === "release") return
    const step = pickKey(cards, selected, key)
    setSelected(step.selected)
    if (step.cancel) onCancel()
    else if (step.pick) onPick(step.pick)
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingLeft={2} gap={1}>
      <text fg={theme.accent}>{title}</text>
      {cards.map((card, at) => (
        <box key={card.id} flexDirection="column" onMouseDown={() => { if (card.available) onPick(card.id) }}>
          <text fg={card.available ? (at === selected ? theme.selFg : theme.fg) : theme.dim} bg={at === selected ? theme.selBg : undefined} wrapMode="none">
            {`${at === selected ? "▸ " : "  "}${card.display}${card.id === current ? "  (current)" : card.default && current === null ? "  (default)" : ""}`}
          </text>
          <text fg={theme.dim} wrapMode="word">{`    ${card.summary}`}</text>
          {card.lineup_short ? <text fg={theme.dim} wrapMode="word">{`    ${card.lineup_short}`}</text> : null}
          {!card.available && card.blocked_reason ? <text fg={theme.warn} wrapMode="word">{`    ${card.blocked_reason}`}</text> : null}
        </box>
      ))}
      <text fg={theme.dim} wrapMode="none">up/down moves · enter picks · esc goes back</text>
    </box>
  )
}

/** A yes/no confirm with No highlighted first. Nothing happens until Yes is answered. */
function Confirm({ theme, title, lines, no, yes, hint, onAnswer }: { theme: Theme; title: string; lines: string[]; no: string; yes: string; hint: string; onAnswer: (yes: boolean) => void }) {
  const [selected, setSelected] = useState<SaveChoice>("no")
  useKeyboard((key) => {
    if (key.eventType === "release") return
    const next = saveKey(selected, key)
    setSelected(next.selected)
    if (next.answer) onAnswer(next.answer === "yes")
  })
  const chip = (which: SaveChoice, label: string) => (
    <text fg={selected === which ? theme.selFg : theme.fg} bg={selected === which ? theme.selBg : undefined} onMouseDown={() => onAnswer(which === "yes")}>
      {selected === which ? `▸ [ ${label} ]` : `  [ ${label} ]`}
    </text>
  )
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingLeft={2} gap={1}>
      <text fg={theme.accent} wrapMode="word">{title}</text>
      <box flexDirection="column">
        {lines.map((line, at) => <text key={at} fg={line === "This cannot be undone." ? theme.warn : theme.dim} wrapMode="word">{line || " "}</text>)}
      </box>
      <box flexDirection="row" gap={4}>{chip("no", no)}{chip("yes", yes)}</box>
      <text fg={theme.dim} wrapMode="none">{hint}</text>
    </box>
  )
}

/** The wipe confirm for `/preset`. */
export function WipeConfirm({ theme, cards, current, next, info, onAnswer }: { theme: Theme; cards: UltraCard[]; current: string; next: string; info: WipeInfo; onAnswer: (yes: boolean) => void }) {
  const copy = wipeCopy(cards, current, next, info)
  return <Confirm theme={theme} title={copy.title} lines={copy.lines} no={copy.no} yes={copy.yes} hint="Enter = No · y = Yes · Esc = No" onAnswer={onAnswer} />
}

/** The question asked when an older secure room is still answering. */
export function LegacyStop({ theme, onAnswer }: { theme: Theme; onAnswer: (yes: boolean) => void }) {
  return <Confirm theme={theme} title="Move your secure room into Ultra · Security" lines={LEGACY_STOP} no="No, back to chat" yes="Yes, stop and move it" hint={LEGACY_STOP_KEYS} onAnswer={onAnswer} />
}

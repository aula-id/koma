import { useState } from "react"
import { useKeyboard } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { saveKey, type SaveChoice } from "./room-model.ts"
import type { Proposal } from "./room-link.ts"

/**
 * The save prompt every global save shares: the title, what it does, then No and Yes with No
 * highlighted. Nothing is saved until Yes is answered; the answer goes to `onAnswer`.
 */
export function SavePrompt({ theme, proposal, onAnswer }: { theme: Theme; proposal: Proposal; onAnswer: (yes: boolean) => void }) {
  const [selected, setSelected] = useState<SaveChoice>("no")
  useKeyboard((key) => {
    if (key.eventType === "release") return
    const next = saveKey(selected, key)
    setSelected(next.selected)
    if (next.answer) onAnswer(next.answer === "yes")
  })
  const chip = (which: SaveChoice, label: string) => (
    <text
      fg={selected === which ? theme.selFg : theme.fg}
      bg={selected === which ? theme.selBg : undefined}
      onMouseDown={() => onAnswer(which === "yes")}
    >{selected === which ? `▸ [ ${label} ]` : `  [ ${label} ]`}</text>
  )
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingLeft={2} gap={1}>
      <text fg={theme.accent} wrapMode="word">{proposal.title}</text>
      <text fg={theme.dim} wrapMode="word">{proposal.body}</text>
      {proposal.warnings.map((w, i) => <text key={i} fg={theme.warn} wrapMode="word">{w}</text>)}
      <box flexDirection="row" gap={4}>
        {chip("no", "No, discard")}
        {chip("yes", "Yes, save")}
      </box>
      <text fg={theme.dim} wrapMode="none">enter answers · tab switches · y saves · esc discards</text>
    </box>
  )
}

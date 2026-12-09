import { useEffect, useMemo, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { ChecklistSlot, LaneInfo, LineupMember, SpendInfo, TargetAsk, TargetValue } from "./room-link.ts"
import { checklistRows, NO_TARGET_ROW, targetCard } from "./room-checklist.ts"
import { clip } from "./room-status.ts"
import { agentRows, agentsTitle, casualWidths, limitLine, tooSmall, type ChangeRow } from "./room-agents.ts"
import { AgentsBox, ChangesBox, SmallNote } from "./room-agents.tsx"

/** The casual (`chat`) layout: the chat beside the agents and changes boxes, and a checklist strip. The room keeps the shell. */

/** The room's one spinner tick, 80 ms, running only while some lane is busy. */
export function useSpinner(active: boolean): number {
  const [tick, setTick] = useState(0)
  useEffect(() => {
    if (!active) return
    const timer = setInterval(() => setTick((n) => n + 1), 80)
    return () => clearInterval(timer)
  }, [active])
  return tick
}

/**
 * The casual body (approved layout): the chat (about 70%, boxless) beside a sidebar of the agents
 * box over the six-row changes box. The target strip and the budget banner stay above the composer,
 * full width. The transcript is the room's own, passed in.
 */
export function ChatBody({ transcript, table, lineup, spend, changes, tick, strip, theme, banner = null }: {
  transcript: ReactNode; table: LaneInfo[]; lineup?: LineupMember[]; spend?: SpendInfo | null; changes: ChangeRow[]; tick: number
  strip: string | null; theme: Theme; banner?: { tone: "soft" | "hard"; text: string } | null
}) {
  const { width, height } = useTerminalDimensions()
  const small = tooSmall(width, height)
  const side = casualWidths(width).side
  const rows = useMemo(() => agentRows(table, lineup, undefined, false), [table, lineup])
  const limit = useMemo(() => limitLine(spend), [spend])
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
      {small ? <SmallNote theme={theme} /> : (
        <box flexDirection="row" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
          <box flexDirection="column" flexGrow={1} flexBasis={0} minWidth={0} minHeight={0} overflow="hidden">{transcript}</box>
          <box width={side} flexShrink={0} flexDirection="column">
            <AgentsBox bots={rows.bots} coders={rows.coders} title={agentsTitle(spend, table)} limit={limit} tick={tick} width={side} theme={theme} stacked />
            <ChangesBox rows={changes} title="changes" swarm={false} width={side} theme={theme} />
          </box>
        </box>
      )}
      {strip ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.error} wrapMode="none">{clip(strip, Math.max(1, width - 6))}</text></box> : null}
      {banner ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={banner.tone === "hard" ? theme.error : theme.warn} wrapMode="none">{clip(banner.text, Math.max(1, width - 6))}</text></box> : null}
    </box>
  )
}

/** The checklist rows, in the card and at the top of `/status`. */
export function ChecklistRows({ slots, theme }: { slots: ChecklistSlot[]; theme: Theme }) {
  const rows = checklistRows(slots)
  return (
    <box flexDirection="column" flexShrink={0}>
      <text fg={theme.dim} wrapMode="none">Before code work</text>
      {rows.length === 0 ? <text fg={theme.dim} wrapMode="none">Nothing to set.</text> : rows.map((row, i) => (
        <text key={i} fg={row === NO_TARGET_ROW ? theme.error : row.startsWith("✓") ? theme.success : theme.fg} wrapMode="none">{row}</text>
      ))}
    </box>
  )
}

/** `/checklist`: the rows, full screen. `t` asks for the target card, Esc or q goes back. */
export function ChecklistCard({ slots, preset, theme, onTarget, onBack }: { slots: ChecklistSlot[]; preset: string; theme: Theme; onTarget: () => void; onBack: () => void }) {
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
    else if (key.name === "t") onTarget()
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.dim} title={` ultra · ${preset} · checklist `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        <ChecklistRows slots={slots} theme={theme} />
        <text> </text>
        <text fg={theme.dim} wrapMode="none">t set target branch · Esc back</text>
      </box>
    </box>
  )
}

/**
 * The casual one-confirm card (§3.10). Enter is No, `y` is Yes, Esc is No; the arrows move the highlight.
 * Yes is absent on a detached HEAD, where the card only says what to do.
 */
export function TargetCard({ ask, theme, onPick }: { ask: TargetAsk; theme: Theme; onPick: (target: TargetValue | null, confirmDefault: boolean) => void }) {
  const view = targetCard(ask)
  const [yes, setYes] = useState(false)
  const choose = (value: boolean) => (value && view.target ? onPick(view.target, view.confirmDefault) : onPick(null, false))
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "n") choose(false)
    else if (key.name === "y") choose(true)
    else if (key.name === "return" || key.name === "enter") choose(yes)
    else if (view.yes && (key.name === "left" || key.name === "right" || key.name === "tab")) setYes((v) => !v)
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.accent} title={` ${view.title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        {view.lines.map((line, i) => <text key={i} fg={line.startsWith("⚠") ? theme.warn : theme.fg} wrapMode="word">{line}</text>)}
        <text> </text>
        <box flexDirection="row" gap={3}>
          <text fg={!yes || !view.yes ? theme.accent : theme.dim} wrapMode="none" onMouseDown={() => choose(false)}>{`${!yes || !view.yes ? "▸ " : "  "}[ No, not now ]`}</text>
          {view.yes ? <text fg={yes ? theme.accent : theme.dim} wrapMode="none" onMouseDown={() => choose(true)}>{`${yes ? "▸ " : "  "}[ ${view.yes} ]`}</text> : null}
        </box>
        <text fg={theme.dim} wrapMode="none">{view.yes ? "Enter = No · y = Yes · Esc = No" : "Enter or Esc = back"}</text>
      </box>
    </box>
  )
}

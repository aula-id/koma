import { useEffect, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { ChecklistSlot, LaneInfo, TargetAsk, TargetValue } from "./room-link.ts"
import { checklistRows, NO_TARGET_ROW, targetCard } from "./room-checklist.ts"
import { clip } from "./room-status.ts"

/** The casual (`chat`) layout: one transcript, a helper strip, a checklist strip. The room keeps the shell. */

const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/** One lane that is working or stuck. Idle and finished lanes are not shown. */
export type Helper = { avatar: string; name: string; glyph: string; spinning: boolean; tone: "info" | "warn" | "error"; text: string }

/** The busy or blocked lanes, one per avatar, a running lane first. */
export function helperItems(rows: LaneInfo[]): Helper[] {
  const byAvatar = new Map<string, LaneInfo[]>()
  for (const row of rows) byAvatar.set(row.avatar, [...(byAvatar.get(row.avatar) ?? []), row])
  const out: Helper[] = []
  for (const [avatar, lanes] of byAvatar) {
    const pick = (phase: string) => lanes.find((l) => l.phase === phase)
    const running = pick("running")
    const waiting = pick("waiting")
    const stuck = pick("paused") ?? pick("failed")
    const name = (running ?? stuck ?? lanes[0]!).display || avatar
    if (running) out.push({ avatar, name, glyph: "●", spinning: true, tone: "info", text: running.task || running.last_tool || "working" })
    else if (waiting) out.push({ avatar, name: waiting.display || avatar, glyph: "◷", spinning: false, tone: "warn", text: `waiting: ${waiting.waiting || "a slot"}` })
    else if (stuck) out.push({ avatar, name, glyph: stuck.phase === "failed" ? "✕" : "‖", spinning: false, tone: stuck.phase === "failed" ? "error" : "warn", text: stuck.phase === "failed" ? stuck.error || "failed" : "paused" })
  }
  return out
}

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

/** The strip under the transcript: who is working or blocked, as plain text rows with no per-lane timers. */
export function HelperStrip({ items, tick, theme, room }: { items: Helper[]; tick: number; theme: Theme; room: number }) {
  if (!items.length) return null
  const ink = { info: theme.info, warn: theme.warn, error: theme.error }
  const each = Math.max(12, Math.floor(room / Math.max(1, items.length)) - 3)
  return (
    <box height={1} flexShrink={0} paddingLeft={1}>
      <text wrapMode="none" fg={theme.dim}>
        {items.map((item, i) => (
          <span key={item.avatar}>
            {i ? " · " : ""}
            <span fg={ink[item.tone]}>{item.spinning ? SPIN[tick % SPIN.length] : item.glyph}</span>
            <span fg={theme.fg}>{` ${item.name} `}</span>
            <span fg={theme.dim}>{clip(item.text, Math.max(4, each - [...item.name].length - 3))}</span>
          </span>
        ))}
      </text>
    </box>
  )
}

/** The body of the chat layout: the transcript, then the strips. The transcript is the room's own, passed in. */
export function ChatBody({ transcript, helpers, tick, strip, theme, banner = null }: { transcript: ReactNode; helpers: Helper[]; tick: number; strip: string | null; theme: Theme; banner?: { tone: "soft" | "hard"; text: string } | null }) {
  const { width } = useTerminalDimensions()
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{transcript}</box>
      <HelperStrip items={helpers} tick={tick} theme={theme} room={width - 4 - 2} />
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

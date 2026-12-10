import { useEffect, useState } from "react"
import { useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { Action } from "./modes/bits.tsx"

const LABELS = ["Quit (k)", "Detach (d)", "Cancel (esc)"] as const
const DESCS = [
  "Quit session and stop current progress",
  "Detach and keep the session running",
  "Back to chat",
]
const HUB_LABELS = ["Close (c)", "Cancel (esc)"] as const
const HUB_CLOSE = 0
const HUB_CANCEL = 1
const SPINNER = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

export type QuitState = {
  working: number
  total: number
  selected: number
}

/** `ModeSnapshot::QuitConfirm` from the daemon. Null for every other mode. */
export function quitState(mode: unknown): QuitState | null {
  if (!mode || typeof mode !== "object" || !("QuitConfirm" in mode)) return null
  const body = (mode as { QuitConfirm?: { working?: number; total?: number; selected?: number } }).QuitConfirm
  return {
    working: body?.working ?? 0,
    total: body?.total ?? 0,
    selected: Math.min(2, Math.max(0, body?.selected ?? 2)),
  }
}

export type HubQuitStep = { kind: "move"; selected: number } | { kind: "close" } | { kind: "cancel" } | null

/** Key handling for the hub-scope dialog: two choices, Close and Cancel. */
export function hubQuitStep(selected: number, key: { name?: string; shift?: boolean }): HubQuitStep {
  const at = Math.min(HUB_CANCEL, Math.max(HUB_CLOSE, selected))
  if (key.name === "c") return { kind: "close" }
  if (key.name === "left" || key.name === "h") return { kind: "move", selected: Math.max(HUB_CLOSE, at - 1) }
  if (key.name === "right" || key.name === "l") return { kind: "move", selected: Math.min(HUB_CANCEL, at + 1) }
  if (key.name === "tab") return { kind: "move", selected: (at + 1) % 2 }
  if (key.name === "escape") return { kind: "cancel" }
  if (key.name === "return" || key.name === "enter") return at === HUB_CLOSE ? { kind: "close" } : { kind: "cancel" }
  return null
}

export function QuitScreen({
  state,
  theme,
  exiting,
  onPick,
  scope = "session",
}: {
  state: QuitState
  theme: Theme
  exiting: number | null
  onPick: (index: number) => void
  scope?: "session" | "hub"
}) {
  const [tick, setTick] = useState(0)
  const { width } = useTerminalDimensions()
  useEffect(() => {
    if (exiting == null) return
    const timer = setInterval(() => setTick((value) => value + 1), 80)
    return () => clearInterval(timer)
  }, [exiting])
  const glyph = SPINNER[tick % SPINNER.length] ?? "⠋"
  const selected = exiting ?? state.selected
  if (scope === "hub") {
    const at = Math.min(HUB_CANCEL, state.selected)
    // Buttons take about 26 columns plus the frame and the host padding.
    const hint = width - 26 - 8 >= 12 ? "Move (←/→)" : ""
    const sessions = state.working === 1 ? "session" : "sessions"
    return (
      <box border borderStyle="rounded" borderColor={theme.accent} title={state.working > 0 ? ` Confirm exit · ${state.working} ${sessions} working ` : " Confirm exit "} titleColor={theme.accent} flexDirection="column" flexShrink={0}>
        <text fg={theme.fg}>{exiting != null ? " Closing…" : " Close this terminal. Sessions keep running."}</text>
        <box flexDirection="row" columnGap={1} flexShrink={0}>
          {HUB_LABELS.map((label, index) => <Action plain key={label} label={label} primary={index === at} disabled={exiting != null} theme={theme} onPress={() => onPick(index)} />)}
          {exiting == null && hint ? <text fg={theme.dim}>{hint}</text> : null}
        </box>
      </box>
    )
  }
  const plural = state.working === 1 ? "session" : "sessions"
  const lead = exiting != null ? (exiting === 0 ? "Quitting…" : "Detaching…") : "Do you want to quit?"
  const hint = width - 38 - 8 >= 12 ? "Move (←/→)" : ""
  return (
    <box border borderStyle="rounded" borderColor={theme.accent} title=" Confirm exit " titleColor={theme.accent} flexDirection="column" flexShrink={0}>
      <text fg={theme.fg} wrapMode="none">{` ${lead}`}<span fg={theme.dim}>{` · ${DESCS[selected] ?? DESCS[2]}`}</span></text>
      {state.working > 0 ? (
        <text fg={theme.warn}>{` ${state.working} ${plural} still working — in-flight work will be lost.`}</text>
      ) : null}
      <box flexDirection="row" flexWrap="wrap" columnGap={1} flexShrink={0}>
        {LABELS.map((label, index) => {
          const spinning = exiting === index
          return <Action plain key={label} label={spinning ? `${glyph} ${label}` : label} primary={index === selected} disabled={exiting != null} theme={theme} onPress={() => onPick(index)} />
        })}
        {exiting == null && hint ? <text fg={theme.dim}>{hint}</text> : null}
      </box>
    </box>
  )
}

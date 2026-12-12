import { useEffect, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import {
  OVERLAY_BACK_KEYS, OVERLAY_KEYS, overlayKey, overlayMaxOffset, overlayRoom, overlayRows,
  type OverlayLine, type OverlaySpec, type OverlayTone,
} from "./room-overlay.ts"

/** The No-default buttons. */
export function Buttons({ no, yes, on, theme, onNo, onYes }: { no: string; yes: string; on: boolean; theme: Theme; onNo: () => void; onYes: () => void }) {
  return (
    <box flexDirection="row" gap={3}>
      <text fg={!on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onNo}>{`${!on ? "▸ " : "  "}[ ${no} ]`}</text>
      <text fg={on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onYes}>{`${on ? "▸ " : "  "}[ ${yes} ]`}</text>
    </box>
  )
}

/** The No-default keys: Enter = No, `y` = Yes, Esc = No; the arrows move the highlight. */
export function useConfirmKeys(onNo: () => void, onYes: () => void, active = true) {
  const [yes, setYes] = useState(false)
  useKeyboard((key) => {
    if (!active || key.eventType === "release") return
    const step = overlayKey(yes, true, key)
    setYes(step.yes)
    if (step.answer === undefined) return
    if (step.answer) onYes()
    else onNo()
  })
  return yes
}

function ink(theme: Theme, tone: OverlayTone | undefined): string {
  switch (tone) {
    case "dim": return theme.dim
    case "warn": return theme.warn
    case "error": return theme.error
    case "success": return theme.success
    default: return theme.fg
  }
}

/** How long a guarded prompt ignores the keyboard after it opens. */
export const GUARD_MS = 700

/**
 * The yes/no every /ultra decision uses. It is as wide as its parent, has a rounded border and takes
 * the keys while it is open. Taller than 60% of the screen and it scrolls (space, PgUp/PgDn).
 * `children` are extra rows (a brief, an editor) shown under the lines, `extra` is how many rows they take.
 */
export function ConfirmOverlay({ theme, spec, onAnswer, onDismiss, children, extra = 0, active = true, tone = "accent", guarded = false }: {
  theme: Theme; spec: OverlaySpec; onAnswer: (yes: boolean) => void
  /** When set, Esc calls this instead of answering No. */
  onDismiss?: () => void
  children?: ReactNode; extra?: number; active?: boolean; tone?: "accent" | "warn"
  /** For a prompt that opens on its own: keys do nothing for a moment, and `y` only highlights Yes (Enter answers). */
  guarded?: boolean
}) {
  const { width, height } = useTerminalDimensions()
  const [offset, setOffset] = useState(0)
  const [yesOn, setYesOn] = useState(false)
  const [armed, setArmed] = useState(!guarded)
  useEffect(() => {
    if (!guarded) return
    const timer = setTimeout(() => setArmed(true), GUARD_MS)
    return () => clearTimeout(timer)
  }, [guarded])
  const room = overlayRoom(height, extra)
  const { shown, scroll } = overlayRows(spec, width, room, offset)
  const hasYes = spec.yes !== null
  const max = overlayMaxOffset(spec, width, room)
  useKeyboard((key) => {
    if (!active || key.eventType === "release") return
    if (!armed) return
    if (scroll && !key.ctrl && !key.meta) {
      const page = Math.max(1, room - 1)
      if (key.name === "space" || key.name === " ") return setOffset(key.shift ? Math.max(0, offset - page) : Math.min(max, offset + page))
      if (key.name === "pagedown") return setOffset(Math.min(max, offset + page))
      if (key.name === "pageup") return setOffset(Math.max(0, offset - page))
    }
    if (onDismiss && key.name === "escape") return onDismiss()
    // A stray `y` typed into the composer when the prompt pops up must not answer it.
    if (guarded && key.name === "y" && !key.ctrl && !key.meta) return setYesOn(true)
    const step = overlayKey(yesOn, hasYes, key)
    // An answer leaves the highlight where it was: the caller may refuse it (a brief not read yet).
    if (step.answer === undefined) setYesOn(step.yes)
    else onAnswer(step.answer)
  })
  const keys = spec.keys ?? (hasYes ? OVERLAY_KEYS : OVERLAY_BACK_KEYS)
  return (
    <box
      flexDirection="column"
      flexShrink={0}
      border
      borderStyle="rounded"
      borderColor={tone === "warn" ? theme.warn : theme.accent}
      title={` ${spec.title} `}
      titleColor={theme.accent}
      backgroundColor={theme.bg}
      paddingLeft={1}
      paddingRight={1}
    >
      {shown.map((line: OverlayLine, i) => <text key={i} fg={ink(theme, line.tone)} wrapMode="none">{line.text || " "}</text>)}
      {children}
      <text> </text>
      {hasYes
        ? <Buttons no={spec.no} yes={spec.yes!} on={yesOn} theme={theme} onNo={() => onAnswer(false)} onYes={() => onAnswer(true)} />
        : <text fg={theme.accent} wrapMode="none" onMouseDown={() => onAnswer(false)}>{`▸ [ ${spec.no} ]`}</text>}
      <text fg={theme.dim} wrapMode="none">{scroll ? `${keys} · space/PgUp/PgDn scroll` : keys}</text>
    </box>
  )
}

/** A panel (`/tasks`, `/minion`, `/budget`, `/model`) has no composer: its confirm sits at the bottom of its column. */
export function PanelOverlay({ theme, children }: { theme: Theme; children: ReactNode }) {
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} justifyContent="flex-end">
      {children}
    </box>
  )
}

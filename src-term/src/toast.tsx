import { useEffect, useRef, useState } from "react"
import { useColumns } from "./columns.ts"
import type { Theme } from "./theme.ts"

export type LocalNotice = { id: string; text: string; kind?: "info" | "error" }

const INFO_MS = 3000
const ERROR_MIN_MS = 6000
const ERROR_MAX_MS = 20000
const ERROR_MS_PER_CHAR = 60
const MAX_ROWS = 3
/** Columns the border, padding, gap and countdown take from the toast width. */
const CHROME = 16

/** How long a toast stays: errors are read, so they scale with length. */
export function toastLifetime(kind: string, text: string): number {
  if (kind !== "error") return INFO_MS
  return Math.min(ERROR_MAX_MS, Math.max(ERROR_MIN_MS, text.length * ERROR_MS_PER_CHAR))
}

/** At most `rows` rows of `width` cells, the last one ending in an ellipsis when text was cut. */
export function toastRows(text: string, width: number, rows = MAX_ROWS): string[] {
  const w = Math.max(8, width)
  const all: string[] = []
  for (const line of text.split("\n")) {
    let rest = line.trim()
    while (rest.length > w) {
      let at = rest.lastIndexOf(" ", w)
      if (at <= 0) at = w
      all.push(rest.slice(0, at))
      rest = rest.slice(at).trim()
    }
    if (rest.length > 0) all.push(rest)
  }
  if (all.length <= rows) return all
  const out = all.slice(0, rows)
  const last = out[rows - 1]!
  out[rows - 1] = (last.length >= w ? last.slice(0, w - 1) : last).trimEnd() + "\u2026"
  return out
}

/** Key by notification ID so new events get their own countdown and dismissal. */
export function Toast({ id, kind, text, theme, hidden = false, onDismiss }: {
  id: string
  kind: string
  text: string
  theme: Theme
  hidden?: boolean
  onDismiss?: () => void
}) {
  const lifetime = toastLifetime(kind, text)
  const [dismissed, setDismissed] = useState(false)
  // Whole seconds only: the box repaints once a second, not ten times.
  const [seconds, setSeconds] = useState(Math.max(1, Math.ceil(lifetime / 1000)))
  const [hovered, setHovered] = useState(false)
  const hoverRef = useRef(false)
  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss
  const columns = useColumns()

  function dismiss() {
    setDismissed(true)
    dismissRef.current?.()
  }

  useEffect(() => {
    if (dismissed) return
    let remain = lifetime
    let last = Date.now()
    const timer = setInterval(() => {
      const now = Date.now()
      if (!hoverRef.current) remain -= now - last
      last = now
      if (remain <= 0) {
        clearInterval(timer)
        setDismissed(true)
        dismissRef.current?.()
      } else setSeconds(Math.max(1, Math.ceil(remain / 1000)))
    }, 100)
    return () => clearInterval(timer)
  }, [id, dismissed, lifetime])

  if (hidden || dismissed) return null
  const rows = toastRows(text, columns - CHROME)
  return <box border borderStyle="rounded" borderColor={theme.dim} backgroundColor={theme.bg} flexShrink={0} flexDirection="row" paddingLeft={1} paddingRight={1} marginBottom={1} gap={1} onMouseOver={() => { hoverRef.current = true }} onMouseOut={() => { hoverRef.current = false }}>
    <box flexDirection="column" flexGrow={1} flexBasis={0} minWidth={0}>
      {rows.map((row, i) => <text key={i} wrapMode="none" fg={kind === "error" ? theme.error : theme.fg} selectable>{row}</text>)}
    </box>
    <box flexDirection="row" flexShrink={0} height={1} gap={1}>
      <text fg={theme.dim}>{`${seconds}s`}</text>
      <box width={3} height={1} onMouseOver={() => setHovered(true)} onMouseOut={() => setHovered(false)} onMouseDown={dismiss}>
        <text fg={hovered ? theme.accent : theme.dim}>[x]</text>
      </box>
    </box>
  </box>
}

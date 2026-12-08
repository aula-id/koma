import { useMemo, useRef } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { ScrollBoxRenderable } from "@opentui/core"
import { BORDER_BOTTOM, scrollbars, type Theme } from "../theme.ts"
import { Lines, Note, OVERLAY_BODY, OVERLAY_HEIGHT, Paragraphs, type Line } from "./bits.tsx"
import { clip, flag, num, rec, rows, str, type Rec } from "./read.ts"

export const isRunning = (agent: Rec | null | undefined) => str(agent?.status) === "running"

const ellipsize = (text: string, max: number) => {
  const chars = [...text]
  if (chars.length <= max) return text
  return max <= 1 ? "…" : `${chars.slice(0, max - 1).join("")}…`
}

/** Footer built from the selected row so it never advertises a key that would do nothing.
 * With a width, whole segments drop by priority (background, view, move, kill) and esc stays. */
export function panelHint(agent: Rec | null | undefined, armed: boolean, width = Infinity): string {
  const label = str(agent?.label) || str(agent?.name) || "sub-agent"
  if (armed) {
    const tail = "? enter confirm · esc cancel"
    const room = Number.isFinite(width) ? Math.max(1, width - 1 - [..."kill "].length - [...tail].length) : Infinity
    const text = ` kill ${ellipsize(label, room)}${tail}`
    return Number.isFinite(width) && [...text].length > width ? ` ${ellipsize("enter confirm · esc cancel", Math.max(1, width - 1))}` : text
  }
  const running = isRunning(agent)
  const segments: { text: string; drop: number }[] = [{ text: "↑↓", drop: 3 }]
  if (agent) segments.push({ text: "enter view", drop: 2 })
  if (agent && running && !flag(agent.detached)) segments.push({ text: "ctrl+b background", drop: 1 })
  if (agent && running) segments.push({ text: "ctrl+x kill", drop: 4 })
  const build = (list: { text: string }[]) => ` ${[...list.map((x) => x.text), "esc close"].join(" · ")}`
  let kept = segments
  while (kept.length > 0 && [...build(kept)].length > width) {
    const worst = kept.reduce((a, x) => (x.drop < a.drop ? x : a))
    kept = kept.filter((x) => x !== worst)
  }
  return build(kept)
}

export function SubagentPanel({
  agents,
  pending,
  selected,
  theme,
  armed = false,
  onMove,
}: {
  agents: Rec[]
  pending: Rec[]
  selected: number
  theme: Theme
  armed?: boolean
  onMove: (index: number) => void
}) {
  const lines: Line[] = agents.map((row) => ({ label: str(row.label) || str(row.name), detail: str(row.status), split: true }))
  const current = agents[selected]
  const live = str(current?.live_text)
  const detail = current
    ? [str(current.status), flag(current.detached) ? "background" : "attached", clip(live, 200) || " "]
    : []
  const queued = pending.length
  const { width: columns } = useTerminalDimensions()
  return (
    <box border borderStyle="rounded" borderColor={theme.dim} flexDirection="column" height={OVERLAY_HEIGHT} flexShrink={0} title=" sub-agents " titleColor={theme.dim}>
      <box flexDirection="row" flexGrow={1} minHeight={0}>
        {agents.length === 0 ? (
          <box flexGrow={1} paddingLeft={1} flexDirection="column">
            <text fg={theme.dim}>No sub-agents yet</text>
            {queued > 0 ? <text fg={theme.dim}>{`+${queued} queued`}</text> : null}
          </box>
        ) : (
          <>
            <box width={"45%"} minWidth={18} flexShrink={0} minHeight={0} flexDirection="column">
              <Lines rows={lines} selected={selected} theme={theme} visible={OVERLAY_BODY - (queued > 0 ? 1 : 0)} onPress={onMove} />
              {queued > 0 ? <text height={1} flexShrink={0} fg={theme.dim}>{` +${queued} queued`}</text> : null}
            </box>
            <box flexGrow={1} flexBasis={0} minWidth={0} paddingLeft={1}>
              <Paragraphs lines={detail.slice(0, OVERLAY_BODY)} theme={theme} />
            </box>
          </>
        )}
      </box>
      <text fg={armed ? theme.warn : theme.dim} wrapMode="none">{panelHint(current, armed, columns - 2)}</text>
    </box>
  )
}

export const VIEWER_MESSAGES = 40
export const VIEWER_BYTES = 256 * 1024
export const VIEWER_LIVE_CHARS = 64 * 1024

export function viewerTail(messages: Rec[], maxMessages: number, maxBytes: number): { from: number; rows: Rec[] } {
  let from = messages.length
  let bytes = 0
  while (from > 0 && messages.length - from < maxMessages) {
    const size = str(messages[from - 1]!.content).length
    if (from < messages.length && bytes + size > maxBytes) break
    bytes += size
    from--
  }
  return { from, rows: messages.slice(from) }
}

const lastChars = (text: string, max: number) => (text.length > max ? text.slice(text.length - max) : text)

export function AgentViewer({ agent, theme }: { agent: Rec | null; theme: Theme }) {
  const source = agent?.messages
  const tail = useMemo(() => viewerTail(rows(source), VIEWER_MESSAGES, VIEWER_BYTES), [source])
  const scroll = useRef<ScrollBoxRenderable | null>(null)
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "up") scroll.current?.scrollBy(-1)
    if (key.name === "down") scroll.current?.scrollBy(1)
    if (key.name === "pageup") scroll.current?.scrollBy(-1, "viewport")
    if (key.name === "pagedown") scroll.current?.scrollBy(1, "viewport")
    if (key.name === "home") scroll.current?.scrollTo(0)
    if (key.name === "end") scroll.current?.scrollTo(scroll.current.scrollHeight)
  })
  const live = lastChars(str(agent?.live_text), VIEWER_LIVE_CHARS)
  const hidden = tail.from + num(agent?.messages_base)
  return (
    <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column" backgroundColor={theme.bg}>
      <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}>{` ${str(agent?.label) || str(agent?.name) || "sub-agent"}`}</text>
      <box height={1} flexShrink={0} border={BORDER_BOTTOM} borderColor={theme.dim} />
      <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column" paddingLeft={1} paddingTop={1}>
<scrollbox ref={scroll} flexGrow={1} minHeight={0} scrollY stickyScroll stickyStart="bottom" focusable={false} scrollbarOptions={scrollbars(theme)}>{hidden > 0 ? <text key="earlier" fg={theme.dim}>{`… ${hidden} earlier messages`}</text> : null}{tail.rows.map((row, i) => <text key={tail.from + i} fg={theme.fg}>{`${str(row.role)}\n${lastChars(str(row.content), VIEWER_BYTES)}`}</text>)}{live ? <text fg={theme.fg}>{live}</text> : null}</scrollbox>
      </box>
      <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}> ↑↓ pgup/pgdn scroll · home/end · esc back</text>
    </box>
  )
}

export function agentAt(agents: unknown, index: number | null): Rec | null {
  if (index == null) return null
  const list = rows(agents)
  return list[index] ? rec(list[index]) : null
}

export function asAgents(value: unknown): Rec[] {
  return rows(value)
}

export { num }

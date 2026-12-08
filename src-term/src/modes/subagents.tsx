import { memo, useEffect, useMemo, useRef, useState } from "react"
import { useKeyboard, useRenderer, useTerminalDimensions } from "@opentui/react"
import { SyntaxStyle, type BoxRenderable, type ScrollBoxRenderable } from "@opentui/core"
import { scrollbars, type Theme } from "../theme.ts"
import { syntaxStyles } from "../syntax.ts"
import { AssistantCard, MarkdownBody, UserBand } from "../chat.tsx"
import type { ChatMessage } from "../protocol.ts"
import { Lines, OVERLAY_BODY, OVERLAY_HEIGHT, type Line } from "./bits.tsx"
import { clip, flag, num, rec, rows, str, type Rec } from "./read.ts"

export const isRunning = (agent: Rec | null | undefined) => str(agent?.status) === "running"

const ellipsize = (text: string, max: number) => {
  const chars = [...text]
  if (chars.length <= max) return text
  return max <= 1 ? "…" : `${chars.slice(0, max - 1).join("")}…`
}

type Segment = { text: string; drop: number }

/** Join segments, dropping the lowest `drop` first until the row fits. `tail` always stays. */
function fitSegments(segments: Segment[], tail: string, width: number): string {
  const build = (list: Segment[]) => ` ${[...list.map((x) => x.text), tail].join(" · ")}`
  let kept = segments
  while (kept.length > 0 && [...build(kept)].length > width) {
    const worst = kept.reduce((a, x) => (x.drop < a.drop ? x : a))
    kept = kept.filter((x) => x !== worst)
  }
  return build(kept)
}

/** Footer built from the selected row so it never advertises a key that would do nothing.
 * With a width, whole segments drop by priority (background, view, move, kill) and Close stays. */
export function panelHint(agent: Rec | null | undefined, armed: boolean, width = Infinity): string {
  const label = str(agent?.label) || str(agent?.name) || "sub-agent"
  if (armed) {
    const tail = "? Confirm (enter) · Cancel (esc)"
    const room = Number.isFinite(width) ? Math.max(1, width - 1 - [..."Kill "].length - [...tail].length) : Infinity
    const text = ` Kill ${ellipsize(label, room)}${tail}`
    return Number.isFinite(width) && [...text].length > width ? fitSegments([{ text: "Confirm (enter)", drop: 1 }], "Cancel (esc)", width) : text
  }
  const running = isRunning(agent)
  const segments: Segment[] = [{ text: "Move (↑↓)", drop: 3 }]
  if (agent) segments.push({ text: "View (enter)", drop: 2 })
  if (agent && running && !flag(agent.detached)) segments.push({ text: "Background (ctrl+b)", drop: 1 })
  if (agent && running) segments.push({ text: "Kill (ctrl+x)", drop: 4 })
  return fitSegments(segments, "Close (esc)", width)
}

/** One readable line from Markdown: no code ticks, list markers, headings or emphasis marks. */
export function plainLine(line: string): string {
  return line
    .replace(/^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|\d+[.)]\s+)/, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/`+/g, "")
    .replace(/(\*\*|__)(.*?)\1/g, "$2")
    .replace(/\s+/g, " ")
    .trim()
}

/** The newest non-empty line of a reply, as plain text. Reads only the tail of a long reply. */
export function latestLine(text: string): string {
  const tail = text.length > 4096 ? text.slice(-4096) : text
  const lines = tail.split("\n")
  for (let i = lines.length - 1; i >= 0; i--) {
    const plain = plainLine(lines[i]!)
    if (plain && !/^`{3,}|^[-*_]{3,}$/.test(lines[i]!.trim())) return plain
  }
  return ""
}

/** The newest assistant text the row carries, for a finished agent with no live text. */
function lastReply(agent: Rec): string {
  const list = rows(agent.messages)
  for (let i = list.length - 1; i >= 0 && i >= list.length - 8; i--) {
    const message = rec(list[i])
    if (str(message.role) === "assistant" && str(message.content).trim()) return str(message.content)
  }
  return ""
}

/** Width of a box after layout, seeded from an estimate so the first frame already fits. */
function useWidth(seed: number) {
  const renderer = useRenderer()
  const ref = useRef<BoxRenderable | null>(null)
  const [width, setWidth] = useState<number | null>(null)
  useEffect(() => {
    const read = () => {
      const node = ref.current
      if (!node) return
      const next = Math.max(1, Math.floor(node.width))
      setWidth((prev) => (prev === next ? prev : next))
    }
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])
  return { ref, width: Math.max(1, width ?? seed) }
}

/** Border plus hint: the rows an overlay spends on chrome. */
const PANEL_CHROME = 3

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
  const queued = pending.length
  const { width: columns } = useTerminalDimensions()
  // Root padding (4) and border (2); the list takes 45% (at least 18), the detail its own left pad.
  const inner = Math.max(1, columns - 6)
  const { ref: detailRef, width: detailWidth } = useWidth(Math.max(1, inner - Math.max(18, Math.ceil(inner * 0.45))))
  // The daemon-side `latest` survives lean shaping and the turn commit; the rest is the fallback for older daemons.
  const latest = current ? plainLine(str(current.latest)) || latestLine(str(current.live_text)) || latestLine(lastReply(current)) : ""
  const detail: { key: string; value: string }[] = current
    ? [
        { key: "Mode", value: flag(current.detached) ? "background" : "attached" },
        // Always two rows, so the panel does not change height when an agent finishes.
        { key: "Latest", value: latest || "No output yet" },
      ]
    : []
  const listRows = agents.length === 0 ? 1 + (queued > 0 ? 1 : 0) : Math.min(OVERLAY_BODY, agents.length + (queued > 0 ? 1 : 0))
  const height = Math.min(OVERLAY_HEIGHT, PANEL_CHROME + Math.max(listRows, detail.length, 1))
  const keyWidth = 7
  // The measured box includes its one-column left pad.
  const valueWidth = Math.max(1, detailWidth - 1 - keyWidth)
  return (
    <box border borderStyle="rounded" borderColor={theme.dim} flexDirection="column" height={height} flexShrink={0} title=" sub-agents " titleColor={theme.dim}>
      <box flexDirection="row" flexGrow={1} minHeight={0}>
        {agents.length === 0 ? (
          <box flexGrow={1} paddingLeft={1} flexDirection="column">
            <text fg={theme.dim}>No sub-agents yet</text>
            {queued > 0 ? <text fg={theme.dim}>{`+${queued} queued`}</text> : null}
          </box>
        ) : (
          <>
            <box width={"45%"} minWidth={18} flexShrink={0} minHeight={0} flexDirection="column">
              <Lines rows={lines} selected={selected} theme={theme} visible={Math.min(OVERLAY_BODY, height - PANEL_CHROME) - (queued > 0 ? 1 : 0)} onPress={onMove} />
              {queued > 0 ? <text height={1} flexShrink={0} fg={theme.dim}>{` +${queued} queued`}</text> : null}
            </box>
            <box ref={detailRef} flexGrow={1} flexBasis={0} minWidth={0} paddingLeft={1} flexDirection="column">
              {detail.map((row) => (
                <text key={row.key} height={1} flexShrink={0} wrapMode="none">
                  <span fg={theme.dim}>{row.key.padEnd(keyWidth)}</span>
                  <span fg={theme.fg}>{ellipsize(row.value, valueWidth)}</span>
                </text>
              ))}
            </box>
          </>
        )}
      </box>
      <text height={1} flexShrink={0} fg={armed ? theme.warn : theme.dim} wrapMode="none">{panelHint(current, armed, columns - 6)}</text>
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

/** Viewer footer in `Action (key)` form; Top/End drops first, Back stays. */
export function viewerHint(width = Infinity): string {
  return fitSegments([{ text: "Scroll (↑↓/pgup/pgdn)", drop: 2 }, { text: "Top/End (home/end)", drop: 1 }], "Back (esc)", width)
}

const statusColor = (status: string, theme: Theme) =>
  status === "running" ? theme.accent : /fail|error|kill|cancel|abort|interrupt/i.test(status) ? theme.warn : theme.success

/** One committed message. Keyed by its absolute index and memoised on the message object,
 * so a new snapshot that keeps the same rows re-renders nothing here. */
const ViewerRow = memo(function ViewerRow({ message, theme, syntaxStyle }: { message: Rec; theme: Theme; syntaxStyle: SyntaxStyle }) {
  const role = str(message.role)
  const content = lastChars(str(message.content), VIEWER_BYTES)
  const typed = useMemo<ChatMessage>(() => ({ role: "user", content } as ChatMessage), [content])
  if (role === "system") return <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}>▸ system prompt</text>
  if (role === "user") return <UserBand message={typed} theme={theme} />
  if (role === "tool") {
    const first = clip(content.split("\n").find((l) => l.trim()) ?? "", 200)
    return <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}>{`  ↳ ${first || "tool result"}`}</text>
  }
  const calls = rows(message.tool_calls).map((call) => str(rec(rec(call).function).name) || str(rec(call).name)).filter(Boolean)
  if (!content.trim() && calls.length === 0) return null
  return (
    <AssistantCard theme={theme}>
      {content.trim() ? <MarkdownBody content={content} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} /> : null}
      {calls.length > 0 ? <text fg={theme.dim} wrapMode="none">{calls.map((name) => `• ${name}`).join("  ")}</text> : null}
    </AssistantCard>
  )
}, (a, b) => a.message === b.message && a.theme === b.theme && a.syntaxStyle === b.syntaxStyle)

/** A style built from the theme when the caller does not pass the app's. Freed on unmount. */
function useViewerStyle(theme: Theme, given?: SyntaxStyle): SyntaxStyle {
  const renderer = useRenderer()
  const own = useMemo(() => (given ? null : SyntaxStyle.fromStyles(syntaxStyles(theme), renderer.nativeScene)), [given, theme, renderer])
  useEffect(() => () => own?.destroy(), [own])
  return given ?? own!
}

export function AgentViewer({ agent, theme, syntaxStyle }: { agent: Rec | null; theme: Theme; syntaxStyle?: SyntaxStyle }) {
  const source = agent?.messages
  const tail = useMemo(() => viewerTail(rows(source), VIEWER_MESSAGES, VIEWER_BYTES), [source])
  const style = useViewerStyle(theme, syntaxStyle)
  const scroll = useRef<ScrollBoxRenderable | null>(null)
  const { width: columns } = useTerminalDimensions()
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "up") scroll.current?.scrollBy(-1)
    if (key.name === "down") scroll.current?.scrollBy(1)
    if (key.name === "pageup") scroll.current?.scrollBy(-1, "viewport")
    if (key.name === "pagedown") scroll.current?.scrollBy(1, "viewport")
    if (key.name === "home") scroll.current?.scrollTo(0)
    if (key.name === "end") scroll.current?.scrollTo(scroll.current.scrollHeight)
  })
  const status = str(agent?.status) || "idle"
  const running = status === "running"
  const lastMessage = tail.rows[tail.rows.length - 1]
  const rawLive = lastChars(str(agent?.live_text), VIEWER_LIVE_CHARS)
  // A finished reply can linger in live_text after it is committed; do not draw it twice.
  const live = rawLive.trim() && !(lastMessage && str(lastMessage.role) === "assistant" && str(lastMessage.content).trim() === rawLive.trim()) ? rawLive : ""
  const hidden = tail.from + num(agent?.messages_base)
  // Root padding (4), border (2), inner padding (2).
  const inner = Math.max(10, columns - 8)
  const status_ = ` · ${status} `
  const label = ellipsize(str(agent?.label) || str(agent?.name) || "sub-agent", Math.max(1, inner - 2 - [...status_].length))
  return (
    <box
      flexGrow={1}
      flexBasis={0}
      minHeight={0}
      flexDirection="column"
      backgroundColor={theme.bg}
      border
      borderStyle="rounded"
      borderColor={theme.dim}
      title={` ${label}${status_}`}
      titleColor={statusColor(status, theme)}
      paddingLeft={1}
      paddingRight={1}
    >
      <scrollbox ref={scroll} flexGrow={1} minHeight={0} scrollY stickyScroll stickyStart="bottom" focusable={false} scrollbarOptions={scrollbars(theme)} contentOptions={{ flexDirection: "column", gap: 1, paddingRight: 1, paddingTop: 1 }}>
        {hidden > 0 ? <text key="earlier" fg={theme.dim}>{`… ${hidden} earlier messages`}</text> : null}
        {tail.rows.map((row, i) => <ViewerRow key={tail.from + i} message={row} theme={theme} syntaxStyle={style} />)}
        {live ? (
          <AssistantCard key="live" theme={theme}>
            <MarkdownBody content={live} syntaxStyle={style} fg={theme.fg} bg={theme.bg} streaming={running} />
          </AssistantCard>
        ) : null}
      </scrollbox>
      <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}>{viewerHint(inner)}</text>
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

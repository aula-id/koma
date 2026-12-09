import { useRef, useState } from "react"
import { useTerminalDimensions } from "@opentui/react"
import type { Renderable } from "@opentui/core"
import type { Theme } from "./theme.ts"
import type { Tone } from "./room-status.ts"
import { agentCols, agentLine, agentSub, changeLine, coderFit, coderWindow, CHANGE_ROWS, SMALL_LINE, tooSmallLines, type AgentRow, type ChangeRow, type Seg } from "./room-agents.ts"
import { spinGlyph, type GoalRow } from "./room-swarm.ts"

/**
 * The boxes of the approved layouts. Each one is plain text rows (one `<text>` per row, no
 * scrollbox, no markdown, no timer), cut to the rows the box has. The one spinner tick comes from
 * the room. Only the coder part of the agents box and the goal box scroll, and only by the wheel.
 */

const inkOf = (theme: Theme, tone: Tone | "fg") => (tone === "fg" ? theme.fg : theme[tone] ?? theme.fg)

/** One text row made of coloured pieces. */
function SegRow({ segs, theme }: { segs: Seg[]; theme: Theme }) {
  return <text wrapMode="none" flexShrink={0}>{segs.map((s, i) => <span key={i} fg={inkOf(theme, s.tone)}>{s.text}</span>)}</text>
}

/** The box's measured height, kept as state; `guess` serves until the first layout. */
function useBoxHeight(guess: number): { height: number; onSize: (this: Renderable) => void } {
  const [height, setHeight] = useState(guess)
  const onSize = useRef(function (this: Renderable) {
    const next = this.height
    if (next > 0) setHeight((current) => (current === next ? current : next))
  }).current
  return { height, onSize }
}

type Wheel = { scroll?: { direction?: string } }
/** A wheel-driven top row that never needs to know the content: the window clamps it. */
function useTop(): [number, (event: Wheel) => void] {
  const [top, setTop] = useState(0)
  return [top, (event) => {
    const d = event.scroll?.direction
    if (d === "up") setTop((v) => Math.max(0, v - 1))
    else if (d === "down") setTop((v) => v + 1)
  }]
}

/**
 * `agents · $total`: the bots pinned (one line each), a divider, the coders (a task line under the name only when there is a task, the
 * only part that scrolls, with `↓ N more` on the bottom edge), and the pinned limit line.
 */
export function AgentsBox({ bots, coders, title, limit, tick, width, theme, stacked = false }: { bots: AgentRow[]; coders: AgentRow[]; title: string; limit: Seg; tick: number; width: number; theme: Theme; stacked?: boolean }) {
  const { height: screen } = useTerminalDimensions()
  const { height, onSize } = useBoxHeight(Math.max(8, screen - 13))
  const [top, wheel] = useTop()
  const inner = Math.max(8, width - 4)
  const all = [...bots, ...coders]
  const cols = agentCols(all, inner)
  const spin = spinGlyph(tick)
  // Border (2) + the bots + the divider + the limit line; the rest holds the coders (one row, or two with a task).
  const room = Math.max(0, height - 2 - bots.length - 1 - 1)
  const win = coderFit(coders, room, top)
  const more = [win.above ? `↑ ${win.above}` : "", win.below ? `↓ ${win.below} more` : ""].filter(Boolean).join(" ")
  return (
    <box
      width={width} flexShrink={0} flexDirection="column" flexGrow={stacked ? 1 : 0} flexBasis={stacked ? 0 : undefined} minHeight={0} overflow="hidden"
      border borderStyle="rounded" borderColor={theme.dim} title={` ${title} `} titleColor={theme.accent} bottomTitle={more ? ` ${more} ` : undefined} bottomTitleAlignment="right"
      paddingLeft={1} paddingRight={1} onSizeChange={onSize} onMouseScroll={wheel}
    >
      {bots.map((row) => <SegRow key={row.avatar} segs={agentLine(row, inner, cols, spin)} theme={theme} />)}
      <text fg={theme.dim} wrapMode="none" flexShrink={0}>{"─".repeat(inner)}</text>
      {coders.slice(win.start, win.start + win.shown).map((row) => (
        <box key={row.avatar} flexDirection="column" flexShrink={0}>
          <SegRow segs={agentLine(row, inner, cols, spin)} theme={theme} />
          {row.sub ? <SegRow segs={agentSub(row, inner)} theme={theme} /> : null}
        </box>
      ))}
      <box flexGrow={1} />
      <SegRow segs={[{ text: limit.text.slice(0, inner), tone: limit.tone }]} theme={theme} />
    </box>
  )
}

/** The six newest files, never scrolling and never growing: always `CHANGE_ROWS` rows high. */
export function ChangesBox({ rows, title, swarm, width, theme }: { rows: ChangeRow[]; title: string; swarm: boolean; width: number; theme: Theme }) {
  const inner = Math.max(8, width - 4)
  const nameW = Math.min(10, Math.max(4, ...rows.map((r) => [...r.coder].length)))
  return (
    <box width={width} height={CHANGE_ROWS + 2} flexShrink={0} flexDirection="column" overflow="hidden" border borderStyle="rounded" borderColor={theme.dim} title={` ${title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1}>
      {Array.from({ length: CHANGE_ROWS }, (_, i) => rows[i]
        ? <SegRow key={i} segs={changeLine(rows[i]!, inner, swarm, nameW)} theme={theme} />
        : <text key={i} wrapMode="none"> </text>)}
    </box>
  )
}

/** The ultracode goal box: the phases, then the merge queue, scrolled by the wheel. */
export function GoalBox({ rows, title, width, theme }: { rows: GoalRow[]; title: string; width: number; theme: Theme }) {
  const { height: screen } = useTerminalDimensions()
  const { height, onSize } = useBoxHeight(Math.max(8, screen - 13))
  const [top, wheel] = useTop()
  const inner = Math.max(8, width - 3)
  const shown = Math.max(0, height - 2)
  const win = coderWindow(rows.length, shown, top)
  const more = [win.above ? `↑ ${win.above}` : "", win.below ? `↓ ${win.below} more` : ""].filter(Boolean).join(" ")
  return (
    <box
      width={width} flexShrink={0} flexDirection="column" minHeight={0} overflow="hidden"
      border borderStyle="rounded" borderColor={theme.dim} title={` ${title} `} titleColor={theme.accent} bottomTitle={more ? ` ${more} ` : undefined} bottomTitleAlignment="right"
      paddingLeft={1} onSizeChange={onSize} onMouseScroll={wheel}
    >
      {rows.slice(win.start, win.start + win.shown).map((row, i) => (
        <text key={win.start + i} fg={inkOf(theme, row.tone)} wrapMode="none">{[...row.text].slice(0, inner).join("") || " "}</text>
      ))}
    </box>
  )
}

/** What a terminal that is too small shows in the place of the layout. No collapsed layout exists. */
export function SmallNote({ theme }: { theme: Theme }) {
  return (
    <box flexGrow={1} flexBasis={0} minHeight={0} justifyContent="center" alignItems="center" paddingLeft={2} paddingRight={2}>
      <text fg={theme.warn} wrapMode="word">{SMALL_LINE}</text>
    </box>
  )
}

/** The whole /ultra screen on a terminal under the minimum. Esc (handled by the room) goes back to the coding agent. */
export function UltraTooSmall({ theme, width, height }: { theme: Theme; width: number; height: number }) {
  return (
    <box flexGrow={1} flexDirection="column" justifyContent="center" alignItems="center" backgroundColor={theme.bg} paddingLeft={2} paddingRight={2}>
      {tooSmallLines(width, height).map((line, i) => (
        <text key={i} fg={i === 0 ? theme.warn : i === 3 ? theme.accent : theme.dim} wrapMode="word">{line || " "}</text>
      ))}
    </box>
  )
}

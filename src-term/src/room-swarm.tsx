import { useMemo, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { LandInfo, LaneInfo, LineupMember, SwarmStatus, TargetAsk, TargetValue } from "./room-link.ts"
import type { Tone } from "./room-status.ts"
import { clip } from "./room-status.ts"
import {
  askIntro, foldedLine, gridRows, landCard, newBranchProblem, phaseBar, queueLine, queueRows, planRows, spinGlyph, summaryLine, swarmTiles, targetConfirm,
  targetRows, tileRows, tilesPerRow, COLLAPSE_BELOW, TILE_LIMIT,
} from "./room-swarm.ts"

/**
 * The ultracode `swarm` body (design §11.3). Memory rules (§11.5): a tile is plain text, never a
 * scrollbox, a markdown body or a timer; the one spinner tick comes from the room; the number of
 * tiles is capped at 12 whatever the number of lanes; the tiles are built from stable arrays
 * (`useMemo` on the status frame's own arrays).
 */

const inkOf = (theme: Theme, tone: Tone | "head") => tone === "head" ? theme.dim : theme[tone] ?? theme.fg

/** Rows the swarm body leaves to everything that is not the grid: phase bar, folded line, queue line, composer, a little transcript. */
const OTHER_ROWS = 15

/** The body: phase bar, the tile grid (or one summary line when short), the merge queue line, then the chief's transcript. */
export function SwarmBody({ transcript, rows, swarm, idleMore = 0, lineup, tick, strip, banner = null, theme }: {
  transcript: ReactNode; rows: LaneInfo[]; swarm?: SwarmStatus; idleMore?: number; lineup?: LineupMember[]; tick: number
  strip: string | null; banner?: { tone: "soft" | "hard"; text: string } | null; theme: Theme
}) {
  const { width, height } = useTerminalDimensions()
  const collapsed = height < COLLAPSE_BELOW
  const perRow = tilesPerRow(width - 2)
  const fit = Math.max(1, Math.floor((height - OTHER_ROWS) / 5))
  const limit = collapsed ? TILE_LIMIT : Math.min(TILE_LIMIT, perRow * fit)
  const built = useMemo(() => swarmTiles(rows, swarm, { idleMore, limit, lineup }), [rows, swarm, idleMore, limit, lineup])
  const spin = spinGlyph(tick)
  const tileW = Math.floor((width - 2) / perRow)
  const folded = foldedLine(built.folded)
  const bar = phaseBar(swarm)
  const grid: { key: string; parts: { text: string; tone: Tone | "head" }[] }[] = []
  if (!collapsed) {
    for (let at = 0; at < built.tiles.length; at += perRow) {
      const rowTiles = built.tiles.slice(at, at + perRow).map((t) => tileRows(t, tileW, spin))
      for (let line = 0; line < 5; line++) grid.push({ key: `${at}:${line}`, parts: rowTiles.map((t) => t[line]!) })
    }
  }
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
      <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.accent} wrapMode="none">{clip(`── ${bar} ──`, Math.max(1, width - 2))}</text></box>
      {collapsed ? (
        <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.fg} wrapMode="none">{summaryLine(built.tiles, width, spin, built.folded.idle + built.folded.busy)}</text></box>
      ) : (
        <box flexDirection="column" flexShrink={0} paddingLeft={1}>
          {grid.map((row) => (
            <text key={row.key} wrapMode="none">{row.parts.map((p, i) => <span key={i} fg={inkOf(theme, p.tone)}>{p.text}</span>)}</text>
          ))}
          {folded ? <text fg={theme.dim} wrapMode="none">{folded}</text> : null}
        </box>
      )}
      <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="none">{clip(queueLine(swarm), Math.max(1, width - 2))}</text></box>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{transcript}</box>
      {strip ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.error} wrapMode="none">{clip(strip, Math.max(1, width - 6))}</text></box> : null}
      {banner ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={banner.tone === "hard" ? theme.error : theme.warn} wrapMode="none">{clip(banner.text, Math.max(1, width - 6))}</text></box> : null}
    </box>
  )
}

const CAP_ROWS = 400

/** `/queue` and `/plan`: a capped list, full screen, mounted only while open. */
export function SwarmList({ title, rows, theme, onBack }: { title: string; rows: string[]; theme: Theme; onBack: () => void }) {
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} border borderStyle="rounded" borderColor={theme.dim} title={` ultra · ultracode · ${title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1}>
        <scrollbox flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false}>
          {rows.slice(0, CAP_ROWS).map((row, i) => <text key={i} fg={theme.fg} wrapMode="none">{row || " "}</text>)}
        </scrollbox>
        <text fg={theme.dim} wrapMode="none">Esc back</text>
      </box>
    </box>
  )
}

export const queueView = (swarm: SwarmStatus | undefined) => queueRows(swarm)
export const planView = (swarm: SwarmStatus | undefined) => planRows(swarm)

/** `/lane <name>`: the lane's header and one transcript over its own lines. The room mounts it only while open. */
export function LaneView({ tile, transcript, theme, onBack }: { tile: { alias: string; name: string; mark: string; status: string; task: string; stats: string } | null; transcript: ReactNode; theme: Theme; onBack: () => void }) {
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} border borderStyle="rounded" borderColor={theme.dim} title={` ${tile ? `${tile.alias} ${tile.name}` : "lane"} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1}>
        <text fg={theme.dim} wrapMode="none">{tile ? `${tile.mark} ${tile.status} · ${tile.task} · ${tile.stats}` : "No such lane."}</text>
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{transcript}</box>
        <text fg={theme.dim} wrapMode="none">Esc back</text>
      </box>
    </box>
  )
}

/** The No-default buttons. Enter = No, `y` = Yes, Esc = No; the arrows move the highlight. */
function useConfirmKeys(onNo: () => void, onYes: () => void, active = true) {
  const [yes, setYes] = useState(false)
  useKeyboard((key) => {
    if (!active || key.eventType === "release") return
    if (key.name === "escape" || key.name === "n") onNo()
    else if (key.name === "y") onYes()
    else if (key.name === "return" || key.name === "enter") (yes ? onYes : onNo)()
    else if (key.name === "left" || key.name === "right" || key.name === "tab") setYes((v) => !v)
  })
  return yes
}

function Buttons({ no, yes, on, theme, onNo, onYes }: { no: string; yes: string; on: boolean; theme: Theme; onNo: () => void; onYes: () => void }) {
  return (
    <box flexDirection="row" gap={3}>
      <text fg={!on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onNo}>{`${!on ? "▸ " : "  "}[ ${no} ]`}</text>
      <text fg={on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onYes}>{`${on ? "▸ " : "  "}[ ${yes} ]`}</text>
    </box>
  )
}

/** `/land`: the prompt of §8.7. It replaces the room while it is open. The default-branch warning is a line of this card. */
export function LandCard({ info, theme, onAnswer }: { info: LandInfo; theme: Theme; onAnswer: (yes: boolean) => void }) {
  const card = landCard(info)
  const yes = useConfirmKeys(() => onAnswer(false), () => onAnswer(true))
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.accent} title={` ${card.title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        {card.lines.map((line, i) => <text key={i} fg={line.startsWith("⚠") ? theme.warn : theme.fg} wrapMode="word">{line}</text>)}
        <text> </text>
        <Buttons no={card.no} yes={card.yes} on={yes} theme={theme} onNo={() => onAnswer(false)} onYes={() => onAnswer(true)} />
        <text fg={theme.dim} wrapMode="none">{card.keys}</text>
      </box>
    </box>
  )
}

/**
 * The ultracode target ask (§3.10): pick a row, then the No-default confirm. A new branch is
 * typed in its own row. `onPick(null, false)` is "not now".
 */
export function SwarmTargetCard({ ask, integration, theme, onPick }: { ask: TargetAsk; integration: string; theme: Theme; onPick: (target: TargetValue | null, confirmDefault: boolean) => void }) {
  const rows = useMemo(() => targetRows(ask), [ask])
  const [at, setAt] = useState(0)
  const [name, setName] = useState("")
  const [stage, setStage] = useState<"pick" | "name" | "confirm">("pick")
  const [problem, setProblem] = useState("")
  const row = rows[Math.min(at, Math.max(0, rows.length - 1))]
  const confirm = stage === "confirm" && row ? targetConfirm(row, ask, name) : null
  const yes = useConfirmKeys(() => onPick(null, false), () => { if (confirm) onPick(confirm.target, confirm.confirmDefault) }, stage === "confirm")
  const noRoom = !ask.repo || Boolean(ask.detached) || rows.length === 0
  useKeyboard((key) => {
    if (key.eventType === "release" || stage === "confirm") return
    if (noRoom) {
      if (key.name === "escape" || key.name === "return" || key.name === "enter") onPick(null, false)
      return
    }
    if (stage === "name") {
      if (key.name === "escape") { setStage("pick"); setProblem("") }
      return
    }
    if (key.name === "escape") onPick(null, false)
    else if (key.name === "up") setAt((v) => Math.max(0, v - 1))
    else if (key.name === "down") setAt((v) => Math.min(rows.length - 1, v + 1))
    else if ((key.name === "return" || key.name === "enter") && row) setStage(row.kind === "new" ? "name" : "confirm")
  })
  const box = (title: string, body: ReactNode) => (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.accent} title={` ${title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>{body}</box>
    </box>
  )
  if (noRoom) {
    return box("Where should this work land?", (
      <>
        <text fg={theme.fg} wrapMode="word">{!ask.repo ? "Ultracode needs a git repository, and this folder is not one." : `You're not on a branch (detached at ${ask.detached ?? "HEAD"}). Switch to a branch in the chat first.`}</text>
        <text fg={theme.dim} wrapMode="none">Esc = back</text>
      </>
    ))
  }
  if (confirm) {
    return box(confirm.title, (
      <>
        {confirm.lines.map((line, i) => <text key={i} fg={line.trimStart().startsWith("⚠") ? theme.warn : theme.fg} wrapMode="word">{line}</text>)}
        <text> </text>
        <Buttons no="No, not now" yes={confirm.yes} on={yes} theme={theme} onNo={() => onPick(null, false)} onYes={() => onPick(confirm.target, confirm.confirmDefault)} />
        <text fg={theme.dim} wrapMode="none">Enter = No · y = Yes · Esc = No</text>
      </>
    ))
  }
  return box("Where should this work land?", (
    <>
      {askIntro(integration).map((line, i) => <text key={i} fg={theme.fg} wrapMode="word">{line}</text>)}
      <text> </text>
      {rows.map((r, i) => (
        r.kind === "new" ? (
          <box key="new" flexDirection="row" height={1}>
            <text fg={i === at ? theme.accent : theme.dim} wrapMode="none">{`${i === at ? "▸" : " "} + ${r.note}: `}</text>
            {stage === "name" && i === at ? (
              <input
                value={name}
                focused
                width={32}
                placeholder="feat/my-work"
                placeholderColor={theme.dim}
                textColor={theme.fg}
                focusedTextColor={theme.fg}
                backgroundColor={theme.bg}
                focusedBackgroundColor={theme.bg}
                cursorColor={theme.accent}
                onInput={(value: string) => { setName(value); setProblem("") }}
                onSubmit={() => { const p = newBranchProblem(name, ask); if (p) setProblem(p); else setStage("confirm") }}
              />
            ) : <text fg={theme.dim} wrapMode="none">{name ? name : "[______________]"}</text>}
          </box>
        ) : (
          <text key={r.name} fg={i === at ? theme.accent : theme.fg} wrapMode="none">{`${i === at ? "▸" : " "} ${r.name}${r.note ? `   ${r.note}` : ""}`}</text>
        )
      ))}
      {problem ? <text fg={theme.error} wrapMode="word">{problem}</text> : null}
      <text> </text>
      <text fg={theme.dim} wrapMode="none">{stage === "name" ? "Enter pick · Esc back" : "↑↓ choose · Enter pick · Esc not now"}</text>
    </>
  ))
}

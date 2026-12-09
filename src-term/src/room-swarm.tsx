import { useMemo, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { LandDryRun, LaneInfo, LineupMember, SpendInfo, SwarmStatus, TargetAsk, TargetValue } from "./room-link.ts"
import { clip } from "./room-status.ts"
import { askIntro, goalRows, landCard, newBranchProblem, targetConfirm, targetRows } from "./room-swarm.ts"
import { agentRows, agentsTitle, limitLine, swarmWidths, tooSmall, type ChangeRow, type LaneCard } from "./room-agents.ts"
import { AgentsBox, ChangesBox, GoalBox, SmallNote } from "./room-agents.tsx"

/**
 * The ultracode body (approved layout): the chief's chat (about 55%), the agents box and the goal
 * box, with the six-row `latest changes` box under the two. The target strip and the budget banner
 * stay above the composer, full width. Memory rules (§11.5): every box is plain text rows, the one
 * spinner tick comes from the room, and the boxes are built from stable arrays (`useMemo`).
 */
export function SwarmBody({ transcript, table, swarm, lineup, spend, changes, tick, strip, banner = null, theme }: {
  transcript: ReactNode; table: LaneInfo[]; swarm?: SwarmStatus; lineup?: LineupMember[]; spend?: SpendInfo | null; changes: ChangeRow[]; tick: number
  strip: string | null; banner?: { tone: "soft" | "hard"; text: string } | null; theme: Theme
}) {
  const { width, height } = useTerminalDimensions()
  const small = tooSmall(width, height)
  const w = swarmWidths(width)
  const rows = useMemo(() => agentRows(table, lineup, swarm, true), [table, lineup, swarm])
  const limit = useMemo(() => limitLine(spend), [spend])
  const goal = useMemo(() => goalRows(swarm), [swarm])
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
      {small ? <SmallNote theme={theme} /> : (
        <box flexDirection="row" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
          <box flexDirection="column" flexGrow={1} flexBasis={0} minWidth={0} minHeight={0} overflow="hidden">{transcript}</box>
          <box width={w.agents + w.goal} flexShrink={0} flexDirection="column">
            <box flexDirection="row" flexGrow={1} flexBasis={0} minHeight={0}>
              <AgentsBox bots={rows.bots} coders={rows.coders} title={agentsTitle(spend, table)} limit={limit} tick={tick} width={w.agents} theme={theme} />
              <GoalBox rows={goal} title={swarm?.goal_held ? "goal · paused" : "goal"} width={w.goal} theme={theme} />
            </box>
            <ChangesBox rows={changes} title="latest changes" swarm width={w.agents + w.goal} theme={theme} />
          </box>
        </box>
      )}
      {strip ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.error} wrapMode="none">{clip(strip, Math.max(1, width - 6))}</text></box> : null}
      {banner ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={banner.tone === "hard" ? theme.error : theme.warn} wrapMode="none">{clip(banner.text, Math.max(1, width - 6))}</text></box> : null}
    </box>
  )
}

/** `/lane <name>`: the lane's header and one transcript over its own lines. The room mounts it only while open. */
export function LaneView({ tile, transcript, theme, onBack }: { tile: LaneCard | null; transcript: ReactNode; theme: Theme; onBack: () => void }) {
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} border borderStyle="rounded" borderColor={theme.dim} title={` ${tile ? tile.name : "lane"} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1}>
        <text fg={theme.dim} wrapMode="none">{tile ? `${tile.mark} ${tile.status} · ${tile.task} · ${tile.stats}` : "No such lane."}</text>
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{transcript}</box>
        <text fg={theme.dim} wrapMode="none">Esc back</text>
      </box>
    </box>
  )
}

/** The No-default buttons. Enter = No, `y` = Yes, Esc = No; the arrows move the highlight. */
export function useConfirmKeys(onNo: () => void, onYes: () => void, active = true) {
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

export function Buttons({ no, yes, on, theme, onNo, onYes }: { no: string; yes: string; on: boolean; theme: Theme; onNo: () => void; onYes: () => void }) {
  return (
    <box flexDirection="row" gap={3}>
      <text fg={!on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onNo}>{`${!on ? "▸ " : "  "}[ ${no} ]`}</text>
      <text fg={on ? theme.accent : theme.dim} wrapMode="none" onMouseDown={onYes}>{`${on ? "▸ " : "  "}[ ${yes} ]`}</text>
    </box>
  )
}

/**
 * `/land`, and `land` in `/tasks`: the dry run's report above the default-No confirm (§8.7). It
 * replaces the room while it is open. A dry run that would refuse has no Yes, only a way back.
 */
export function LandCard({ dry, theme, onAnswer }: { dry: LandDryRun; theme: Theme; onAnswer: (yes: boolean) => void }) {
  const card = landCard(dry)
  const yes = useConfirmKeys(() => onAnswer(false), () => onAnswer(true), card.canLand)
  useKeyboard((key) => {
    if (card.canLand || key.eventType === "release") return
    if (key.name === "escape" || key.name === "return" || key.name === "enter" || key.name === "q") onAnswer(false)
  })
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={dry.would_land ? theme.accent : theme.warn} title={` ${card.title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        {card.lines.map((line, i) => <text key={i} fg={line.startsWith("⚠") ? theme.warn : theme.fg} wrapMode="word">{line}</text>)}
        <text> </text>
        <text fg={dry.would_land ? theme.success : theme.error} wrapMode="word">{card.verdict}</text>
        <text> </text>
        {card.canLand
          ? <Buttons no={card.no} yes={card.yes} on={yes} theme={theme} onNo={() => onAnswer(false)} onYes={() => onAnswer(true)} />
          : <text fg={theme.accent} wrapMode="none" onMouseDown={() => onAnswer(false)}>{"▸ [ Back ]"}</text>}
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

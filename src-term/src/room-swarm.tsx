import { useMemo, useState, type ReactNode } from "react"
import { useTerminalDimensions } from "@opentui/react"
import { useKeyboard } from "./room-inert.ts"
// The keys and buttons live in room-overlay.tsx; they stay importable from here.
export { Buttons, useConfirmKeys } from "./room-overlay.tsx"
import type { Theme } from "./theme.ts"
import type { LandDryRun, LaneInfo, LineupMember, SpendInfo, SwarmStatus } from "./room-link.ts"
import { clip } from "./room-status.ts"
import { goalRows, landSpec } from "./room-swarm.ts"
import { ConfirmOverlay } from "./room-overlay.tsx"
import { agentRows, agentsTitle, limitLine, swarmWidths, tooSmall, type ChangeRow, type LaneCard } from "./room-agents.ts"
import { AgentsBox, ChangesBox, GoalBox, SmallNote } from "./room-agents.tsx"

/**
 * The ultracode body (approved layout): the chief's chat (about 55%), the agents box and the goal
 * box, with the six-row `latest changes` box under the two. The goal strip and the budget banner
 * stay above the composer, full width. Memory rules (§11.5): every box is plain text rows, the one
 * spinner tick comes from the room, and the boxes are built from stable arrays (`useMemo`).
 */
export function SwarmBody({ transcript, table, swarm, lineup, spend, changes, tick, strip, banner = null, theme, limits = "" }: {
  /** The `coding 1/1 · live 2/3` line, or empty. */
  limits?: string
  transcript: ReactNode; table: LaneInfo[]; swarm?: SwarmStatus; lineup?: LineupMember[]; spend?: SpendInfo | null; changes: ChangeRow[]; tick: number
  strip: string | null; banner?: { tone: "soft" | "hard"; text: string } | null; theme: Theme
}) {
  const { width, height } = useTerminalDimensions()
  const small = tooSmall(width, height)
  const w = swarmWidths(width)
  const rows = useMemo(() => agentRows(table, lineup, swarm, true), [table, lineup, swarm])
  const limit = useMemo(() => limitLine(spend), [spend])
  const goal = useMemo(() => goalRows(swarm, Math.max(8, w.goal - 3), limits), [swarm, w.goal, limits])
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
      {strip ? <box height={1} flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="none">{clip(strip, Math.max(1, width - 6))}</text></box> : null}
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
        <text fg={theme.dim} wrapMode="none">{tile ? `${tile.mark} ${tile.status} · ${tile.task} · ${tile.stats}${tile.waits ? ` · waits: ${tile.waits}` : ""}` : "No such lane."}</text>
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{transcript}</box>
        <text fg={theme.dim} wrapMode="none">Esc back</text>
      </box>
    </box>
  )
}

/** `/land`, and `land` in `/tasks`: the dry run's report above the default-No confirm (spec section 5). A dry run that would refuse has no Yes, only a way back. */
export function LandOverlay({ dry, theme, onAnswer, summary = "" }: { dry: LandDryRun; theme: Theme; onAnswer: (yes: boolean) => void; summary?: string }) {
  const spec = useMemo(() => landSpec(dry, summary), [dry, summary])
  return <ConfirmOverlay theme={theme} spec={spec} onAnswer={onAnswer} tone={dry.would_land ? "accent" : "warn"} />
}

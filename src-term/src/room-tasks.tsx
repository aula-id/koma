import { useMemo, useState, type ReactNode } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { LaneInfo, LandDryRun, SpendInfo, SwarmStatus, SwarmTask, TaskAction, TaskDiff, TaskWhy } from "./room-link.ts"
import { clip, type Tone } from "./room-status.ts"
import { Buttons, LandCard, useConfirmKeys } from "./room-swarm.tsx"
import { diffLines, dropConfirm, dropGoalConfirm, goalLine, listItems, pageOf, retryConfirm, taskLine, taskMenu, whyLines, type Confirm, type ListItem, type ReadRow, type TaskPick } from "./room-tasks.ts"

/**
 * `/tasks` (ultracode): a full-screen dashboard like `/status`. The list, then a task's menu, then
 * a read (diff, why), a note box or a default-No confirm. Everything it reads from the daemon
 * (`data`) is dropped when it closes: the room clears it on `onClear`.
 */

export type TasksData = { diff: TaskDiff | null; why: TaskWhy | null; result: TaskAction | null; dry: LandDryRun | null }
export type TasksIo = {
  onDiff: (task: string, round?: number) => void
  onWhy: (task: string) => void
  onHold: (task: string) => void
  onResume: (task: string) => void
  onHoldGoal: () => void
  onResumeGoal: () => void
  onDropTask: (task: string) => void
  onDropGoal: () => void
  onRetry: (task: string, note: string) => void
  onLandDry: () => void
  onLandAnswer: (yes: boolean) => void
  /** Forget the diff and the why (a read was closed). */
  onDropRead: () => void
  /** Forget everything the dashboard held (it closed). */
  onClear: () => void
}

type Stage =
  | { k: "list" }
  | { k: "menu"; id: string }
  | { k: "diff"; id: string }
  | { k: "why"; id: string }
  | { k: "note"; id: string }
  | { k: "confirm"; what: "drop" | "drop_goal" | "retry"; id: string; note: string }
  | { k: "land" }

const inkOf = (theme: Theme, tone: Tone | "fg") => (tone === "fg" ? theme.fg : theme[tone] ?? theme.fg)

function Frame({ title, theme, children, hint }: { title: string; theme: Theme; children: ReactNode; hint: string }) {
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} border borderStyle="rounded" borderColor={theme.dim} title={` ultra · ultracode · ${title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} overflow="hidden">
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">{children}</box>
        <text fg={theme.dim} wrapMode="none">{hint}</text>
      </box>
    </box>
  )
}

/** Up and down move a cursor over `count` rows; Enter picks; Esc or q goes back. */
function useCursor(count: number, onPick: (at: number) => void, onBack: () => void, held?: [number, (at: number) => void]): [number, (at: number) => void] {
  const own = useState(0)
  const [at, setAt] = held ?? own
  const clamped = Math.min(at, Math.max(0, count - 1))
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
    else if (key.name === "up" || key.name === "k") setAt(Math.max(0, clamped - 1))
    else if (key.name === "down" || key.name === "j") setAt(Math.min(Math.max(0, count - 1), clamped + 1))
    else if (key.name === "return" || key.name === "enter") onPick(clamped)
  })
  return [clamped, setAt]
}

function ListStage({ swarm, spend, target, result, theme, cursor, onPick, onBack }: { cursor: [number, (at: number) => void]; swarm?: SwarmStatus; spend?: SpendInfo | null; target: string; result: TaskAction | null; theme: Theme; onPick: (item: ListItem) => void; onBack: () => void }) {
  const { width, height } = useTerminalDimensions()
  const items = useMemo(() => listItems(swarm, target), [swarm, target])
  const [at] = useCursor(items.length, (i) => items[i] && onPick(items[i]!), onBack, cursor)
  const tasks = items.filter((i) => i.kind === "task").length
  // The cursor's window: what fits between the goal line and the status line.
  const room = Math.max(4, height - 9)
  const first = Math.max(0, Math.min(at - Math.floor(room / 2), items.length - room))
  const inner = Math.max(20, width - 6)
  return (
    <Frame title="tasks" theme={theme} hint="↑↓ choose · Enter open · Esc back">
      <text fg={theme.accent} wrapMode="none">{clip(goalLine(swarm, spend), inner)}</text>
      <text> </text>
      {!swarm || tasks === 0 ? <text fg={theme.dim} wrapMode="none">No tasks yet. Ask the chief for a plan.</text> : null}
      {items.slice(first, first + room).map((item, n) => {
        const i = first + n
        const mark = i === at ? "▸ " : "  "
        if (item.kind === "task") {
          const row = taskLine(item.task, inner - 2)
          return <text key={item.task.id} fg={i === at ? theme.accent : inkOf(theme, row.tone === "dim" ? "fg" : row.tone)} wrapMode="none">{`${mark}${row.text}`}</text>
        }
        return (
          <box key={item.action} flexDirection="column" flexShrink={0}>
            {i === tasks ? <text fg={theme.dim} wrapMode="none">{"─".repeat(inner)}</text> : null}
            <text fg={i === at ? theme.accent : item.action === "drop" ? theme.error : theme.fg} wrapMode="none">{`${mark}${item.label}`}</text>
          </box>
        )
      })}
      {items.length > first + room ? <text fg={theme.dim} wrapMode="none">{`↓ ${items.length - first - room} more`}</text> : null}
      <box flexGrow={1} />
      {result ? <text fg={result.ok ? theme.success : theme.error} wrapMode="word">{result.message}</text> : null}
    </Frame>
  )
}

function MenuStage({ task, lanes, theme, onPick, onBack }: { task: SwarmTask; lanes: LaneInfo[]; theme: Theme; onPick: (pick: TaskPick) => void; onBack: () => void }) {
  const rows = useMemo(() => taskMenu(task, lanes), [task, lanes])
  const [at] = useCursor(rows.length, (i) => rows[i] && onPick(rows[i]!.action), onBack)
  const row = taskLine(task, 90)
  return (
    <Frame title={`${task.id} ${clip(task.title, 40)}`} theme={theme} hint="↑↓ choose · Enter pick · Esc back">
      <text fg={inkOf(theme, row.tone)} wrapMode="none">{row.text}</text>
      {task.note ? <text fg={theme.warn} wrapMode="word">{task.note}</text> : null}
      <text> </text>
      {rows.map((r, i) => <text key={r.action} fg={i === at ? theme.accent : r.action === "drop" ? theme.error : theme.fg} wrapMode="none">{`${i === at ? "▸" : " "} ${r.label}`}</text>)}
    </Frame>
  )
}

/** A read, a page at a time. The rows are built once; only the page on screen is mounted. */
function Pager({ title, rows, theme, hint, onBack, onKey }: { title: string; rows: ReadRow[]; theme: Theme; hint: string; onBack: () => void; onKey?: (name: string) => void }) {
  const { width, height } = useTerminalDimensions()
  const [top, setTop] = useState(0)
  const page = Math.max(3, height - 7)
  const win = pageOf(rows, top, page)
  const inner = Math.max(20, width - 6)
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape" || key.name === "q") onBack()
    else if (key.name === "up" || key.name === "k") setTop(win.start - 1)
    else if (key.name === "down" || key.name === "j") setTop(win.start + 1)
    else if (key.name === "pageup") setTop(win.start - page + 1)
    else if (key.name === "pagedown" || key.name === "space") setTop(win.start + page - 1)
    else if (key.name === "home" || key.name === "g") setTop(0)
    else if (key.name === "end") setTop(rows.length)
    else onKey?.(key.name)
  })
  const more = rows.length > page ? ` · ${win.start + 1}-${win.start + win.rows.length} of ${rows.length}` : ""
  return (
    <Frame title={title} theme={theme} hint={`${hint}${more}`}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden" onMouseScroll={(e: { scroll?: { direction?: string } }) => setTop(win.start + (e.scroll?.direction === "up" ? -3 : e.scroll?.direction === "down" ? 3 : 0))}>
        {win.rows.map((row, i) => <text key={win.start + i} fg={inkOf(theme, row.tone)} wrapMode="none">{[...row.text].slice(0, inner).join("") || " "}</text>)}
      </box>
    </Frame>
  )
}

function NoteStage({ task, theme, onSubmit, onBack }: { task: SwarmTask; theme: Theme; onSubmit: (note: string) => void; onBack: () => void }) {
  const [note, setNote] = useState("")
  useKeyboard((key) => {
    if (key.eventType !== "release" && key.name === "escape") onBack()
  })
  return (
    <Frame title={`retry ${task.id}`} theme={theme} hint="Enter continue · Esc back">
      <text fg={theme.fg} wrapMode="word">{`Tell the next coder what to do differently on ${task.id} ${clip(task.title, 40)}.`}</text>
      <text> </text>
      <box flexDirection="row" height={1}>
        <text fg={theme.dim} wrapMode="none">{"note: "}</text>
        <input
          value={note}
          focused
          width={72}
          placeholder="handle the empty email case"
          placeholderColor={theme.dim}
          textColor={theme.fg}
          focusedTextColor={theme.fg}
          backgroundColor={theme.bg}
          focusedBackgroundColor={theme.bg}
          cursorColor={theme.accent}
          onInput={(value: string) => setNote(value)}
          onSubmit={() => { if (note.trim()) onSubmit(note.trim()) }}
        />
      </box>
    </Frame>
  )
}

/** The koma default-No confirm: Enter = No, y = Yes, Esc = No. It states the cost and the dependents. */
function ConfirmStage({ confirm, theme, onAnswer }: { confirm: Confirm; theme: Theme; onAnswer: (yes: boolean) => void }) {
  const yes = useConfirmKeys(() => onAnswer(false), () => onAnswer(true))
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.warn} title={` ${confirm.title} `} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        {confirm.lines.map((line, i) => <text key={i} fg={theme.fg} wrapMode="word">{line}</text>)}
        <text> </text>
        <Buttons no={confirm.no} yes={confirm.yes} on={yes} theme={theme} onNo={() => onAnswer(false)} onYes={() => onAnswer(true)} />
        <text fg={theme.dim} wrapMode="none">Enter = No · y = Yes · Esc = No</text>
      </box>
    </box>
  )
}

/** The dashboard. `lanes` tells which owners failed (a retry is offered for them), `target` names the land row. */
export function TasksView({ theme, swarm, spend, lanes, target, data, io, onBack }: {
  theme: Theme; swarm?: SwarmStatus; spend?: SpendInfo | null; lanes: LaneInfo[]; target: string; data: TasksData; io: TasksIo; onBack: () => void
}) {
  const [stage, setStage] = useState<Stage>({ k: "list" })
  // The list keeps its place while a menu, a read or a confirm is open over it.
  const cursor = useState(0)
  const task = (id: string) => swarm?.tasks.find((t) => t.id === id)
  const list = () => setStage({ k: "list" })
  const close = () => { io.onClear(); onBack() }
  const closeRead = () => { io.onDropRead(); list() }

  if (stage.k === "land") {
    if (!data.dry) return <Frame title="land" theme={theme} hint="Esc back"><EscOnly onBack={() => { io.onLandAnswer(false); list() }} /><text fg={theme.dim} wrapMode="none">Checking what would land…</text></Frame>
    return <LandCard dry={data.dry} theme={theme} onAnswer={(yes) => { io.onLandAnswer(yes); list() }} />
  }
  if (stage.k === "list") {
    return (
      <ListStage
        swarm={swarm} spend={spend} target={target} result={data.result} theme={theme} cursor={cursor} onBack={close}
        onPick={(item) => {
          if (item.kind === "task") return setStage({ k: "menu", id: item.task.id })
          if (item.action === "hold") { io.onHoldGoal(); return }
          if (item.action === "resume") { io.onResumeGoal(); return }
          if (item.action === "drop") return setStage({ k: "confirm", what: "drop_goal", id: "", note: "" })
          io.onLandDry()
          setStage({ k: "land" })
        }}
      />
    )
  }
  const t = task(stage.id)
  // The task left the window (dropped and pruned): back to the list.
  if (stage.k !== "confirm" && !t) return <ListGone onBack={list} theme={theme} />
  if (stage.k === "menu" && t) {
    return (
      <MenuStage
        task={t} lanes={lanes} theme={theme} onBack={list}
        onPick={(pick) => {
          if (pick === "diff") { io.onDiff(t.id); setStage({ k: "diff", id: t.id }) }
          else if (pick === "why") { io.onWhy(t.id); setStage({ k: "why", id: t.id }) }
          else if (pick === "hold") { io.onHold(t.id); list() }
          else if (pick === "resume") { io.onResume(t.id); list() }
          else if (pick === "retry") setStage({ k: "note", id: t.id })
          else setStage({ k: "confirm", what: "drop", id: t.id, note: "" })
        }}
      />
    )
  }
  if (stage.k === "diff") {
    return <DiffPager id={stage.id} diff={data.diff} theme={theme} io={io} onBack={closeRead} />
  }
  if (stage.k === "why") {
    return <WhyPager id={stage.id} why={data.why} theme={theme} onBack={closeRead} />
  }
  if (stage.k === "note" && t) {
    return <NoteStage task={t} theme={theme} onBack={() => setStage({ k: "menu", id: t.id })} onSubmit={(note) => (t.has_commits ? setStage({ k: "confirm", what: "retry", id: t.id, note }) : (io.onRetry(t.id, note), list()))} />
  }
  if (stage.k === "confirm") {
    const target = stage.what === "drop_goal" ? undefined : task(stage.id)
    const confirm = stage.what === "drop_goal" ? dropGoalConfirm(swarm, spend) : target ? (stage.what === "drop" ? dropConfirm(target) : retryConfirm(target, stage.note)) : null
    if (!confirm) return <ListGone onBack={list} theme={theme} />
    return (
      <ConfirmStage
        confirm={confirm} theme={theme}
        onAnswer={(yes) => {
          if (yes) {
            if (stage.what === "drop_goal") io.onDropGoal()
            else if (stage.what === "drop") io.onDropTask(stage.id)
            else io.onRetry(stage.id, stage.note)
          }
          list()
        }}
      />
    )
  }
  return null
}

function EscOnly({ onBack }: { onBack: () => void }) {
  useKeyboard((key) => {
    if (key.eventType !== "release" && (key.name === "escape" || key.name === "q")) onBack()
  })
  return null
}

function ListGone({ onBack, theme }: { onBack: () => void; theme: Theme }) {
  return <Frame title="tasks" theme={theme} hint="Esc back"><EscOnly onBack={onBack} /><text fg={theme.dim} wrapMode="none">That task is no longer in the plan.</text></Frame>
}

function DiffPager({ id, diff, theme, io, onBack }: { id: string; diff: TaskDiff | null; theme: Theme; io: TasksIo; onBack: () => void }) {
  const mine = diff && diff.task === id ? diff : null
  const rows = useMemo(() => (mine ? diffLines(mine) : [{ text: "Reading the diff…", tone: "dim" as const }]), [mine])
  return (
    <Pager
      title={`${id} diff`} rows={rows} theme={theme} onBack={onBack}
      hint={`↑↓ PgUp PgDn scroll${mine && mine.rounds > 1 ? " · ←→ round" : ""} · Esc back`}
      onKey={(name) => {
        if (!mine || mine.rounds < 2) return
        if (name === "left" && mine.round > 0) io.onDiff(id, mine.round - 1)
        else if (name === "right" && mine.round < mine.rounds - 1) io.onDiff(id, mine.round + 1)
      }}
    />
  )
}

function WhyPager({ id, why, theme, onBack }: { id: string; why: TaskWhy | null; theme: Theme; onBack: () => void }) {
  const mine = why && why.task === id ? why : null
  const rows = useMemo(() => (mine ? whyLines(mine) : [{ text: "Reading its story…", tone: "dim" as const }]), [mine])
  return <Pager title={`${id} why`} rows={rows} theme={theme} onBack={onBack} hint="↑↓ PgUp PgDn scroll · Esc back" />
}

import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import type { ScrollBoxRenderable, SyntaxStyle } from "@opentui/core"
import { useTerminalDimensions } from "@opentui/react"
import { useKeyboard } from "./room-inert.ts"
import { scrollbars, type Theme } from "./theme.ts"
import { Action, Panel } from "./modes/bits.tsx"
import { MarkdownBody } from "./chat.tsx"
import type { Goal, GoalNode, Report } from "./room-link.ts"
import { describe, fields, goalRows, press, reportRows, shelfRows, windowOf, type TreeRow } from "./room-tree.ts"
import { Confirm } from "./ultra-pick.tsx"
import { deleteCopy, isDeletable, matchShelf } from "./room-notes.ts"
import type { NoteRow } from "./room-link.ts"
import { boxAt, drawGraph, layoutGraph, pan, readingOrder, reveal, windowLines, type Tone } from "./room-graph.ts"

export type BrowseView = "shelf" | "trajectory" | "report"
export type OpenItem = { key: string; revision: number; updated: number; content: string }
export type BrowseData = { shelf: import("./room-link.ts").ShelfRow[]; goals: Goal[]; reports: Report[] }

/** Where the user is below the list: one item, one goal node, one report. */
export type Detail = { type: "item"; key: string } | { type: "node"; goal: string; node: string } | { type: "report"; key: string }

/** A line the user can follow from a detail screen. */
type Link = { label: string; hint: string; to: Detail }

const TITLES: Record<BrowseView, string> = { shelf: "shelf", trajectory: "trajectory", report: "reports" }
const EMPTY: Record<BrowseView, string> = {
  shelf: "The shelf is empty. Findings appear here as the specialists publish them.",
  trajectory: "No trajectory yet. Goals appear here when the Chief hands work out.",
  report: "No report yet. The reporter publishes one once findings are confirmed.",
}

const PREFIXES = ["claims/", "evidence/", "verdicts/", "findings/", "reports/", "assets/", "scope/", "trajectory/", "results/", "notes/", "skills/"]
const isKey = (text: string) => PREFIXES.some((p) => text.startsWith(p)) && !/\s/.test(text)

/**
 * The browse screens: a folder tree you can open and close, and a detail screen for what you
 * pick. Keys: arrows move, Right or Enter opens, Left closes or climbs, Esc goes back.
 */
export function BrowseScreen({ view, theme, syntaxStyle, data, item, onOpenItem, onRefresh, onBack, head = "secure room", notes = null, onDelete }: {
  /** The words after `Koma | `: `secure room`, or `ultra · casual` in an ultra room. */
  head?: string
  /** The team's notes (`kb/`), only to search their words and to name one in the delete card. */
  notes?: NoteRow[] | null
  /** Delete one `kb/` note. Without it Ctrl+X does nothing. */
  onDelete?: (key: string) => void
  view: BrowseView
  theme: Theme
  syntaxStyle: SyntaxStyle
  data: BrowseData | null
  item: OpenItem | null
  onOpenItem: (key: string) => void
  onRefresh: () => void
  onBack: () => void
}) {
  const { height, width } = useTerminalDimensions()
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set())
  const [selected, setSelected] = useState("")
  const [start, setStart] = useState(0)
  const [trail, setTrail] = useState<Detail[]>([])
  const [pick, setPick] = useState(0)
  // The shelf: type to search; Ctrl+X on a `kb/` note asks before it deletes.
  const [query, setQuery] = useState("")
  const [asking, setAsking] = useState<{ key: string; back: "list" | "detail" } | null>(null)
  const [aside, setAside] = useState("")
  const detail = trail.at(-1) ?? null
  // Items already opened, so going back to one does not wait for a fetch that never comes. Bounded by the trail's reach.
  const opened = useRef(new Map<string, OpenItem>())
  if (item) {
    opened.current.delete(item.key)
    opened.current.set(item.key, item)
    while (opened.current.size > OPENED_CAP) opened.current.delete(opened.current.keys().next().value!)
  }
  const itemFor = (key: string): OpenItem | null => (item && item.key === key ? item : opened.current.get(key) ?? null)
  // The trajectory has a second way to look: the graph, a layered diagram that wraps to the screen width.
  const [mode, setMode] = useState<"tree" | "graph">("tree")
  const [goalAt, setGoalAt] = useState(0)
  const [boxId, setBoxId] = useState<string | null>(null)
  const [offset, setOffset] = useState({ x: 0, y: 0 })
  const canvas = useRef<import("@opentui/core").BoxRenderable | null>(null)
  const graphOn = view === "trajectory" && mode === "graph"
  const goalCount = data?.goals.length ?? 0
  const goalIndex = Math.min(goalAt, Math.max(0, goalCount - 1))
  const goal = data?.goals[goalIndex] ?? null
  const layout = useMemo(() => (goal ? layoutGraph(goal) : null), [goal])
  const grid = useMemo(() => (layout ? drawGraph(layout, boxId) : []), [layout, boxId])

  // Fresh data while the screen is open: findings arrive as the lanes work.
  useEffect(() => {
    onRefresh()
    const timer = setInterval(onRefresh, 3000)
    return () => clearInterval(timer)
  }, [view])

  const rows = useMemo<TreeRow[]>(() => {
    if (!data) return []
    return view === "shelf" ? (query.trim() ? shelfRows(matchShelf(data.shelf, notes ?? [], query), new Set()) : shelfRows(data.shelf, collapsed)) : view === "trajectory" ? goalRows(data.goals, collapsed) : reportRows(data.reports)
  }, [data, view, collapsed, query, notes])

  // The room already pads this screen by two columns on each side; the rest is our own chrome.
  const inner = Math.max(20, width - 4)
  const listHeight = Math.max(3, height - 7 - (view === "shelf" ? 4 : 0))
  const viewSize = { width: Math.max(10, inner - 4), height: listHeight }
  const shown = windowOf(rows, selected, start, listHeight)
  useEffect(() => { if (shown.from !== start) setStart(shown.from) }, [shown.from])
  // A search can drop the selected row: the first note that is left takes the highlight (a folder only when no note is).
  useEffect(() => {
    if (!rows[0]) return
    if (!selected) setSelected(rows[0].id)
    else if (query.trim() && !rows.some((r) => r.id === selected && r.ref)) setSelected((rows.find((r) => r.ref) ?? rows[0]).id)
  }, [rows, selected, query])

  const open = (row: TreeRow) => {
    if (!row.ref) return
    const to: Detail = row.ref.type === "item" ? { type: "item", key: row.ref.key } : row.ref.type === "node" ? { type: "node", goal: row.ref.goal, node: row.ref.node } : { type: "report", key: row.ref.key }
    follow(to)
  }
  const follow = (to: Detail) => {
    if (to.type === "item") onOpenItem(to.key)
    // A node stands for a shelf item; its content is the detail, so fetch it with the node.
    if (to.type === "node") {
      const key = data?.goals.find((g) => g.goal_key === to.goal)?.nodes.find((n) => n.id === to.node)?.resource_key
      if (key) onOpenItem(key)
    }
    setPick(0)
    setTrail((t) => [...t, to])
  }
  // Going back lands on a screen that may need its item again: use the cache, else ask for it.
  const back = () => {
    const rest = trail.slice(0, -1)
    const top = rest.at(-1)
    const key = top ? itemKeyOf(top, data) : ""
    if (key && !itemFor(key)) onOpenItem(key)
    setTrail(rest)
    setPick(0)
  }
  // Page keys and the wheel move the selection, and the window follows it.
  const jump = (by: number) => {
    const at = Math.max(0, rows.findIndex((r) => r.id === selected))
    const next = rows[Math.max(0, Math.min(rows.length - 1, at + by))]
    if (next) setSelected(next.id)
  }
  const step = (key: string) => {
    const next = press(rows, selected, collapsed, key)
    setSelected(next.selected)
    setCollapsed(next.collapsed)
    if (next.open) open(next.open)
  }

  const links = detail ? linksOf(detail, data, detail.type === "item" ? itemFor(detail.key) : null) : []
  const bodyRef = useRef<ScrollBoxRenderable | null>(null)
  // A new detail starts at its top.
  const shownKey = detail ? (detail.type === "item" ? detail.key : detail.type === "report" ? detail.key : `${detail.goal}/${detail.node}`) : ""
  useEffect(() => { bodyRef.current?.scrollTo(0) }, [trail.length, shownKey])
  useKeyboard((key) => {
    if (key.eventType === "release") return
    const name = key.name
    if (asking) return
    if (detail) {
      if (detail.type === "item" && onDelete && isDeletable(detail.key) && (name === "d" || name === "delete")) { setAsking({ key: detail.key, back: "detail" }); return }
      if (name === "escape" || name === "left" || name === "backspace" || name === "q") { back(); return }
      const box = bodyRef.current
      const page = Math.max(1, (box?.viewport.height ?? 10) - 1)
      if (box && name === "space" && key.shift) { box.scrollBy(-page); return }
      if (box && (name === "pagedown" || name === "space")) { box.scrollBy(page); return }
      if (box && name === "pageup") { box.scrollBy(-page); return }
      if (box && name === "home") { box.scrollTo(0); return }
      if (box && name === "end") { box.scrollTo(box.scrollHeight); return }
      // With no link to move to, the arrows scroll the body instead of doing nothing.
      if (name === "up" || name === "k") { if (!links.length || pick === 0) box?.scrollBy(-1); else setPick((p) => Math.max(0, p - 1)) }
      else if (name === "down" || name === "j") { if (!links.length || pick >= links.length - 1) box?.scrollBy(1); else setPick((p) => Math.min(Math.max(0, links.length - 1), p + 1)) }
      else if ((name === "return" || name === "enter" || name === "right") && links[pick]) follow(links[pick]!.to)
      return
    }
    if (graphOn && name === "escape") { setMode("tree"); return }
    if (view === "shelf") {
      // The search box owns the letters: only these keys move, open or leave.
      if (name === "escape") { if (query) setQuery(""); else onBack(); return }
      if (key.ctrl && name === "x") {
        const row = rows.find((r) => r.id === selected)
        if (row?.ref?.type === "item" && onDelete && isDeletable(row.ref.key)) setAsking({ key: row.ref.key, back: "list" })
        else if (row) setAside("Only notes under kb/ can be deleted.")
        return
      }
      if (key.ctrl || key.meta) return
      if (name === "pageup") { jump(-Math.max(1, listHeight - 1)); return }
      if (name === "pagedown") { jump(Math.max(1, listHeight - 1)); return }
      if (name === "up" || name === "down" || name === "return" || name === "enter") { setAside(""); step(name); return }
      if (!query && (name === "left" || name === "right")) step(name)
      return
    }
    if (name === "escape" || name === "q") { onBack(); return }
    if (view === "trajectory" && name === "g" && !graphOn && data && data.goals.length) {
      // Start the graph at the goal and node the tree had selected.
      const at = selectedGoal(data.goals, selected)
      const target = data.goals[at.index]!
      const lay = at.index === goalIndex && layout ? layout : layoutGraph(target)
      const sel = at.node && lay.boxes.some((b) => b.id === at.node) ? at.node : readingOrder(lay)[0]?.id ?? null
      setGoalAt(at.index)
      setBoxId(sel)
      const box = lay.boxes.find((b) => b.id === sel)
      setOffset(box ? reveal({ x: 0, y: 0 }, box, lay, viewSize) : { x: 0, y: 0 })
      setMode("graph")
      return
    }
    if (graphOn && layout) {
      // Only a real change of goal resets the view; at the first or last goal nothing moves.
      const cycleGoal = (by: number) => {
        const index = Math.max(0, Math.min(goalCount - 1, goalIndex + by))
        if (index === goalIndex || !data) return
        const lay = layoutGraph(data.goals[index]!)
        const first = readingOrder(lay)[0]
        setGoalAt(index)
        setBoxId(first?.id ?? null)
        setOffset(first ? reveal({ x: 0, y: 0 }, first, lay, viewSize) : { x: 0, y: 0 })
      }
      const move = (dx: number, dy: number) => setOffset((o) => pan(o, dx, dy, layout, viewSize))
      const cycle = (by: number) => {
        const order = readingOrder(layout)
        if (!order.length) return
        const at = order.findIndex((b) => b.id === boxId)
        // Nothing selected yet: Tab starts at the first box, Shift+Tab at the last.
        const next = at < 0 ? (by > 0 ? order[0]! : order.at(-1)!) : order[(at + by + order.length) % order.length]!
        setBoxId(next.id)
        setOffset((o) => reveal(o, next, layout, viewSize))
      }
      if (name === "t" || name === "g") setMode("tree")
      else if (name === "left" || name === "h") move(-6, 0)
      else if (name === "right" || name === "l") move(6, 0)
      else if (name === "up" || name === "k") move(0, -2)
      else if (name === "down" || name === "j") move(0, 2)
      else if (name === "pageup") move(0, -viewSize.height)
      else if (name === "pagedown") move(0, viewSize.height)
      else if (name === "home") setOffset({ x: 0, y: 0 })
      else if (name === "end") move(layout.width, layout.height)
      else if (name === "tab") cycle(key.shift ? -1 : 1)
      else if (name === "n") cycle(1)
      else if (name === "p") cycle(-1)
      else if (name === "]" || name === "}") cycleGoal(1)
      else if (name === "[" || name === "{") cycleGoal(-1)
      else if ((name === "return" || name === "enter") && boxId && goal) follow({ type: "node", goal: goal.goal_key, node: boxId })
      return
    }
    if (name === "pageup") { jump(-Math.max(1, listHeight - 1)); return }
    if (name === "pagedown") { jump(Math.max(1, listHeight - 1)); return }
    step(name === "space" ? "space" : name)
  })

  // One wheel for the whole screen: it scrolls whatever is showing, wherever the pointer is.
  const wheel = (event: { scroll?: { direction?: string }; modifiers?: { shift?: boolean } }) => {
    const d = event.scroll?.direction
    if (!d) return
    const dir = d === "up" || d === "left" ? -1 : d === "down" || d === "right" ? 1 : 0
    if (!dir) return
    if (detail) { bodyRef.current?.scrollBy(dir * 3); return }
    if (graphOn && layout) {
      const across = d === "left" || d === "right" || event.modifiers?.shift === true
      setOffset((o) => pan(o, across ? dir * 6 : 0, across ? 0 : dir * 3, layout, viewSize))
      return
    }
    jump(dir * 3)
  }

  if (asking) {
    const row = notes?.find((n) => n.key === asking.key) ?? data?.shelf.find((r) => r.key === asking.key)
    const copy = deleteCopy({ kind: row?.kind || "note", title: row?.title || asking.key })
    return (
      <Confirm
        theme={theme} title={copy.title} lines={copy.lines} no={copy.no} yes={copy.yes} hint="Enter = No · y = Yes · Esc = No"
        onAnswer={(yes) => {
          setAsking(null)
          if (!yes) return
          onDelete?.(asking.key)
          if (asking.back === "detail") setTrail((t) => t.slice(0, -1))
          onRefresh()
        }}
      />
    )
  }

  const backLabel = detail ? "Back (esc)" : "Close (esc)"
  const lead = `Koma | ${head} · ${TITLES[view]}`
  // The crumb gives way first: it is clipped with an ellipsis so the Back action never wraps or leaves the row.
  const crumbRoom = inner - lead.length - (backLabel.length + 2) - 3
  const trailText = detail && crumbRoom >= 6 ? ` · ${clip(crumb(detail), crumbRoom)}` : ""
  const header = (
    <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
      <box flexShrink={1} minWidth={0}>
        <text wrapMode="none">
          <span fg={theme.fg}>Koma</span>
          <span fg={theme.dim}> | </span>
          <span fg={theme.accent}>{`${head} · ${TITLES[view]}`}</span>
          {trailText ? <span fg={theme.dim}>{trailText}</span> : null}
        </text>
      </box>
      <Action label={backLabel} theme={theme} plain onPress={() => detail ? back() : onBack()} />
    </box>
  )
  const hint = aside || fitHints(hintSegments(detail !== null, links.length > 0, graphOn, view, onDelete !== undefined, detail?.type === "item" && isDeletable(detail.key)), inner - 1)

  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingBottom={1} onMouseScroll={wheel}>
      {header}
      {view === "shelf" && !detail ? (
        <box flexDirection="column" flexShrink={0} paddingTop={1}>
          <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.accent} title=" Search " titleColor={theme.accent}>
            <input
              value={query}
              focused
              placeholder="Words from a key, title or note"
              placeholderColor={theme.dim}
              textColor={theme.fg}
              focusedTextColor={theme.fg}
              backgroundColor={theme.bg}
              focusedBackgroundColor={theme.bg}
              cursorColor={theme.accent}
              onInput={(value: string) => { setQuery(value); setAside("") }}
            />
          </box>
        </box>
      ) : null}
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1}>
        {detail ? (
          <DetailView bodyRef={bodyRef} detail={detail} data={data} itemFor={itemFor} links={links} pick={pick} onPick={setPick} onFollow={follow} theme={theme} syntaxStyle={syntaxStyle} width={inner} height={height} />
        ) : (
          graphOn ? (
            <Panel title="trajectory · graph" hot={false} theme={theme} status={layout && goal ? `${goal.goal_key} ${goalIndex + 1}/${data?.goals.length ?? 1}${boxId ? ` · ${layout.boxes.find((b) => b.id === boxId)?.number ?? ""} ${layout.boxes.find((b) => b.id === boxId)?.node.label ?? ""}` : ""} · x ${offset.x}/${Math.max(0, layout.width - viewSize.width)} · y ${offset.y}/${Math.max(0, layout.height - viewSize.height)}` : ""}>
              {!layout || layout.boxes.length === 0 ? <text fg={theme.dim} paddingLeft={1}>{goal ? "This goal has no steps yet." : EMPTY.trajectory}</text> : (
                <box
                  ref={canvas}
                  flexDirection="column"
                  flexGrow={1}
                  flexBasis={0}
                  minHeight={0}
                  paddingLeft={1}
                  onMouseDown={(event: { x: number; y: number }) => {
                    const c = canvas.current
                    if (!c) return
                    const hit = boxAt(layout, event.x - c.x - 1 + offset.x, event.y - c.y + offset.y)
                    if (!hit) return
                    setBoxId(hit.id)
                    if (goal) follow({ type: "node", goal: goal.goal_key, node: hit.id })
                  }}
                >
                  {windowLines(grid, offset, viewSize).map((runs, row) => (
                    <text key={row} wrapMode="none" fg={theme.dim}>
                      {runs.map((run, i) => <span key={i} fg={graphInk(run.tone, theme)}>{run.text}</span>)}
                    </text>
                  ))}
                </box>
              )}
            </Panel>
          ) : (
          <Panel title={TITLES[view]} hot={false} theme={theme} status={data ? `${summary(view, data)}${rows.length > listHeight ? ` · ${shown.from + 1}-${shown.from + shown.rows.length} of ${rows.length}` : ""}` : "loading…"}>
            {rows.length === 0
              ? <text fg={theme.dim} paddingLeft={1}>{data ? EMPTY[view] : "Loading…"}</text>
              : <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
                  {shown.rows.map((row) => (
                    <Line key={row.id} row={row} on={row.id === selected} theme={theme} width={inner - 4}
                      onFold={() => {
                        setSelected(row.id)
                        setCollapsed((c) => { const n = new Set(c); if (n.has(row.id)) n.delete(row.id); else n.add(row.id); return n })
                      }}
                      onPress={() => {
                        setSelected(row.id)
                        if (row.ref) { open(row); return }
                        setCollapsed((c) => { const n = new Set(c); if (n.has(row.id)) n.delete(row.id); else n.add(row.id); return n })
                      }} />
                  ))}
                </box>}
          </Panel>
          )
        )}
      </box>
      <text fg={theme.dim} wrapMode="none">{` ${hint}`}</text>
    </box>
  )
}

const OPENED_CAP = 12

/** The shelf item a detail screen shows, if any. */
function itemKeyOf(detail: Detail, data: BrowseData | null): string {
  if (detail.type === "item") return detail.key
  if (detail.type === "node") return data?.goals.find((g) => g.goal_key === detail.goal)?.nodes.find((n) => n.id === detail.node)?.resource_key ?? ""
  return ""
}

/** The goal (and node) a tree row id stands for: `goal:<key>` or `node:<goal>:<node>`. */
export function selectedGoal(goals: Goal[], selected: string): { index: number; node: string | null } {
  let best = -1
  let node: string | null = null
  goals.forEach((g, i) => {
    if (selected === `goal:${g.goal_key}`) { if (best < 0) { best = i; node = null } }
    else if (selected.startsWith(`node:${g.goal_key}:`) && (best < 0 || g.goal_key.length > goals[best]!.goal_key.length)) { best = i; node = selected.slice(`node:${g.goal_key}:`.length) }
  })
  return { index: Math.max(0, best), node }
}

function clip(text: string, room: number): string {
  const chars = [...text]
  return chars.length <= room ? text : `${chars.slice(0, Math.max(1, room - 1)).join("")}…`
}

/** Footer segments, highest priority first. */
export function hintSegments(detail: boolean, links: boolean, graph: boolean, view: BrowseView, deletes = false, deletable = false): string[] {
  if (detail) {
    const base = links
      ? ["esc goes back", "enter follows", "↑↓ choose a link, then scroll", "space/pgup/pgdn/home/end scroll"]
      : ["esc goes back", "↑↓ space/pgup/pgdn/home/end scroll"]
    return deletes && deletable ? [base[0]!, "d deletes this note", ...base.slice(1)] : base
  }
  if (graph) return ["esc tree", "t tree", "enter opens", "[ ] goal", "tab next node", "←→↑↓ wheel scroll", "shift+wheel across"]
  if (view === "trajectory") return ["esc closes", "g graph", "enter opens", "↑↓ wheel pgup/pgdn move", "space or ←→ folds", "click the arrow to fold, the line to open"]
  if (view === "shelf") return ["esc clears or closes", "type to search", "enter opens", "↑↓ wheel pgup/pgdn move", ...(deletes ? ["ctrl+x deletes a kb/ note"] : []), "click folds or opens"]
  return ["esc closes", "enter opens", "↑↓ wheel pgup/pgdn move", "← closes", "click folds or opens"]
}

/** Join what fits: the lowest-priority segments (the end of the list) drop first. */
export function fitHints(segments: string[], room: number): string {
  const list = [...segments]
  while (list.length > 1 && [...list.join(" · ")].length > room) list.pop()
  return clip(list.join(" · "), Math.max(1, room))
}

function graphInk(tone: Tone, theme: Theme): string {
  switch (tone) {
    case "select": return theme.accent
    case "success": return theme.success
    case "warn": return theme.warn
    case "error": return theme.error
    case "info": return theme.info
    case "box": return theme.fg
    default: return theme.dim
  }
}

function summary(view: BrowseView, data: BrowseData): string {
  if (view === "shelf") return `${data.shelf.length} items`
  if (view === "trajectory") return `${data.goals.length} goals`
  return `${data.reports.length} reports`
}

function crumb(detail: Detail): string {
  return detail.type === "node" ? `${detail.goal} / ${detail.node}` : detail.key
}

const MARKS: Record<string, "error" | "warn" | "info" | "success"> = { critical: "error", high: "error", medium: "warn", low: "info", info: "info", open: "warn", confirmed: "success", verified: "success", returned: "warn", dismissed: "info", "no-go": "error", go: "success" }

function Line({ row, on, theme, width, onPress, onFold }: { row: TreeRow; on: boolean; theme: Theme; width: number; onPress: () => void; onFold: () => void }) {
  const glyph = row.kind === "folder" ? (row.open ? "▾" : "▸") : "•"
  const tone = MARKS[row.mark.toLowerCase()]
  const mark = row.mark ? (row.kind === "folder" && !row.ref ? `(${row.mark})` : row.mark) : ""
  const front = `${row.guide ?? "  ".repeat(row.depth)}${glyph} `
  const number = row.number ? `(${row.number}) ` : ""
  const refs = row.refs?.length ? ` [${row.refs.map((r) => `(${r})`).join(", ")}]` : ""
  const room = Math.max(10, width - [...front].length - number.length - (mark ? mark.length + 1 : 0) - refs.length)
  const text = row.detail ? `${row.label}  ${row.detail}` : row.label
  const clipped = [...text].length > room ? `${[...text].slice(0, room - 1).join("")}…` : text
  const labelLen = Math.min([...row.label].length, [...clipped].length)
  const label = [...clipped].slice(0, labelLen).join("")
  const rest = [...clipped].slice(labelLen).join("")
  return (
    <box height={1} flexShrink={0} flexDirection="row" backgroundColor={on ? theme.panel : undefined} paddingLeft={1}>
      <box flexShrink={0} onMouseDown={onFold}>
        <text wrapMode="none" fg={on ? theme.accent : theme.dim}>{front}</text>
      </box>
      <box flexGrow={1} minWidth={0} onMouseDown={onPress}>
        <text wrapMode="none" fg={theme.fg}>
          {number ? <span fg={theme.dim}>{number}</span> : null}
          <span fg={row.kind === "folder" && !row.ref ? theme.accent : theme.fg}>{label}</span>
          <span fg={theme.dim}>{rest}</span>
          {mark ? <span fg={tone ? theme[tone] : theme.dim}>{` ${mark}`}</span> : null}
          {refs ? <span fg={theme.info}>{refs}</span> : null}
        </text>
      </box>
    </box>
  )
}

function linksOf(detail: Detail, data: BrowseData | null, item: OpenItem | null): Link[] {
  if (!data) return []
  if (detail.type === "node") {
    const goal = data.goals.find((g) => g.goal_key === detail.goal)
    const node = goal?.nodes.find((n) => n.id === detail.node)
    if (!goal || !node) return []
    const near = describe(goal, node.id)
    const out: Link[] = []
    const to = (n: { id: string }): Detail => ({ type: "node", goal: goal.goal_key, node: n.id })
    if (node.resource_key) out.push({ label: node.resource_key, hint: "the shelf item", to: { type: "item", key: node.resource_key } })
    for (const e of near?.from ?? []) out.push({ label: `(${e.number}) ${e.node.label || e.node.id}`, hint: `reference from${e.rel ? ` · ${e.rel}` : ""}`, to: to(e.node) })
    for (const e of near?.to ?? []) out.push({ label: `(${e.number}) ${e.node.label || e.node.id}`, hint: `reference to${e.rel ? ` · ${e.rel}` : ""}`, to: to(e.node) })
    for (const e of near?.related ?? []) out.push({ label: `(${e.number}) ${e.node.label || e.node.id}`, hint: "related", to: to(e.node) })
    return out
  }
  if (detail.type === "report") {
    const report = data.reports.find((r) => r.key === detail.key)
    return (report?.finding_keys ?? []).map((k) => ({ label: k, hint: "finding", to: { type: "item", key: k } as Detail }))
  }
  if (!item || item.key !== detail.key) return []
  const list = fields(item.content) ?? []
  const keys = new Set<string>()
  for (const f of list) for (const part of f.value.split(/,\s*/)) if (isKey(part.trim()) && part.trim() !== item.key) keys.add(part.trim())
  return [...keys].map((k) => ({ label: k, hint: "linked", to: { type: "item", key: k } as Detail }))
}

function DetailView({ bodyRef, detail, data, itemFor, links, pick, onPick, onFollow, theme, syntaxStyle, width, height }: {
  bodyRef: { current: ScrollBoxRenderable | null }
  detail: Detail; data: BrowseData | null; itemFor: (key: string) => OpenItem | null; links: Link[]; pick: number
  onPick: (i: number) => void; onFollow: (to: Detail) => void; theme: Theme; syntaxStyle: SyntaxStyle; width: number; height: number
}) {
  const item = detail.type === "item" ? itemFor(detail.key) : null
  let body: ReactNode = null
  let title = ""
  if (detail.type === "node") {
    const goal = data?.goals.find((g) => g.goal_key === detail.goal)
    const node = goal?.nodes.find((n) => n.id === detail.node)
    title = node ? node.label || node.id : detail.node
    body = node ? <NodeBody node={node} goal={goal!} item={node.resource_key ? itemFor(node.resource_key) : null} width={width} theme={theme} syntaxStyle={syntaxStyle} /> : <text fg={theme.dim}>This node is no longer on the map.</text>
  } else if (detail.type === "report") {
    const report = data?.reports.find((r) => r.key === detail.key)
    title = report?.title || detail.key
    body = report ? <ReportBody report={report} width={width} theme={theme} syntaxStyle={syntaxStyle} /> : <text fg={theme.dim}>This report is no longer on the shelf.</text>
  } else {
    title = detail.key
    body = !item ? <text fg={theme.dim}>Loading…</text> : <ItemBody item={item} width={width} theme={theme} syntaxStyle={syntaxStyle} />
  }
  // The link list takes a quarter of the screen at most, so the body keeps room to read.
  const win = Math.min(7, Math.max(2, Math.floor(height / 4)))
  const first = Math.max(0, Math.min(pick - Math.floor(win / 2), links.length - win))
  const shown = links.slice(first, first + win)
  const clipped = links.length > shown.length
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={7}>
      <Panel title={title.length > width - 20 ? `${title.slice(0, width - 21)}…` : title} hot={false} theme={theme}>
        <scrollbox ref={bodyRef} flexGrow={1} flexBasis={0} minHeight={5} scrollY focusable={false} scrollbarOptions={scrollbars(theme)}>
          <box flexDirection="column" paddingLeft={1} paddingRight={1}>{body}</box>
        </scrollbox>
      </Panel>
      </box>
      {links.length ? (
        <box flexShrink={0} flexDirection="column" paddingTop={1}>
          <text fg={theme.dim}>{clipped ? ` links ${first + 1}–${first + shown.length} of ${links.length}` : ` links (${links.length})`}</text>
          {shown.map((link, i) => (
            <box key={`${link.label}-${first + i}`} height={1} flexShrink={0} paddingLeft={1} backgroundColor={first + i === pick ? theme.panel : undefined} onMouseDown={() => { onPick(first + i); onFollow(link.to) }}>
              <text wrapMode="none"><span fg={first + i === pick ? theme.accent : theme.dim}>{first + i === pick ? "› " : "  "}</span><span fg={theme.accent}>{link.label}</span><span fg={theme.dim}>{`  ${link.hint}`}</span></text>
            </box>
          ))}
        </box>
      ) : null}
    </box>
  )
}


type Table = { name: number; stack: boolean; room: number }
const TableContext = createContext<Table>({ name: 12, stack: false, room: 40 })

/** Name column: the longest name plus a space, between 10 and 16 columns; on a narrow screen the name sits above the value. */
export function tableFor(names: string[], width: number): Table {
  const longest = Math.max(0, ...names.map((n) => [...n].length))
  // Room for one line of text inside the panel: borders, padding and the scrollbar take five columns.
  return { name: Math.max(10, Math.min(16, longest + 1)), stack: width < 56, room: Math.max(8, width - 5) }
}

/** One row of the detail table: a fixed name column, the value takes the rest and wraps. */
function Row({ name, children, theme }: { name: string; children: ReactNode; theme: Theme }) {
  const table = useContext(TableContext)
  const label = clip(name, table.stack ? table.room : table.name - 1)
  if (table.stack) {
    return (
      <box flexDirection="column">
        <text fg={theme.dim} wrapMode="none">{label}</text>
        <box paddingLeft={2} minWidth={0}>{children}</box>
      </box>
    )
  }
  return (
    <box flexDirection="row">
      <box width={table.name} flexShrink={0}><text fg={theme.dim} wrapMode="none">{label}</text></box>
      <box flexShrink={1} flexGrow={1} minWidth={0}>{children}</box>
    </box>
  )
}

function Field({ name, value, theme, syntaxStyle }: { name: string; value: string; theme: Theme; syntaxStyle: SyntaxStyle }) {
  if (name === "markdown" || (name === "body" && value.includes("\n"))) {
    return <Row name={name} theme={theme}><MarkdownBody content={value} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} /></Row>
  }
  const mark = MARKS[value.toLowerCase()]
  return <Row name={name} theme={theme}><text fg={mark ? theme[mark] : theme.fg} wrapMode="word">{value}</text></Row>
}

function ItemBody({ item, width, theme, syntaxStyle }: { item: OpenItem; width: number; theme: Theme; syntaxStyle: SyntaxStyle }) {
  const list = fields(item.content)
  return (
    <TableContext.Provider value={tableFor([...(item.key.startsWith("progress/") ? [] : ["revision"]), ...(list ?? []).map((f) => f.name)], width)}>
      {item.key.startsWith("progress/") ? null : <Row name="revision" theme={theme}><text fg={theme.fg}>{`${item.revision}`}</text></Row>}
      {list ? list.map((f) => <Field key={f.name} name={f.name} value={f.value} theme={theme} syntaxStyle={syntaxStyle} />)
        : <Row name="content" theme={theme}><MarkdownBody content={item.content} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} /></Row>}
    </TableContext.Provider>
  )
}

function NodeBody({ node, goal, item, width, theme, syntaxStyle }: { node: GoalNode; goal: Goal; item: OpenItem | null; width: number; theme: Theme; syntaxStyle: SyntaxStyle }) {
  const number = describe(goal, node.id)?.number ?? ""
  const rows: [string, string][] = [["number", number ? `(${number})` : ""], ["goal", goal.goal_key], ["kind", node.kind], ["status", node.status], ["severity", node.severity], ["shelf item", node.resource_key]]
  return (
    <TableContext.Provider value={tableFor([...rows.filter(([, v]) => v).map(([n]) => n), "note"], width)}>
      {rows.filter(([, v]) => v).map(([name, value]) => <Field key={name} name={name} value={value} theme={theme} syntaxStyle={syntaxStyle} />)}
      {node.note ? <Field name="note" value={node.note} theme={theme} syntaxStyle={syntaxStyle} /> : null}
      {node.resource_key ? (
        <box flexDirection="column" paddingTop={1}>
          <text fg={theme.dim}>{"── content ──"}</text>
          {item && item.key === node.resource_key ? <ItemBody item={item} width={width} theme={theme} syntaxStyle={syntaxStyle} /> : <text fg={theme.dim}>Loading…</text>}
        </box>
      ) : null}
    </TableContext.Provider>
  )
}

function ReportBody({ report, width, theme, syntaxStyle }: { report: Report; width: number; theme: Theme; syntaxStyle: SyntaxStyle }) {
  const rows: [string, string][] = [["audience", report.audience], ["go / no-go", report.go_no_go], ["severity", report.severity_summary], ["revision", `${report.revision}`]]
  return (
    <TableContext.Provider value={tableFor([...rows.filter(([, v]) => v).map(([n]) => n), "report"], width)}>
      {rows.filter(([, v]) => v).map(([name, value]) => <Field key={name} name={name} value={value} theme={theme} syntaxStyle={syntaxStyle} />)}
      <Row name="report" theme={theme}><MarkdownBody content={report.markdown || "_The report has no body yet._"} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} /></Row>
    </TableContext.Provider>
  )
}

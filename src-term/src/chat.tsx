import { BoxRenderable, CodeRenderable, TextRenderable, type RenderNodeContext } from "@opentui/core"
import { holdSyntax, markdownHighlighter, noteSyntaxUse } from "./syntax.ts"
import type { MarkdownRenderable, PasteEvent, Renderable, ScrollBoxRenderable, SyntaxStyle, TextareaRenderable, TextareaAction } from "@opentui/core"
import { useKeyboard, useRenderer, useTerminalDimensions } from "@opentui/react"
import { type CaretArea, charIndexAt, charIndexOf, mergeComposerChange, setCaretChar, utf16Offset } from "./caret.ts"
import { createContext, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react"
import {
  assignSlots,
  countTurns,
  historyRows,
  isDetached,
  keepRange,
  messageSize,
  nextRenderFrom,
  shiftWindow,
  tailFrom,
  turnOwners,
  windowBudget,
  windowEnd,
} from "./history.ts"
import { FolderGuide } from "./dirs.tsx"
import { PALETTE_VISIBLE, commandSuggestions, fitRow, labelColumn, padLabel, paletteRows, paletteTarget, paletteWindowRows, paletteWindow, type PaletteMove } from "./palette.ts"
import { forwardKey } from "./keys.ts"
import {
  planReadout,
  showImagePath,
  type Attachment,
  type ChatMessage,
  type ContextUsage,
  type SessionSnap,
  type Snapshot,
  type ToolCall,
} from "./protocol.ts"
import { SolidScrollBar } from "./modes/bits.tsx"
import { nextStreamPaint, STREAM_PAINT_MS, type StreamPaint } from "./stream-paint.ts"
import { BORDER_LEFT, BORDER_TOP, scrollbars, type Theme } from "./theme.ts"

import { Toast, type LocalNotice } from "./toast.tsx"
import { isTipsCommand, tipsNotice, toggleTips, useTips } from "./tips-setting.ts"
import { memlogEnabled, registerMemorySource } from "./memlog.ts"
import { CALM, fullSweep, IDLE_COLLECT_MS, ramTone, useCleaning, useIdleCollect, useLiveSweep, usePressureValve, useScrollSweep, type Pressure } from "./pressure.ts"
import { memoryFootprint } from "./footprint.ts"

function useTerminalSize() {
  const renderer = useRenderer()
  const [size, setSize] = useState({ width: renderer.width, height: renderer.height })
  useEffect(() => {
    const read = () => setSize((current) => current.width === renderer.width && current.height === renderer.height ? current : { width: renderer.width, height: renderer.height })
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])
  return size
}

export const COMPOSER_KEYS = [
  { name: "return", action: "submit" as const },
  { name: "enter", action: "submit" as const },
  { name: "kpenter", action: "submit" as const },
  { name: "return", shift: true, action: "newline" as const },
  { name: "enter", shift: true, action: "newline" as const },
  { name: "kpenter", shift: true, action: "newline" as const },
  // Ghostty, iTerm, Kitty, and VS Code map Shift+Enter to ESC CR. That arrives as
  // meta+return, which would otherwise submit.
  { name: "return", meta: true, action: "newline" as const },
  { name: "enter", meta: true, action: "newline" as const },
  { name: "kpenter", meta: true, action: "newline" as const },
  { name: "j", ctrl: true, action: "newline" as const },
  // Kitty can report Ctrl+J as the linefeed codepoint rather than the letter j.
  { name: "\n", ctrl: true, action: "newline" as const },
  // Home and End stay on the caret's line; Ctrl+Home goes to the start of the draft.
  // Ctrl+End, and End on an empty draft, return the transcript to the newest message
  // (Composer's key handler takes them before the textarea does).
  { name: "home", action: "line-home" as const },
  { name: "end", action: "line-end" as const },
  { name: "home", shift: true, action: "select-line-home" as const },
  { name: "end", shift: true, action: "select-line-end" as const },
  { name: "home", ctrl: true, action: "buffer-home" as const },
  // Undo besides Ctrl+-: Ctrl+_ (0x1f, or Ctrl+Shift+- under the kitty protocol) and
  // Ctrl+Z, which raw mode delivers as a key rather than a suspend.
  { name: "_", ctrl: true, action: "undo" as const },
  { name: "-", ctrl: true, shift: true, action: "undo" as const },
  { name: "z", ctrl: true, action: "undo" as const },
]
export const PALETTE_KEYS = [
  { name: "up", action: "palette-nav" as const },
  { name: "down", action: "palette-nav" as const },
  { name: "tab", action: "palette-nav" as const },
]
/** The chat popup also pages and jumps to its ends; the textarea must not take these. */
const PALETTE_PAGE_KEYS = [
  { name: "pageup", action: "palette-nav" as const },
  { name: "pagedown", action: "palette-nav" as const },
  { name: "home", action: "palette-nav" as const },
  { name: "end", action: "palette-nav" as const },
]
type ComposerKeyBinding = { name: string; action: TextareaAction; ctrl?: boolean; shift?: boolean; meta?: boolean }
/** Built once: a fresh array per render would make the textarea rebuild its key map. */
const COMPOSER_BINDINGS = COMPOSER_KEYS as ComposerKeyBinding[]
export const COMPOSER_PALETTE_KEYS = [...COMPOSER_KEYS, ...PALETTE_KEYS, ...PALETTE_PAGE_KEYS] as ComposerKeyBinding[]

/** Wait after the first history lands, so the attach snapshot's parse garbage and first paint have settled. */
export const STARTUP_SWEEP_MS = 1500

/**
 * One sweep shortly after the first history renders. The attach snapshot is parsed whole
 * and the first paint allocates widely; the freed pages otherwise stay in the footprint
 * until a later sweep, which kept the first seconds of a long session near 100 MB.
 */
function useStartupSweep(ready: boolean): void {
  const done = useRef(false)
  useEffect(() => {
    if (!ready || done.current) return
    done.current = true
    const timer = setTimeout(() => {
      try {
        fullSweep()
      } catch {
        // A failed sweep frees nothing.
      }
    }, STARTUP_SWEEP_MS)
    return () => clearTimeout(timer)
  }, [ready])
}

export function Chat({
  snap,
  theme,
  syntaxStyle,
  focused,
  rewind = null,
  overlay = null,
  modalOverlay = null,
  notice = null,
  onNoticeDismiss,
  send,
  sendTracked,
  onFlushError,
  onRecycle: _onRecycle,
  roomOn = false,
  history,
}: {
  snap: Snapshot
  theme: Theme
  syntaxStyle: SyntaxStyle
  focused: boolean
  rewind?: { entries: string[]; selected: number } | null
  overlay?: ReactNode
  modalOverlay?: ReactNode
  notice?: LocalNotice | null
  onNoticeDismiss?: () => void
  send: (request: unknown) => void
  sendTracked: (request: unknown) => Promise<string>
  onFlushError: (text: string) => void
  /** Kept for launcher API compatibility. View recycle is disabled. */
  onRecycle?: (id: string) => void
  /** A room is running beside this chat. A string is the ultra preset it runs (the mark reads `ultra · <preset>`). */
  roomOn?: boolean | string
  /** History paging for a windowed daemon. Keep its identity across renders. */
  history?: HistoryAccess
}) {
  void _onRecycle
  const flushRef = useRef<() => Promise<boolean>>(async () => true)
  // Set by HistoryPane, called by the composer's keys: stable ref objects, so neither re-renders.
  const latestRef = useRef<(() => void) | null>(null)
  const pagerRef = useRef<HistoryPager | null>(null)
  // What the transcript and the queue share; read by the queue only, so Chat never re-renders for it.
  const [size] = useState(chromeSize)
  const [pressure, setPressure] = useState(CALM)
  // Whether the transcript is scrolled back: the composer's status row then shows the Latest hint.
  const [scrolledBack, setScrolledBack] = useState(false)
  const onFollowing = useRef((following: boolean) => setScrolledBack(!following)).current
  const session = snap.sessions.find((row) => row.id === snap.foreground_id) ?? snap.sessions[0]
  const turnRef = useRef({ session, status: snap.global.status })
  turnRef.current = { session, status: snap.global.status }
  useIdleCollect(
    () => {
      const turn = turnRef.current
      return !turn.session || !isThinking(turn.status, turn.session)
    },
    IDLE_COLLECT_MS,
  )
  useStartupSweep(session != null && session.messages.length > 0)
  const cleaning = useCleaning()
  if (!session) {
    return (
      <box flexGrow={1}>
        <text fg={theme.dim}>This daemon has no session yet.</text>
      </box>
    )
  }
  const interaction = modalOverlay ? modalOverlay : session.awaiting_approval ? <Approval session={session} theme={theme} send={send} /> : rewind ? (
    <RewindOverlay rewind={rewind} theme={theme} send={send} />
  ) : overlay ? (
    overlay
  ) : null
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingBottom={1}>
      {snap.global.toast ? <Toast key={`daemon:${snap.global.toast_event_id ?? snap.global.toast.join(":")}`} id={snap.global.toast_event_id ?? snap.global.toast.join(":")} kind={snap.global.toast[0]} text={snap.global.toast[1]} theme={theme} hidden={notice != null} /> : null}
      {notice ? <Toast key={`local:${notice.id}`} id={notice.id} kind={notice.kind ?? "info"} text={notice.text} theme={theme} onDismiss={onNoticeDismiss} /> : null}
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} onSizeChange={size.onSize}>
        <HistoryPane session={session} theme={theme} syntaxStyle={syntaxStyle} onPressure={setPressure} history={history} latestRef={latestRef} pagerRef={pagerRef} onFollowing={onFollowing} />
        <Steers session={session} theme={theme} selected={snap.global.pending_steer_sel} focused={snap.global.pending_steer_focus} size={size} />
      </box>
      <Composer
        snap={snap}
        session={session}
        theme={theme}
        pressure={pressure}
        roomOn={roomOn}
        cleaning={cleaning}
        focused={focused}
        compact={Boolean(modalOverlay)}
        interaction={interaction}
        send={send}
        sendTracked={sendTracked}
        flushRef={flushRef}
        onFlushError={onFlushError}
        latestRef={latestRef}
        pagerRef={pagerRef}
        scrolledBack={scrolledBack}
      />
    </box>
  )
}

function modeMark(agentMode: string, session: SessionSnap | undefined): { icon: string; label: string; color: string } {
  switch (agentMode) {
    case "auto":
      return { icon: "»", label: "Auto", color: "warn" }
    case "plan":
      return { icon: "●", label: "Planning", color: "info" }
    case "yolo":
      return { icon: "!", label: "Yooloo", color: "error" }
    case "sdlc": {
      const phase = session?.sdlc_phase
      const branch = session?.sdlc_branch
      const label = phase ? (branch ? `sdlc:${phase} · ${branch}` : `sdlc:${phase}`) : "sdlc"
      return { icon: "◆", label, color: "info" }
    }
    default:
      return { icon: "●", label: "Normal", color: "success" }
  }
}

/**
 * History paging for a windowed daemon (`DaemonLink.fetchHistory` / `setView`).
 * `fetch` resolves true once the page is in the session the pane is given next.
 */
export type HistoryAccess = {
  fetch: (sessionId: string, at: { before: number } | { after: number }) => Promise<boolean>
  view: (sessionId: string, view: { keepFrom: number; keepTo: number } | null) => void
}

/**
 * `fill` is an older page fetched while following a tail that does not fill the viewport:
 * it lands without moving the window off the bottom.
 */
type PageKind = "older" | "newer" | "tail" | "fill"

/** Keyboard scrolling of the transcript: `page(-1)` is PgUp, `page(1)` PgDn. */
export type HistoryPager = { page: (direction: number) => void }

export function HistoryPane({
  session,
  theme,
  syntaxStyle,
  onPressure,
  history,
  latestRef,
  pagerRef,
  onFollowing,
}: {
  session: SessionSnap
  theme: Theme
  syntaxStyle: SyntaxStyle
  onPressure?: (pressure: Pressure) => void
  history?: HistoryAccess
  /** Set to a function that jumps to the newest messages and follows them. */
  latestRef?: { current: (() => void) | null }
  /** Set to the keyboard pager of this transcript. */
  pagerRef?: { current: HistoryPager | null }
  /**
   * Told when the pane starts or stops following the newest messages. With it the owner shows the
   * Latest hint (the composer's status row); without it the pane shows the hint on a row of its own.
   */
  onFollowing?: (following: boolean) => void
}) {
  const scrollRef = useRef<ScrollBoxRenderable | null>(null)
  const stickRef = useRef(true)
  const expandingRef = useRef(false)
  // A jump to the newest messages asked for while a page step was restoring: run it once that settles.
  const wantLatest = useRef(false)
  const restoreRef = useRef<(() => void) | null>(null)
  // A forward page drops the rows above the viewport. The scroll offset falls
  // to 0, which is the top of the new page, not a request to load older rows.
  const pagedForward = useRef(false)
  const sessionRef = useRef(session)
  sessionRef.current = session
  // Absolute index of messages[0]; rows carry absolute `sourceIndex`.
  const base = session.base ?? 0
  const detached = isDetached({ base, total: session.total ?? base + session.messages.length, messages: session.messages })
  // A history page in flight, and whether the last one landed in the session.
  const pendingPage = useRef<PageKind | null>(null)
  const pageLanded = useRef(false)
  const [pageTick, setPageTick] = useState(0)
  // The lowest base a fill asked for in this history: a fill never asks again at or above it,
  // so a page that did not move the base (failed, empty, trimmed away) is not asked for twice.
  const fillFloor = useRef<{ key: string; base: number } | null>(null)
  const rows = useMemo(() => historyRows(session.messages, base), [session.messages, base])
  // The turn each row belongs to, so a turn whose head is not mounted keeps its id and slot.
  const owners = useMemo(() => turnOwners(rows), [rows])
  const historyKey = `${session.id}:${session.history_rev}`
  const historyKeyRef = useRef(historyKey)
  historyKeyRef.current = historyKey
  const [from, setFrom] = useState(() => {
    const full = windowBudget(false)
    return tailFrom(historyRows(session.messages, session.base ?? 0), full.tailRows, full.tailBytes)
  })
  const [following, setFollowing] = useState(true)
  useEffect(() => { onFollowing?.(following) }, [following, onFollowing])
  useEffect(() => () => { onFollowing?.(true) }, [onFollowing])
  const [sticky, setSticky] = useState<ChatMessage | null>(null)
  // The transcript column's laid-out width, for the sticky row's ellipsis; seeded from the root's content width.
  const renderer = useRenderer()
  const [paneWidth, setPaneWidth] = useState(() => Math.max(1, renderer.width - 4))
  const onPaneSize = useRef(function (this: Renderable) {
    const next = this.width
    if (next > 0) setPaneWidth((current) => current === next ? current : next)
  }).current
  // Moved during render, so no commit mounts the stale window and then drops its rows.
  const [seen, setSeen] = useState({ rows, historyKey })
  const pressureCleanup = useRef(() => {})
  const pressure = usePressureValve(
    session.id,
    () => pressureCleanup.current(),
    (run) => { const box = scrollRef.current; if (box) box.afterLayout(run); else run() },
  )
  // A streaming reply leaves garbage faster than the idle collector's hints free it.
  useLiveSweep(() => {
    const live = sessionRef.current
    return !live.awaiting_approval && Boolean(live.working || live.waiting || live.streaming || live.stream_reasoning)
  })
  // A fling allocates faster than JavaScriptCore collects; sweep on scroll events and page landings.
  const noteScroll = useScrollSweep()
  const reduced = pressure.reduced
  const budget = windowBudget(reduced)
  if (seen.rows !== rows || seen.historyKey !== historyKey) {
    const sessionChanged = seen.historyKey !== historyKey
    if (sessionChanged) {
      stickRef.current = true
      setFollowing(true)
      setSticky(null)
      // A page asked for the replaced history is dropped when it lands.
      if (pendingPage.current) {
        pendingPage.current = null
        expandingRef.current = false
      }
    }
    const next = nextRenderFrom(seen.rows, rows, from, stickRef.current, sessionChanged, budget.tailRows, budget.tailBytes)
    setSeen({ rows, historyKey })
    if (next !== from) setFrom(next)
  }
  const end = windowEnd(rows, from, budget.mountRows, budget.mountBytes)

  useEffect(() => { onPressure?.(pressure) }, [onPressure, pressure])

  useEffect(() => {
    if (!stickRef.current) return
    const tail = tailFrom(rows, budget.tailRows, budget.tailBytes)
    setFrom((current) => current === tail ? current : tail)
  }, [reduced])

  useEffect(() => {
    const box = scrollRef.current
    const marker = restoreRef.current
    if (!box || marker == null) return
    restoreRef.current = null
    box.afterLayout(() => {
      marker()
      settled()
    })
  }, [from, pressure.cleanups])

  /** A page step finished restoring: run a jump to the newest messages it held back. */
  function settled() {
    expandingRef.current = false
    if (!wantLatest.current) return
    wantLatest.current = false
    latestNow.current()
  }

  /**
   * Ask the daemon for the page beyond the loaded range. Scrolling waits until it lands;
   * then the pane runs the same page step again over the longer rows.
   */
  function requestPage(kind: PageKind) {
    const live = sessionRef.current
    if (!history || pendingPage.current) return
    const liveBase = live.base ?? 0
    const at = kind === "older" || kind === "fill" ? { before: liveBase } : kind === "newer" ? { after: liveBase + live.messages.length } : { before: live.total }
    pendingPage.current = kind
    // A fill leaves scrolling alone: the reader may wheel or type while it is in flight.
    if (kind !== "fill") expandingRef.current = true
    const key = historyKeyRef.current
    history.fetch(live.id, at).then((landed) => landed, () => false).then((landed) => {
      if (pendingPage.current !== kind || historyKeyRef.current !== key) return
      pageLanded.current = landed
      setPageTick((n) => n + 1)
    })
  }

  useEffect(() => {
    const kind = pendingPage.current
    if (pageTick === 0) return
    noteScroll()
    if (!kind) return
    pendingPage.current = null
    if (kind !== "fill") expandingRef.current = false
    if (wantLatest.current) {
      // A jump asked for while this page was in flight wins over the page step.
      wantLatest.current = false
      if (kind !== "tail" || !pageLanded.current) {
        jumpLatest()
        return
      }
    }
    // A fill that failed or came back empty drops a wheel-up taken while it was in flight
    // (`expand()` unstuck the pane, its `requestPage("older")` was a no-op): the reader wheels
    // again, as after a failed older page.
    if (!pageLanded.current) return
    if (kind === "older") expand()
    else if (kind === "newer") newer()
    else if (kind === "fill") {
      // Still following: the rows mounted above the old ones, stay on the newest row.
      // A wheel-up while it was in flight left the tail: then it is the page that wheel asked for.
      if (stickRef.current) landAtBottom()
      // `expand()` already unstuck the pane for that wheel-up; run it again over the new rows.
      else expand()
    } else {
      // The tail replaced the range: land on its newest row, then follow. It is the daemon's
      // attach tail again, maybe short, with the same history key: the fill starts over.
      fillFloor.current = null
      followTail()
      landAtBottom()
    }
  }, [pageTick])

  /** Scroll to the newest row once the next layout has run; scrolling waits until then. */
  function landAtBottom() {
    const box = scrollRef.current
    if (!box) return
    expandingRef.current = true
    box.afterLayout(() => {
      box.scrollTo(box.scrollHeight)
      settled()
    })
  }

  // A replaced history (rewind, compaction, another session) starts at its newest row,
  // wherever the reader was.
  const shownKey = useRef(historyKey)
  useEffect(() => {
    if (shownKey.current === historyKey) return
    shownKey.current = historyKey
    landAtBottom()
  }, [historyKey])

  /**
   * The tail does not fill the viewport (the last turns carry heavy tool results, which the
   * daemon counts whole in its attach tail): fetch the older page while following, until the
   * transcript overflows, the tail budget stops mounting new rows, the history starts, or a
   * fetch brings nothing. Reads completed layout, so it runs after a frame or `afterLayout`.
   */
  function fillShortTail() {
    const box = scrollRef.current
    const live = sessionRef.current
    const liveBase = live.base ?? 0
    if (!history || !box || from !== 0 || liveBase <= 0 || pendingPage.current) return
    if (!stickRef.current || expandingRef.current || isDetached({ base: liveBase, total: live.total ?? liveBase + live.messages.length, messages: live.messages })) return
    const key = historyKeyRef.current
    const floor = fillFloor.current
    if (floor && floor.key === key && liveBase >= floor.base) return
    const view = box.viewport?.height ?? box.height
    if (view <= 0 || box.scrollHeight > view) return
    fillFloor.current = { key, base: liveBase }
    requestPage("fill")
  }
  const fillRef = useRef(fillShortTail)
  fillRef.current = fillShortTail
  // A resize changes the viewport, not the rows: check after each completed frame.
  // The cheap guards return at once unless every loaded row is mounted.
  useEffect(() => {
    const check = () => fillRef.current()
    renderer.on("frame", check)
    return () => { renderer.off("frame", check) }
  }, [renderer])
  // First mount, a page landing, new rows, a session switch or a replaced history.
  useEffect(() => {
    const box = scrollRef.current
    if (!box || !history || from !== 0 || base <= 0 || !stickRef.current) return
    box.afterLayout(() => fillRef.current())
  }, [rows, from, historyKey, following, detached, pageTick])

  function expand() {
    if (expandingRef.current || pagedForward.current) return
    if (from <= 0) {
      // The first loaded row: the rest of the history is on the daemon.
      if (base > 0) {
        stickRef.current = false
        setFollowing(false)
        requestPage("older")
      }
      return
    }
    // Crossing half the tail budget keeps the whole tail mounted on the first page back.
    const next = shiftWindow(rows, from, -1, budget.pageRows, budget.tailBytes)
    if (next >= from) return
    const box = scrollRef.current
    if (box) preserveAnchor(box)
    stickRef.current = false
    expandingRef.current = true
    setFollowing(false)
    setFrom(next)
  }

  /** Anchor on the first visible row, not its turn: a page inside one long turn moves the turn's top. */
  function preserveAnchor(box: ScrollBoxRenderable) {
    const visible = mountedRows(box).find((row) => row.y + row.height > box.viewport.y)
    if (visible) restoreRef.current = box.anchor(visible)
  }
  pressureCleanup.current = () => {
    const box = scrollRef.current
    // A page step whose anchor has not been restored yet: the rows' positions are from
    // before its layout, and a new anchor would replace the one keeping the reader's row.
    if (!box || stickRef.current || expandingRef.current || restoreRef.current) return
    const row = mountedRows(box).find((node) => node.y + node.height > box.viewport.y)
    const sourceIndex = row ? rowIndex(row) : -1
    if (sourceIndex < 0) return
    const next = rows.findIndex((row) => row.sourceIndex === sourceIndex)
    if (next >= 0) { preserveAnchor(box); setFrom(next) }
  }

  function newer() {
    const box = scrollRef.current
    if (!box || expandingRef.current) return
    if (end >= rows.length && isDetached(sessionRef.current)) {
      // The last loaded row while the newest part is not loaded: page it in first.
      requestPage("newer")
      return
    }
    const next = shiftWindow(rows, from, 1, budget.pageRows, budget.tailBytes)
    if (next <= from) {
      followTail()
      return
    }
    const nextSource = rows[next]?.sourceIndex ?? Number.POSITIVE_INFINITY
    const surviving = mountedRows(box).filter((row) => rowIndex(row) >= nextSource)
    const visible = surviving.find((row) => row.y + row.height > box.viewport.y)
    const anchor = visible ?? surviving[0]
    restoreRef.current = anchor ? box.anchor(anchor) : () => { box.scrollTo(box.scrollHeight) }
    pagedForward.current = true
    expandingRef.current = true
    setFrom(next)
  }

  function followTail() {
    if (isDetached(sessionRef.current)) {
      // The newest part is not loaded: replace the range with the tail, then follow it.
      requestPage("tail")
      return
    }
    stickRef.current = true
    pagedForward.current = false
    setFollowing(true)
    const tail = tailFrom(rows, budget.tailRows, budget.tailBytes)
    // Keep the newest part loaded from now on, before the next render reports the window.
    const live = sessionRef.current
    history?.view(live.id, { keepFrom: rows[tail]?.sourceIndex ?? (live.base ?? 0) + live.messages.length, keepTo: Infinity })
    if (tail !== from) setFrom(tail)
  }
  /** End, Ctrl+End, a send, or the `Latest` hint: show the newest messages and follow them. */
  function jumpLatest() {
    pagedForward.current = false
    const live = sessionRef.current
    // Detached: `followTail` asks for the tail page, which lands at the bottom and follows.
    if (isDetached(live)) {
      followTail()
      return
    }
    if (stickRef.current) return
    followTail()
    landAtBottom()
  }
  const latestNow = useRef(noop)
  latestNow.current = () => {
    if (expandingRef.current) wantLatest.current = true
    else jumpLatest()
  }
  // Stable: assigned once per render into Chat's refs, never a fresh prop.
  const jumpToLatest = useRef(() => latestNow.current()).current
  /** One viewport minus a row of context, then the wheel's paging step. */
  const pageNow = useRef((_direction: number) => {})
  pageNow.current = (direction: number) => {
    const box = scrollRef.current
    if (!box || expandingRef.current || direction === 0) return
    const view = box.viewport?.height ?? box.height
    box.scrollBy(Math.sign(direction) * Math.max(1, view - 1))
    // A programmatic scroll fires no mouse event: run the wheel's sync so pages still load.
    const way = direction < 0 ? "up" : "down"
    queueMicrotask(() => syncRef.current(way))
  }
  const pager = useRef<HistoryPager>({ page: (direction) => pageNow.current(direction) }).current
  /**
   * A tool card or reasoning block is about to open or close: keep its header where it is.
   * Opening stops following, so a pane stuck to the bottom does not push the header off.
   */
  const anchorCard = useRef((_node: Renderable | null, _opening: boolean) => {})
  // Set from a card toggle until its layout has run: the click's mouse-up reaches the
  // scrollbox first, at the old height, and must not read as a scroll back to the bottom.
  const cardToggle = useRef(false)
  anchorCard.current = (node, opening) => {
    const box = scrollRef.current
    if (!box) return
    cardToggle.current = true
    if (opening && stickRef.current) {
      stickRef.current = false
      box.stickyScroll = false
      setFollowing(false)
    }
    // A page step owns the anchor until it has restored the reader's row.
    const release = node && !expandingRef.current && !restoreRef.current ? box.anchor(node) : null
    if (release) restoreRef.current = release
    // The card re-renders after this handler: hold the anchor until a layout has its new height.
    const height = box.scrollHeight
    let frames = 0
    const done = () => {
      if (box.scrollHeight === height && ++frames < CARD_SETTLE_FRAMES) {
        box.afterLayout(done)
        return
      }
      cardToggle.current = false
      if (!release) return
      if (restoreRef.current === release) restoreRef.current = null
      release()
    }
    box.afterLayout(done)
  }
  // One object for the life of the pane: the context never changes, so no card re-renders for it.
  const cards = useRef<CardState>({
    open: new Map(),
    anchorBeforeExpand: (node, opening) => anchorCard.current(node, opening),
  }).current
  if (latestRef) latestRef.current = jumpToLatest
  if (pagerRef) pagerRef.current = pager
  useEffect(() => () => {
    if (latestRef && latestRef.current === jumpToLatest) latestRef.current = null
    if (pagerRef && pagerRef.current === pager) pagerRef.current = null
  }, [latestRef, pagerRef])

  function updateSticky() {
    const box = scrollRef.current
    const root = box?.getChildren()[0]
    if (!box || !root) return
    const top = box.scrollTop
    let next: ChatMessage | null = null
    for (const turn of root.getChildren()) {
      const index = turnIndex(turn)
      if (index < 0) continue
      const user = turn.getChildren().find((child) => String(child.id ?? "").startsWith("user-"))
      const y = turn.y - root.y
      const pos = y >= 0 && y < box.scrollHeight ? y : turn.y
      if (!user) {
        // The window starts inside this turn: its prompt is not mounted, so name it from history.
        // The prompt may not be loaded at all: then no band rather than a wrong one.
        if (pos > top) break
        const owner = messageAt(sessionRef.current, index)
        next = owner?.role === "user" ? owner : null
        continue
      }
      // Rows from the band's top to its first text row (its top padding), read from the layout.
      const text = bandTextOffset(user)
      if (pos + text < top) {
        // The band's text has scrolled out: this is the turn being read. The sticky row covers
        // what is left of the band, so no sliver of it shows under the sticky.
        next = messageAt(sessionRef.current, index)
        continue
      }
      // The band's own text is on screen: it labels itself. Above a band that starts lower, the
      // sticky row hides the top row, so the older prompt is named only while a row of its turn
      // other than the gap shows under it; otherwise it would name rows that are not shown.
      if (pos - top <= 1 + TURN_GAP) next = null
      break
    }
    // A short viewport keeps its rows for the transcript.
    const view = box.viewport?.height ?? box.height
    if (view < STICKY_MIN_VIEW) next = null
    setSticky((current) => (current?.content === next?.content && current?.role === next?.role && current?.attachments === next?.attachments ? current : next))
  }

  function syncScroll(direction?: string) {
    noteScroll()
    const box = scrollRef.current
    if (!box || expandingRef.current || cardToggle.current) return
    updateSticky()
    const view = box.viewport?.height ?? box.height
    const distance = box.scrollHeight - box.scrollTop - view
    if (direction === "up" && distance < 2 && box.scrollTop < 2) {
      // The content does not overflow: the top and the bottom are the same place, and a
      // wheel-up asks for older rows. An offset of 0 here is not the end of a forward page.
      pagedForward.current = false
      expand()
      return
    }
    if (distance < 2) {
      if ((end < rows.length || isDetached(sessionRef.current)) && !stickRef.current) { newer(); return }
      followTail()
      return
    }
    if (stickRef.current) {
      stickRef.current = false
      setFollowing(false)
    }
    if (pagedForward.current) {
      if (box.scrollTop >= 2) pagedForward.current = false
      return
    }
    if (box.scrollTop < 2) expand()
  }

  // Stable handlers: a fresh closure per render is a prop change OpenTUI must apply.
  const syncRef = useRef(syncScroll)
  syncRef.current = syncScroll
  // A wheel step carries its direction; a scrollbar release does not.
  const onScrollEvent = useRef((event?: { scroll?: { direction?: string } }) => {
    const direction = event?.scroll?.direction
    queueMicrotask(() => syncRef.current(direction))
  }).current

  const start = rows[from]?.sourceIndex ?? rows[tailFrom(rows, budget.tailRows, budget.tailBytes)]?.sourceIndex ?? base
  const stop = rows[end]?.sourceIndex ?? base + session.messages.length
  // The turn the first mounted row belongs to; its prompt may sit above the window.
  const head = owners[from] ?? start
  const mountedMessages = useMemo(() => session.messages.slice(start - base, stop - base), [session.messages, start, stop, base])
  // The live reply and pending calls belong below the newest message: hidden while it is not mounted.
  const mounted = { ...session, messages: mountedMessages,
    ...(end < rows.length || detached ? { streaming: null, stream_reasoning: "", pending_tool_calls: [] } : {}),
    ...(detached ? { working: false, waiting: false } : {}) }

  // Tell the link which messages the window needs, so trimming never drops them.
  useEffect(() => {
    if (!history) return
    const keep = keepRange(rows, from, end, base + session.messages.length, budget.pageRows, budget.tailBytes)
    history.view(session.id, stickRef.current && !detached ? { keepFrom: keep.keepFrom, keepTo: Infinity } : keep)
  }, [history, session.id, rows, from, end, base, following, detached, budget])
  useEffect(() => {
    if (!history) return
    const id = session.id
    return () => history.view(id, null)
  }, [history, session.id])

  const memory = useRef({ session, rows, from, end, start, stop, cleanups: pressure.cleanups })
  memory.current = { session, rows, from, end, start, stop, cleanups: pressure.cleanups }
  useEffect(() => {
    if (!memlogEnabled) return
    registerMemorySource(() => {
      const { session, rows, from, end, start, stop, cleanups } = memory.current
      let loadedContentBytes = 0
      for (const message of session.messages) loadedContentBytes += messageSize(message)
      return {
        base: session.base ?? 0,
        total: session.total ?? session.messages.length,
        detached: isDetached({ base: session.base ?? 0, total: session.total ?? session.messages.length, messages: session.messages }),
        loadedMessages: session.messages.length,
        mountedMessages: stop - start,
        mountedRows: Math.max(0, end - from),
        mountedTurns: countTurns(rows.slice(from, end)),
        loadedContentBytes,
        streaming: Boolean(session.streaming || session.stream_reasoning),
        cleanups,
      }
    })
    return () => registerMemorySource(null)
  }, [])
  useEffect(() => {
    const timer = setInterval(() => updateSticky(), 150)
    return () => clearInterval(timer)
  }, [])

  return (
    <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column">
      <box flexGrow={1} flexBasis={0} minHeight={0} onSizeChange={onPaneSize}>
        <scrollbox
          ref={scrollRef}
          flexGrow={1}
          stickyScroll={following}
          stickyStart="bottom"
          scrollY
          focusable={false}
          onMouseScroll={onScrollEvent}
          onMouseUp={onScrollEvent}
          scrollbarOptions={scrollbars(theme)}
        >
          <CardContext.Provider value={cards}>
            <Transcript
              sourceOffset={start}
              head={head}
              session={mounted}
              theme={theme}
              syntaxStyle={syntaxStyle}
            />
          </CardContext.Provider>
        </scrollbox>
        <SolidScrollBar source={scrollRef} theme={theme} />
        {sticky ? <StickyPrompt message={sticky} theme={theme} width={paneWidth} /> : null}
      </box>
      {following || onFollowing ? null : <LatestHint theme={theme} onPress={jumpToLatest} />}
    </box>
  )
}

/** Viewport rows below which the sticky prompt is hidden: the transcript needs them more. */
const STICKY_MIN_VIEW = 6
/** The transcript grid around the sticky row: its left padding, its right padding and the scrollbar. */
const STICKY_LEFT = 1
const STICKY_RIGHT = 2
/** The bar and the text's own padding inside the sticky row. */
const STICKY_CHROME = 1 + 1 + 1

/**
 * The prompt that owns the rows on screen, as one dim row laid over the transcript's top row.
 * It sits on the inline band's grid (same bar column and right edge) and takes no layout row,
 * so it also covers what is left of a band that is scrolling out.
 */
const StickyPrompt = memo(function StickyPrompt({ message, theme, width }: { message: ChatMessage; theme: Theme; width: number }) {
  const room = Math.max(1, width - STICKY_LEFT - STICKY_RIGHT - STICKY_CHROME)
  return (
    <box position="absolute" top={0} left={0} right={0} height={1} zIndex={2} paddingLeft={STICKY_LEFT} paddingRight={STICKY_RIGHT}>
      <box flexGrow={1} height={1} flexDirection="row" backgroundColor={theme.panel}>
        <box width={1} height={1} flexShrink={0} backgroundColor={theme.accent} />
        {/* The text sits in a padded box, as in the band: padding on a <text> is not drawn. */}
        <box flexGrow={1} height={1} paddingLeft={1}>
          <text wrapMode="none" fg={theme.dim}>{fitCells(stickyPreview(message.content, message.attachments), room)}</text>
        </box>
      </box>
    </box>
  )
})

const LATEST_HINT = " Latest \u2193 (end) "
/** The hint in the composer's status row, which has its own spacing. */
export const LATEST_LABEL = "Latest \u2193 (end)"

/** Layouts a card toggle waits for its new height before it lets go of the header. */
const CARD_SETTLE_FRAMES = 4

/** The clickable Latest label: dim, accent while the pointer is on it. */
const LatestLink = memo(function LatestLink({ theme, onPress, label }: { theme: Theme; onPress: () => void; label: string }) {
  const [hot, setHot] = useState(false)
  const handlers = useRef({ over: () => setHot(true), out: () => setHot(false) }).current
  return (
    <box height={1} flexShrink={0} onMouseOver={handlers.over} onMouseOut={handlers.out} onMouseDown={onPress}>
      <text height={1} wrapMode="none" fg={hot ? theme.accent : theme.dim}>{label}</text>
    </box>
  )
})

/**
 * A row of its own under the transcript while it is not following, right-aligned on the grid, for a
 * pane with no status row to put it in. It never paints over content; the viewport gives up its bottom row.
 */
const LatestHint = memo(function LatestHint({ theme, onPress }: { theme: Theme; onPress: () => void }) {
  return (
    <box height={1} flexShrink={0} flexDirection="row" justifyContent="flex-end" paddingRight={STICKY_RIGHT}>
      <LatestLink theme={theme} onPress={onPress} label={LATEST_HINT} />
    </box>
  )
})

const SPINNER = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
const SHELL_MARK = "\u2064"
const BASH_NUDGE_MARK = "\u2061"
const EXT_PROMPT_MARK = "\u2060\u2060"

type Turn = { at: number; user: ChatMessage | null; rest: { message: ChatMessage; at: number }[] }

/**
 * Group visible messages into turns. `at` is the index in the full session history.
 * A slice that starts inside a turn gives that turn `user: null` and `at = head`,
 * the history index of the turn's prompt, so the turn keeps its id while its head scrolls out.
 */
function groupTurns(messages: ChatMessage[], offset: number, head = offset): Turn[] {
  const turns: Turn[] = []
  messages.forEach((message, i) => {
    if (message.role === "system" || message.role === "tool") return
    const at = offset + i
    if (message.role === "user") {
      turns.push({ at, user: message, rest: [] })
      return
    }
    if (turns.length === 0) turns.push({ at: head, user: null, rest: [] })
    turns[turns.length - 1]!.rest.push({ message, at })
  })
  return turns
}

/** The loaded message at absolute history index `index`, or null when it is not loaded. */
function messageAt(session: SessionSnap, index: number): ChatMessage | null {
  return session.messages[index - (session.base ?? 0)] ?? null
}

/** Rows between turns (the transcript column's gap). */
const TURN_GAP = 1

/** Rows from a mounted user band's top to its first text row: the band's top padding. */
function bandTextOffset(band: Renderable): number {
  const first = (node: Renderable): Renderable | null => {
    if (node instanceof TextRenderable) return node
    for (const child of node.getChildren()) {
      const hit = first(child as Renderable)
      if (hit) return hit
    }
    return null
  }
  const text = first(band)
  return text ? Math.max(0, text.y - band.y) : 0
}

/** History index of a mounted turn box, or -1. */
function turnIndex(node: { id?: unknown }): number {
  const id = String(node.id ?? "")
  return id.startsWith("turn-") ? Number(id.slice("turn-".length)) : -1
}

/** History index of a mounted row box (`user-<at>` or `row-<at>`), or -1. */
function rowIndex(node: { id?: unknown }): number {
  const id = String(node.id ?? "")
  if (id.startsWith("row-")) return Number(id.slice("row-".length))
  if (id.startsWith("user-")) return Number(id.slice("user-".length))
  return -1
}

/** Mounted row boxes in screen order, across every turn box. */
function mountedRows(box: ScrollBoxRenderable): Renderable[] {
  const out: Renderable[] = []
  for (const turn of box.getChildren()[0]?.getChildren() ?? []) {
    if (turnIndex(turn) < 0) continue
    for (const child of turn.getChildren()) if (rowIndex(child) >= 0) out.push(child as Renderable)
  }
  return out
}

/**
 * Open tool cards and reasoning blocks in the chat transcript. A card moves from the live
 * reply into a history row, a new component, so the reader's choice is kept here.
 * `open` holds only opened ids, and ids that leave the mounted window are dropped.
 */
export type CardState = {
  open: Map<string, boolean>
  /** Called before a card opens or closes, with its header node. */
  anchorBeforeExpand: (node: Renderable | null, opening: boolean) => void
}

/** Outside a chat transcript (the room, tests) cards keep their own state. */
export const CardContext = createContext<CardState | null>(null)

export function toolCardId(callId: string): string {
  return `t:${callId}`
}

export function reasoningId(at: number): string {
  return `r:${at}`
}

/** Drop opened ids whose card is no longer mounted: the map stays bounded by the window. */
export function pruneCards(open: Map<string, boolean>, calls: ReadonlySet<string>, pending: readonly ToolCall[], from: number, nextAt: number): void {
  for (const id of open.keys()) {
    if (id.startsWith("t:")) {
      const call = id.slice(2)
      if (!calls.has(call) && !pending.some((row) => row.id === call)) open.delete(id)
    } else if (id.startsWith("r:")) {
      const at = Number(id.slice(2))
      if (!(at >= from && at <= nextAt)) open.delete(id)
    } else {
      open.delete(id)
    }
  }
}

export const EMPTY_SESSION_TITLE = "New session"

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/**
 * The composer's title for a session. A session the daemon has not named carries its uuid
 * as the name: before the first prompt it is a "new session", after it the 8-character id the
 * hub shows, never the 36-character uuid.
 */
export function sessionTitle(session: Pick<SessionSnap, "name" | "id" | "messages">): string {
  const name = session.name.trim()
  if (!name || !(UUID.test(name) || name === session.id)) return name
  const started = session.messages.some((message) => message.role === "user")
  return started ? name.slice(0, 8) : "new session"
}

/** "New session in <cwd>" on one row of `room` cells: the path loses its head. */
export function emptySessionLine(cwd: string, room: number): string {
  if (!cwd) return fitCells(EMPTY_SESSION_TITLE, room)
  const lead = `${EMPTY_SESSION_TITLE} in `
  const left = room - cellWidth(lead)
  if (left < 8) return fitCells(`${lead}${cwd}`, room)
  return `${lead}${fitCells(cwd, left, true)}`
}

// Root padding (4), the transcript's padding (2) and the scrollbar (1).
const EMPTY_SESSION_INSET = 7
export const EMPTY_SESSION_HINT = "Type a message and press Enter to start. /help shows every command and shortcut."

/** A session with no messages yet: say where it runs and how to start. */
const EmptySession = memo(function EmptySession({ cwd, theme }: { cwd: string; theme: Theme }) {
  const { width } = useTerminalSize()
  return (
    <box flexDirection="column">
      <text fg={theme.fg} height={1} wrapMode="none">{emptySessionLine(cwd, Math.max(1, width - EMPTY_SESSION_INSET))}</text>
      <text fg={theme.dim}>{EMPTY_SESSION_HINT}</text>
    </box>
  )
})

function Transcript({
  sourceOffset,
  head,
  session,
  theme,
  syntaxStyle,
}: {
  sourceOffset: number
  /** History index of the prompt that owns the first mounted row. */
  head: number
  session: SessionSnap
  theme: Theme
  syntaxStyle: SyntaxStyle
}) {
  // Same identity while the history is unchanged, so memoized turns skip the
  // re-render. Each needless turn re-render costs native memory in OpenTUI.
  const { results, used } = useMemo(() => {
    const results = new Map<string, ChatMessage>()
    const used = new Set<string>()
    for (const message of session.messages) {
      if (message.role === "tool" && message.tool_call_id) results.set(message.tool_call_id, message)
      if (message.role === "system" || message.role === "tool") continue
      for (const call of message.tool_calls ?? []) used.add(call.id)
    }
    return { results, used }
  }, [session.messages])
  const live = Boolean(session.streaming || session.stream_reasoning)
  const running = Boolean(session.working || session.waiting)
  const agents = useLiveAgents(session)
  const pending = session.pending_tool_calls.filter((call) => !used.has(call.id))
  const turns = groupTurns(session.messages, sourceOffset, head)
  const lastTurn = turns.length - 1
  const slots = useRef(new Map<number, number>())
  const rev = useRef(session.history_rev)
  if (rev.current !== session.history_rev) {
    rev.current = session.history_rev
    slots.current = new Map()
  }
  const cards = useContext(CardContext)
  // Cards the reader opened: a replaced history (rewind, compaction, another session) starts closed.
  const cardsKey = useRef(`${session.id}:${session.history_rev}`)
  if (cards && cardsKey.current !== `${session.id}:${session.history_rev}`) {
    cardsKey.current = `${session.id}:${session.history_rev}`
    cards.open.clear()
  }
  // The live reply becomes the message at this index.
  const nextAt = sourceOffset + session.messages.length
  if (cards && cards.open.size > 0) pruneCards(cards.open, used, pending, sourceOffset, nextAt)
  const ats = turns.map((turn) => turn.at)
  // A turn whose prompt was not loaded is named after its first row. When an older page
  // brings the prompt in, the same turn gets the prompt's index: keep its slot, so its
  // rows stay mounted under the reader.
  const firstAt = useRef<number | null>(null)
  let previous: ReadonlyMap<number, number> = slots.current
  const was = firstAt.current
  if (ats.length > 0 && was != null && was !== ats[0] && !ats.includes(was) && !previous.has(ats[0]!) && previous.has(was)) {
    const moved = new Map(previous)
    moved.set(ats[0]!, moved.get(was)!)
    moved.delete(was)
    previous = moved
  }
  firstAt.current = ats[0] ?? null
  slots.current = assignSlots(previous, ats)
  // A new session still holds the system prompt, so count turns, not messages. The whole
  // history must be loaded: a detached or paging window has nothing mounted yet.
  const base = session.base ?? 0
  const empty = turns.length === 0 && !live && pending.length === 0 && !running && base === 0
    && (session.total ?? session.messages.length) <= session.messages.length
  return (
    <box flexDirection="column" gap={1} paddingLeft={1} paddingRight={1}>
      {empty ? <EmptySession cwd={session.cwd} theme={theme} /> : null}
      {turns.map((turn, turnAt) => (
        <box key={slots.current.get(turn.at)} id={`turn-${turn.at}`} flexDirection="column" gap={1}>
          {turn.user ? (
            <box id={`user-${turn.at}`}>
              <HistoryTurn
                message={turn.user}
                theme={theme}
                syntaxStyle={syntaxStyle}
                results={results}
                live={false}
              />
            </box>
          ) : null}
          {turn.rest.map(({ message, at }) => (
            // Keyed and named by history index: a page inside a long turn keeps the surviving rows.
            <box key={at} id={`row-${at}`}>
              <HistoryTurn
                message={message}
                at={at}
                theme={theme}
                syntaxStyle={syntaxStyle}
                results={results}
                live={running && turnAt === lastTurn}
                agents={agents}
              />
            </box>
          ))}
        </box>
      ))}
      {live || pending.length > 0 ? (
        <AssistantCard theme={theme}>
          {session.stream_reasoning ? (
            <Reasoning text={session.stream_reasoning} theme={theme} syntaxStyle={syntaxStyle} defaultOpen streaming cardId={reasoningId(nextAt)} />
          ) : null}
          {session.streaming ? (
            <MarkdownBody content={session.streaming} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} streaming />
          ) : null}
          {pending.length > 0 ? (
            <box flexDirection="column" gap={0}>
              {pending.map((call) => (
                <ToolCard key={call.id} call={call} result={results.get(call.id)} theme={theme} syntaxStyle={syntaxStyle} live={running} />
              ))}
            </box>
          ) : null}
        </AssistantCard>
      ) : null}
    </box>
  )
}

const HistoryTurn = memo(function HistoryTurn({
  message,
  at = -1,
  theme,
  syntaxStyle,
  results,
  live,
  agents = NO_AGENTS,
}: {
  message: ChatMessage
  /** History index of the row; it never changes for a mounted row, which is keyed by it. */
  at?: number
  theme: Theme
  syntaxStyle: SyntaxStyle
  results: Map<string, ChatMessage>
  /** The owning turn is still running, so a call without a result may spin. */
  live: boolean
  /** Running sub-agent ids; a row re-renders only when one of its own cards changes state. */
  agents?: ReadonlySet<number>
}) {
  if (message.role === "user") {
    if (message.content.startsWith(BASH_NUDGE_MARK) || message.content.startsWith(EXT_PROMPT_MARK)) {
      const body = message.content.replace(BASH_NUDGE_MARK, "").replace(EXT_PROMPT_MARK, "")
      const summary = body.split("\n")[0] ?? ""
      return (
        <text fg={theme.dim} selectable>
          <span fg={theme.success}>✓ </span>
          {summary}
        </text>
      )
    }
    if (message.content.startsWith(SHELL_MARK)) {
      const body = message.content.slice(SHELL_MARK.length)
      const [head, ...rest] = body.split("\n")
      const cmd = (head ?? "").replace(/^\$\s?/, "")
      return (
        <box flexDirection="column">
          <text fg={theme.accent} selectable>
            {`$ ${cmd}`}
          </text>
          {rest.join("\n").trim() ? (
            <text fg={theme.dim} selectable>
              {clip(rest.join("\n"))}
            </text>
          ) : null}
        </box>
      )
    }
    return <UserBand message={message} theme={theme} />
  }
  return (
    <AssistantCard theme={theme}>
      {message.reasoning ? (
        <Reasoning text={message.reasoning} theme={theme} syntaxStyle={syntaxStyle} defaultOpen={false} cardId={at >= 0 ? reasoningId(at) : undefined} />
      ) : null}
      {message.content ? <MarkdownBody content={message.content} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} /> : null}
      {message.tool_calls && message.tool_calls.length > 0 ? (
        <box flexDirection="column" gap={0}>
          {message.tool_calls.map((call) => (
            <ToolCard
              key={call.id}
              call={call}
              result={results.get(call.id)}
              theme={theme}
              syntaxStyle={syntaxStyle}
              live={live}
              background={inBackground(results.get(call.id), agents)}
            />
          ))}
        </box>
      ) : null}
    </AssistantCard>
  )
}, (prev, next) => prev.message === next.message && prev.live === next.live && prev.theme === next.theme && prev.syntaxStyle === next.syntaxStyle &&
  (prev.message.tool_calls ?? []).every((call) => prev.results.get(call.id) === next.results.get(call.id) &&
    inBackground(prev.results.get(call.id), prev.agents ?? NO_AGENTS) === inBackground(next.results.get(call.id), next.agents ?? NO_AGENTS)))

function pasteFence(): RegExp {
  return /<<<pasted_text n=(\d+) path="[^"]*">>>([\s\S]*?)<<<end_pasted_text n=\d+>>>/g
}

/** A typed piece without the blank lines around it; indentation and inner spacing stay. */
export function typedText(text: string): string {
  return text.replace(/^(?:[ \t]*\n)+/, "").trimEnd()
}

export function collapsePastedText(content: string): string {
  return content.replace(pasteFence(), (_, n) => `[Pasted Text #${n}]`)
}

export type UserPiece = { kind: "text" | "mark"; text: string }

/** Split a user message so `[Pasted Text #n]` can be drawn as text. Markdown would hide those brackets. */
export function userPieces(content: string): UserPiece[] {
  const source = collapsePastedText(content)
  const pieces: UserPiece[] = []
  const pattern = /\[(?:Pasted Text|Image) #\d+\]/g
  let last = 0
  for (const match of source.matchAll(pattern)) {
    const at = match.index ?? 0
    if (at > last) pieces.push({ kind: "text", text: source.slice(last, at) })
    pieces.push({ kind: "mark", text: match[0] })
    last = at + match[0].length
  }
  if (last < source.length) pieces.push({ kind: "text", text: source.slice(last) })
  return pieces
}

/**
 * Sticky copy of a user message: its first non-blank line, with ` …` when more follows.
 * A message that holds only attachments is named after them (`Pasted Text #1`).
 */
export function stickyPreview(content: string, attachments: readonly Attachment[] = []): string {
  const lines = collapsePastedText(content).split("\n").filter((line) => line.trim() !== "")
  if (lines.length === 0) {
    return attachments.map((item) => item.label || `${item.kind === "pasted_text" ? "Pasted Text" : "Image"} #${item.marker_n}`).join(" · ")
  }
  const first = lines[0]!.trimEnd()
  return lines.length > 1 ? `${first} …` : first
}

export function UserBand({ message, theme }: { message: ChatMessage; theme: Theme }) {
  const ink = theme.accent
  const shown = message.content
  const attachments = message.attachments ?? []
  if (!shown && attachments.length > 0) {
    // Only a paste or an image: still a user turn, so the band holds the pile.
    return (
      <box flexDirection="row" backgroundColor={theme.panel}>
        <box width={1} backgroundColor={ink} />
        <box flexGrow={1} flexDirection="column" paddingLeft={1} paddingRight={1} backgroundColor={theme.panel}>
          <AttachmentPile attachments={attachments} theme={theme} />
        </box>
      </box>
    )
  }
  const pieces = userPieces(shown)
  return (
    <box flexDirection="column" gap={1}>
      {shown ? (
        <box flexDirection="row" backgroundColor={theme.panel}>
          <box width={1} backgroundColor={ink} />
          <box flexGrow={1} flexDirection="column" paddingLeft={1} paddingRight={1} paddingTop={1} paddingBottom={1} backgroundColor={theme.panel}>
            {pieces.map((piece, index) => piece.kind === "mark" ? (
              <text key={index} fg={ink}>{piece.text}</text>
            ) : piece.text.trim() ? (
              // Shown as typed: Markdown would hide `__init__` underscores and restyle `# notes`.
              <text key={index} fg={ink} selectable>{typedText(piece.text)}</text>
            ) : null)}
          </box>
        </box>
      ) : null}
      <AttachmentPile attachments={attachments} theme={theme} />
    </box>
  )
}

const DOTTED_RAIL = {
  topLeft: " ",
  topRight: " ",
  bottomLeft: " ",
  bottomRight: " ",
  horizontal: " ",
  vertical: "┊",
  topT: " ",
  bottomT: " ",
  leftT: " ",
  rightT: " ",
  cross: " ",
}

export function AssistantCard({ theme, children }: { theme: Theme; children: ReactNode }) {
  return (
    <box flexDirection="row">
      <box width={1} border={BORDER_LEFT} borderColor={theme.fg} customBorderChars={DOTTED_RAIL} />
      <box flexGrow={1} flexDirection="column" paddingLeft={1} gap={1}>
        {children}
      </box>
    </box>
  )
}

export function MarkdownBody({
  content,
  syntaxStyle,
  fg,
  bg,
  streaming,
}: {
  content: string
  syntaxStyle: SyntaxStyle
  fg: string
  bg?: string
  streaming?: boolean
}) {
  const live = Boolean(streaming)
  const streamingRef = useRef(live)
  streamingRef.current = live
  // One function for the life of this body. OpenTUI rebuilds a block when this
  // identity changes, which would throw away the in-place code widget.
  const renderNode = useRef((token: { type?: string; lang?: string }, context: RenderNodeContext) =>
    renderMarkdownNode(token, context, streamingRef.current),
  ).current
  const painted = useStreamPaint(content, live)
  // The highlighter worker starts on the first request and is released after a
  // quiet spell, never while a reply streams.
  useEffect(() => (live ? holdSyntax() : undefined), [live])
  useEffect(() => noteSyntaxUse(), [painted])
  // Before the frame paints: a live fence takes the settled frame's rows and columns.
  const body = useRef<MarkdownRenderable | null>(null)
  useLayoutEffect(() => {
    if (live && body.current) reserveCodeFrames(body.current)
  }, [painted, live])
  return (
    <markdown
      ref={body}
      content={painted}
      syntaxStyle={syntaxStyle}
      treeSitterClient={markdownHighlighter}
      fg={fg}
      bg={bg}
      conceal
      {...{ selectable: true }}
      streaming={streaming}
      internalBlockMode="top-level"
      renderNode={renderNode}
    />
  )
}

/** Paint a live reply a few times a second. A settled string is assigned whole. */
function useStreamPaint(text: string, streaming: boolean): string {
  const [shown, setShown] = useState(text)
  const state = useRef<StreamPaint>({ shown: text, paintedAt: Date.now() })
  const latest = useRef(text)
  latest.current = text
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => {
    const clear = () => {
      if (timer.current == null) return
      clearTimeout(timer.current)
      timer.current = null
    }
    if (!streaming) {
      clear()
      state.current = { shown: text, paintedAt: Date.now() }
      setShown(text)
      return
    }
    const decision = nextStreamPaint(state.current, text, Date.now(), true)
    if (decision.shown !== state.current.shown) {
      clear()
      state.current = decision
      setShown(decision.shown)
      return
    }
    if (text === state.current.shown || timer.current != null) return
    const wait = Math.max(0, STREAM_PAINT_MS - (Date.now() - state.current.paintedAt))
    timer.current = setTimeout(() => {
      timer.current = null
      const value = latest.current
      state.current = { shown: value, paintedAt: Date.now() }
      setShown(value)
    }, wait)
  }, [text, streaming])
  useEffect(() => () => {
    if (timer.current != null) clearTimeout(timer.current)
  }, [])
  return streaming ? shown : text
}

/** Columns a settled code frame adds on each side: its border and its padding. */
const CODE_FRAME_INSET = 2
/** Rows a settled code frame adds above and below its code: the border only. */
const CODE_FRAME_ROW = 1

/**
 * A streaming fence is the in-place code widget, without the frame (a new box per token
 * would reparse the fence). Give it the frame's footprint as margins, so settling swaps
 * glyphs and nothing moves: the block's own margin (one row after any earlier block) and the
 * border above, the border below, border and padding at the sides. OpenTUI resets the
 * margins on in-place updates: this runs after every paint, before the frame is drawn.
 */
function reserveCodeFrames(markdown: Renderable) {
  const blocks = (markdown as unknown as { _blockStates?: Array<{ token?: { type?: string }; renderable?: Renderable; marginTop?: number }> })._blockStates
  for (const child of markdown.getChildren()) {
    if (!(child instanceof CodeRenderable)) continue
    const state = blocks?.find((block) => block.renderable === child)
    const fence = state?.token ? state.token.type === "code" : child.filetype !== "markdown"
    if (!fence) continue
    const top = (state?.marginTop ?? 0) + CODE_FRAME_ROW
    if (child.marginTop !== top) child.marginTop = top
    if (child.marginBottom !== CODE_FRAME_ROW) child.marginBottom = CODE_FRAME_ROW
    if (reserved.has(child)) continue
    reserved.add(child)
    child.width = "auto"
    child.marginLeft = CODE_FRAME_INSET
    child.marginRight = CODE_FRAME_INSET
  }
}
const reserved = new WeakSet<Renderable>()

/** Frame settled code fences; every other block keeps its default widget. */
function renderMarkdownNode(token: { type?: string; lang?: string }, context: RenderNodeContext, streaming: boolean) {
  // A new box around the fence is a different widget, so OpenTUI destroys and
  // reparses the whole fence on every token. The default code widget updates in place.
  if (token.type === "code" && streaming) return null
  if (token.type === "code") {
    const code = context.defaultRender()
    if (!code) return null
    const codeBg = context.syntaxStyle.getStyle("markup.raw")?.bg
    if (code instanceof CodeRenderable) {
      code.conceal = false
      code.drawUnstyledText = true
      code.wrapMode = "word"
      if (codeBg) code.bg = codeBg
    }
    code.marginTop = 0
    code.marginBottom = 0
    // marginTop 0 is a number, so the block's own margin wins: one row after an earlier block,
    // none at the top of a reply. Unset, it reads NaN and the frame was glued to the block above.
    // The border and the title separate the code, so no padding rows inside it.
    const frame = new BoxRenderable(code.ctx, {
      flexDirection: "column", width: "100%", minWidth: 0, flexShrink: 0,
      backgroundColor: codeBg,
      border: true, borderStyle: "single", borderColor: context.syntaxStyle.getStyle("conceal")?.fg ?? "#888888",
      titleColor: context.syntaxStyle.getStyle("default")?.fg,
      title: token.lang ? ` ${token.lang} ` : undefined,
      marginTop: 0,
      paddingLeft: 1, paddingRight: 1,
    })
    frame.add(code)
    return frame
  }
  // Lists keep OpenTUI's marker cell (`- ` / `1. `): the same gutter the streaming text has,
  // so settling a list changes glyphs, not columns.
  return null
}

/** Rows of reasoning text shown while it streams, under the "…" row when there is more. */
export const REASONING_TAIL_ROWS = 4
/** Only this much of the end of the reasoning is looked at: the cost is bounded, not the text. */
const REASONING_TAIL_CHARS = 4096

function cells(text: string): number {
  return typeof Bun !== "undefined" ? Bun.stringWidth(text) : text.length
}

const GRAPHEMES = new Intl.Segmenter(undefined, { granularity: "grapheme" })
const TAB_STOP = 4

/** Tabs to spaces, to the next 4-cell stop. */
function expandTabs(line: string): string {
  if (!line.includes("\t")) return line
  let out = ""
  let col = 0
  for (const { segment } of GRAPHEMES.segment(line)) {
    if (segment === "\t") {
      const pad = TAB_STOP - (col % TAB_STOP)
      out += " ".repeat(pad)
      col += pad
    } else {
      out += segment
      col += cells(segment)
    }
  }
  return out
}

/** Word-wrap one line to `width` cells; a word longer than the width is cut on grapheme edges. Whitespace-only rows are dropped. */
function wrapVisual(line: string, width: number, out: string[]) {
  const push = (row: string) => { const t = row.trimEnd(); if (t.trim()) out.push(t) }
  let row = ""
  let used = 0
  for (const word of expandTabs(line).split(/(?<= )/)) {
    const w = cells(word)
    if (used + cells(word.trimEnd()) <= width) { row += word; used += w; continue }
    push(row)
    row = ""
    used = 0
    let rest = word
    while (cells(rest.trimEnd()) > width) {
      let cut = 0
      let taken = 0
      for (const { segment } of GRAPHEMES.segment(rest)) {
        const cw = cells(segment)
        if (taken + cw > width) break
        taken += cw
        cut += segment.length
      }
      if (cut === 0) cut = GRAPHEMES.segment(rest)[Symbol.iterator]().next().value!.segment.length
      push(rest.slice(0, cut))
      rest = rest.slice(cut)
    }
    row = rest
    used = cells(rest)
  }
  push(row)
}

/** The newest `rows` wrapped lines of the reasoning, and whether older text was left out. */
export function reasoningTail(text: string, width: number, rows = REASONING_TAIL_ROWS): { lines: string[]; more: boolean } {
  const cut = text.length > REASONING_TAIL_CHARS
  const logical = (cut ? text.slice(-REASONING_TAIL_CHARS) : text).split("\n")
  const visual: string[] = []
  for (let i = logical.length - 1; i >= 0 && visual.length <= rows; i--) {
    const line = logical[i]!.trimEnd()
    if (!line.trim()) continue
    const wrapped: string[] = []
    wrapVisual(line, Math.max(1, width), wrapped)
    for (let j = wrapped.length - 1; j >= 0; j--) visual.push(wrapped[j]!)
  }
  return { lines: visual.slice(0, rows).reverse(), more: cut || visual.length > rows }
}

export function Reasoning({
  text,
  theme,
  syntaxStyle,
  defaultOpen,
  streaming,
  cardId,
}: {
  text: string
  theme: Theme
  syntaxStyle: SyntaxStyle
  defaultOpen: boolean
  streaming?: boolean
  /** Key in the transcript's open-card map; the reader's choice survives the move to history. */
  cardId?: string
}) {
  const cards = useContext(CardContext)
  const [open, setOpen] = useState(() => defaultOpen || (cardId != null && cards?.open.get(cardId) === true))
  useEffect(() => {
    if (defaultOpen) setOpen(true)
  }, [defaultOpen])
  const header = useRef<BoxRenderable | null>(null)
  const state = useRef({ open, cardId })
  state.current = { open, cardId }
  // A card that lived on after its stream ended (same instance) collapses, unless the reader opened it meanwhile.
  const touched = useRef(false)
  const wasStreaming = useRef(!!streaming)
  useEffect(() => {
    if (streaming) touched.current = false
    else if (wasStreaming.current && !touched.current) setOpen(false)
    wasStreaming.current = !!streaming
  }, [streaming])
  // Stable: a fresh closure per render is a prop change OpenTUI must apply.
  const toggle = useRef(() => {
    const { open: was, cardId: id } = state.current
    const next = !was
    touched.current = true
    if (cards && id != null) {
      if (next) cards.open.set(id, true)
      else cards.open.delete(id)
    }
    cards?.anchorBeforeExpand(header.current, next)
    setOpen(next)
  }).current
  return (
    <box flexDirection="column">
      <box ref={header} onMouseDown={toggle}>
        <text fg={theme.dim}>{`${open ? "▾" : "▸"} reasoning`}</text>
      </box>
      {open ? (
        <box border={BORDER_LEFT} borderColor={theme.dim} paddingLeft={1}>
          {streaming ? <ReasoningTail text={text} theme={theme} /> : <MarkdownBody content={text} syntaxStyle={syntaxStyle} fg={theme.dim} bg={theme.bg} />}
        </box>
      ) : null}
    </box>
  )
}

/** Streaming reasoning: a dim "…" when older text is hidden, then the newest wrapped lines. */
function ReasoningTail({ text, theme }: { text: string; theme: Theme }) {
  const { width: columns } = useTerminalDimensions()
  // The box's laid-out width; the terminal's until known, so a narrow column wraps right.
  const [measured, setMeasured] = useState(0)
  const onSize = useRef(function (this: Renderable) {
    const next = this.width
    if (next > 0) setMeasured((current) => current === next ? current : next)
  }).current
  const width = measured > 0 ? measured : columns - 8
  const { lines, more } = useMemo(() => reasoningTail(text, width), [text, width])
  return (
    <box flexDirection="column" minWidth={0} onSizeChange={onSize}>
      {more ? <text fg={theme.dim}>…</text> : null}
      {lines.map((line, i) => <text key={i} fg={theme.dim} wrapMode="none">{line}</text>)}
    </box>
  )
}

export function AttachmentPile({ attachments, theme }: {attachments: Attachment[]; theme: Theme}) {
  if (!attachments.length) return null
  return <box flexDirection="row" flexWrap="wrap" columnGap={1} rowGap={0} minWidth={0}>
    {attachments.map((attachment, index) => <box key={`${attachment.kind}-${attachment.marker_n}-${index}`} maxWidth="100%" border borderStyle="rounded" borderColor={theme.dim} paddingLeft={1} paddingRight={1}>
      <text fg={theme.dim}>{previewLine(attachment.label || `${attachment.kind === "pasted_text" ? "Pasted Text" : "Image"} #${attachment.marker_n}`, 40)}</text>
    </box>)}
  </box>
}

/** Left of the toggle in a card header: border, padding, the mark and its space, gaps. */
const CARD_HEADER_CHROME = 2 + 2 + 2 + 2 + 2
const INTERRUPTED = "interrupted"
const INTERRUPTED_MARK = "\u2013"
const BACKGROUND = "running in background"
const BACKGROUND_MARK = "\u25cc"

/**
 * The sub-agent a background `task` call started (or queued), read from its immediate result:
 * "started background sub-agent #3 (explore) ...". Null for any other call.
 */
export function backgroundAgentId(result: ChatMessage | undefined): number | null {
  const match = result?.content.match(/^(?:started|queued) background sub-agent #(\d+)/)
  return match ? Number(match[1]) : null
}

/** The call's background sub-agent is still running (or queued), from the live ids. */
function inBackground(result: ChatMessage | undefined, live: ReadonlySet<number>): boolean {
  if (live.size === 0) return false
  const id = backgroundAgentId(result)
  return id != null && live.has(id)
}

const NO_AGENTS: ReadonlySet<number> = new Set()

/**
 * Ids of the session's sub-agents that are running or queued. Keyed by a string, so the set
 * keeps its identity while only their live text or step count changes.
 */
function useLiveAgents(session: SessionSnap): ReadonlySet<number> {
  const ids: number[] = []
  for (const row of session.subagents) if (row.status === "running" && typeof row.id === "number") ids.push(row.id)
  for (const row of session.pending_subagents) if (typeof row.id === "number") ids.push(row.id)
  const key = ids.join(",")
  return useMemo(() => key ? new Set(key.split(",").map(Number)) : NO_AGENTS, [key])
}
/** Terminal columns outside a transcript card: pane padding, the rail and its gap. */
const CARD_SEED_CHROME = 5

/** The argument hint a card header fits beside its name at this card width. */
function headerHint(args: string, name: string, aside: string, width: number): string {
  const room = width - CARD_HEADER_CHROME - name.length - (aside ? aside.length + 2 : 0)
  const source = hintSource(args)
  return fitHint(source.text, room, source.path)
}

export function ToolCard({
  call,
  result,
  theme,
  syntaxStyle,
  digest: given,
  failed = false,
  live = true,
  background = false,
}: {
  call: ToolCall
  result?: ChatMessage
  theme: Theme
  syntaxStyle: SyntaxStyle
  /** A readable body for the payload; the room sets it for its own tools. */
  digest?: string | null
  /** The result reported failure; the room sets it from the result's `ok`. */
  failed?: boolean
  /** A call without a result spins only while its turn runs; otherwise it is marked interrupted. */
  live?: boolean
  /** The call started a background sub-agent that is still at work: not done yet. */
  background?: boolean
}) {
  const cards = useContext(CardContext)
  const renderer = useRenderer()
  const [open, setOpen] = useState(() => cards?.open.get(toolCardId(call.id)) === true)
  const [hot, setHot] = useState(false)
  const running = Boolean(result) && background && !failed
  const done = Boolean(result) && !running
  const interrupted = !result && !live
  const aside = interrupted ? INTERRUPTED : running ? BACKGROUND : ""
  const name = call.function.name
  // Card width, seeded with the transcript's chrome and corrected by layout. A ref, not
  // state: a width change renders again only when the fitted hint changes.
  const width = useRef(Math.max(0, renderer.width - CARD_SEED_CHROME))
  const [, redraw] = useState(0)
  const header = useRef<BoxRenderable | null>(null)
  const state = useRef({ open, id: call.id, args: call.function.arguments, name, aside })
  state.current = { open, id: call.id, args: call.function.arguments, name, aside }
  // Stable handlers: a fresh closure per render is a prop change OpenTUI must apply.
  const handlers = useRef({
    over: () => setHot(true),
    out: () => setHot(false),
    toggle: () => {
      const { open: was, id } = state.current
      const next = !was
      if (cards) {
        if (next) cards.open.set(toolCardId(id), true)
        else cards.open.delete(toolCardId(id))
      }
      cards?.anchorBeforeExpand(header.current, next)
      setOpen(next)
    },
    size: function (this: Renderable) {
      const next = this.width
      if (next <= 0 || next === width.current) return
      const { args, name, aside } = state.current
      const before = headerHint(args, name, aside, width.current)
      width.current = next
      if (headerHint(args, name, aside, next) !== before) redraw((n) => n + 1)
    },
  }).current
  const hint = headerHint(call.function.arguments, name, aside, width.current)
  const digest = given ?? planDigest(call.function.arguments)
  const image = result ? showImagePath(result.content) : null
  return (
    <box border borderStyle="rounded" borderColor={hot ? theme.accent : theme.dim} flexDirection="column" onSizeChange={handlers.size}>
      <box
        ref={header}
        flexDirection="row"
        justifyContent="space-between"
        paddingLeft={1}
        paddingRight={1}
        onMouseOver={handlers.over}
        onMouseOut={handlers.out}
        onMouseDown={handlers.toggle}
      >
        <text height={1} flexShrink={1} minWidth={0} wrapMode="none">
          {done || interrupted || running ? (
            <span fg={done ? (failed ? theme.error : theme.accent) : theme.dim}>{`${done ? (failed ? "✗" : "✓") : running ? BACKGROUND_MARK : INTERRUPTED_MARK} `}</span>
          ) : (
            <Spinner color={theme.info} />
          )}
          <span fg={theme.fg}>{name}</span>
          {hint ? <span fg={theme.dim}>{`  ${hint}`}</span> : null}
          {aside ? <span fg={theme.dim}>{`  ${aside}`}</span> : null}
        </text>
        <text flexShrink={0} fg={theme.dim}>{open ? "▾" : "▸"}</text>
      </box>
      {open ? (
        <box border={BORDER_TOP} borderColor={theme.dim} paddingLeft={1} paddingRight={1} flexDirection="column">
          {digest ? (
            <MarkdownBody content={digest} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} />
          ) : (
            <>
              <text fg={theme.dim}>payload</text>
              <text fg={theme.fg} selectable>
                {payloadBody(call.function.arguments)}
              </text>
            </>
          )}
          {image ? <AttachmentPile attachments={[{kind:"image", marker_n:0, label:"Image attachment", rel_path:image}]} theme={theme} /> : null}
          {result?.content ? (
            <>
              <text fg={theme.dim}>result</text>
              <text fg={theme.fg} selectable>
                {capResult(result.content)}
              </text>
            </>
          ) : null}
        </box>
      ) : null}
    </box>
  )
}

/** The spinning mark of a running call. Its 80 ms timer lives only while it is drawn. */
function Spinner({ color }: { color: string }) {
  const [tick, setTick] = useState(0)
  useEffect(() => {
    const timer = setInterval(() => setTick((value) => value + 1), 80)
    return () => clearInterval(timer)
  }, [])
  return <span fg={color}>{`${SPINNER[tick % SPINNER.length] ?? "⠋"} `}</span>
}

/** Most queued follow-up rows shown at once; the rest are counted in the header. */
export const STEER_ROWS = 3
/** Transcript rows the queue never takes. */
export const TRANSCRIPT_MIN = 3
// Before the composer is measured: the chat's padding (2), the smallest composer (6) and the
// queue's titled rule (1), plus the transcript's minimum.
const STEER_RESERVE = 9 + TRANSCRIPT_MIN
// Root padding (4), the transcript grid's insets (1 left, 2 right for the scrollbar) and the
// queue's own padding (1); the title also keeps clear of the rule's ends.
const STEER_INSET = 8
const STEER_TITLE_INSET = 13

/**
 * Queue rows that fit: 0 to STEER_ROWS. `space` is the height the transcript and the queue
 * share, as laid out; the queue's rule and the transcript's minimum come out of it first.
 * Before the first layout the terminal height and the smallest composer stand in.
 */
export function steerRows(terminalHeight: number, space?: number): number {
  const free = space == null ? terminalHeight - STEER_RESERVE : space - 1 - TRANSCRIPT_MIN
  return Math.max(0, Math.min(STEER_ROWS, free))
}

/** One queued follow-up on one line: its first line, cut with an ellipsis, then the attachment count. */
export function steerLine(text: string, attachments: number, room: number): string {
  const lines = collapsePastedText(text).replace(/\n+$/, "").split("\n")
  const first = lines.find((line) => line.trim() !== "") ?? ""
  const count = attachments > 0 ? ` · ${attachments} attachment${attachments === 1 ? "" : "s"}` : ""
  const head = lines.filter((line) => line.trim() !== "").length > 1 ? `${first} …` : first
  return `${fitCells(head, Math.max(1, room - cellWidth(count)))}${count}`
}

const STEER_FOCUSED_DROP = [4, 2, 1, 3, 5] as const
// The explanation goes before the keys: a key that works is worth more than the prose.
const STEER_IDLE_DROP = [1, 3, 2] as const

/**
 * The queue header in `room` cells. It names the queue and its size, counts rows that do not
 * fit, says when items go out, and lists the keys of the current state. Key hints drop whole,
 * Esc last; then the label shortens. The `+N more` count is never cut.
 */
export function steerHeader(count: number, hidden: number, focused: boolean, room: number): string {
  const more = hidden > 0 ? `+${hidden} more` : ""
  const heads = [
    `queued follow-ups · ${count}${more ? ` · ${more}` : ""}`,
    `queued · ${count}${more ? ` · ${more}` : ""}`,
    more || `queued · ${count}`,
  ]
  for (const head of heads) {
    const segments = focused
      ? [head, "Select (↑↓)", "Edit (enter)", "Remove (del)", "Clear all (ctrl+x)", "Back (esc)"]
      : [head, "sent at the next step", "Select (↑)", "Clear all (ctrl+x)"]
    const text = fitSegments(segments, focused ? STEER_FOCUSED_DROP : STEER_IDLE_DROP, room)
    if (cellWidth(text) <= room) return text
  }
  return ""
}

/**
 * The laid-out height the transcript and the queue share. The queue sizes itself from it; the
 * handler is stable, so the box that reports it never re-renders for it.
 */
export type ChromeSize = {
  subscribe: (listener: () => void) => () => void
  space: () => number | null
  onSize: (this: Renderable) => void
}

export function chromeSize(): ChromeSize {
  const listeners = new Set<() => void>()
  let height = 0
  return {
    subscribe: (listener) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
    space: () => height > 0 ? height : null,
    onSize: function (this: Renderable) {
      if (this.height === height) return
      height = this.height
      for (const listener of listeners) listener()
    },
  }
}

// For a queue drawn outside a chat: never measured, so the terminal height stands in.
const UNMEASURED = chromeSize()

type SteersProps = { session: SessionSnap; theme: Theme; selected: number; focused: boolean; size?: ChromeSize }

export function Steers(props: SteersProps) {
  // The list (and its size listeners) mounts only while something is queued.
  return props.session.pending_steer.length === 0 ? null : <SteerList {...props} />
}

function SteerList({ session, theme, selected, focused, size = UNMEASURED }: SteersProps) {
  const { width, height } = useTerminalSize()
  const space = useSyncExternalStore(size.subscribe, size.space)
  const count = session.pending_steer.length
  const rows = steerRows(height, space ?? undefined)
  // Keep the highlighted row in view; otherwise show the oldest.
  const pick = focused ? Math.max(0, Math.min(count - 1, selected)) : 0
  const start = Math.max(0, Math.min(count - rows, pick - rows + 1))
  const room = Math.max(1, width - STEER_INSET)
  const titleRoom = Math.max(1, width - STEER_TITLE_INSET)
  const header = steerHeader(count, Math.max(0, count - rows), focused, titleRoom)
  // On the transcript's grid: its left padding, and its right padding plus the scrollbar.
  return (
    <box flexShrink={0} paddingLeft={1} paddingRight={2}>
    <box
      border={BORDER_TOP}
      borderColor={theme.dim}
      title={header ? ` ${header} ` : undefined}
      titleColor={focused ? theme.accent : theme.dim}
      paddingLeft={1}
      flexDirection="column"
      flexShrink={0}
    >
      {session.pending_steer.slice(start, start + rows).map((text, offset) => {
        const index = start + offset
        const on = focused && index === selected
        return (
          <text key={`${index}-${text.slice(0, 12)}`} height={1} wrapMode="none" fg={on ? theme.accent : theme.dim}>
            {`${on ? "●" : "○"} ${steerLine(text, session.pending_steer_attachments[index]?.length ?? 0, room - 2)}`}
          </text>
        )
      })}
    </box>
    </box>
  )
}

/**
 * The open approval's key handler. session.tsx owns approval keys (it stops them before
 * the composer and any screen under the card) and hands the scroll and button keys here.
 * Only one approval card is mounted at a time.
 */
export const approvalKeys: { current: ((name: string, shift: boolean) => void) | null } = { current: null }

type ApprovalButton = { label: string; key: "y" | "a" | "n" }

const TOOL_BUTTONS: readonly ApprovalButton[] = [{ label: "Approve (y)", key: "y" }, { label: "Deny (n/esc)", key: "n" }]
const PLAN_BUTTONS: readonly ApprovalButton[] = [
  { label: "Approve (y)", key: "y" },
  { label: "Approve & compact (a)", key: "a" },
  { label: "Chat more (n/esc)", key: "n" },
]
const APPROVAL_HINT = ["←→ choose", "enter confirm", "↑↓ pgup/pgdn scroll"] as const
const APPROVAL_HINT_ARMED_DROP = [2, 0] as const
const APPROVAL_HINT_IDLE = ["←→ choose", "↑↓ pgup/pgdn scroll"] as const
const APPROVAL_HINT_IDLE_DROP = [1] as const

export function Approval({
  session,
  theme,
  send,
}: {
  session: SessionSnap
  theme: Theme
  send: (request: unknown) => void
}) {
  const call = session.pending_tool_calls[session.tool_idx]
  const name = call?.function.name ?? "tool"
  const plan = name === "plan_ready" || name === "mission_ready"
  const args = call?.function.arguments ?? ""
  const { height, width } = useTerminalSize()
  const detail = useMemo(() => plan ? planDigest(args) ?? approvalDetail(args) : approvalDetail(args), [plan, args])
  const buttons = plan ? PLAN_BUTTONS : TOOL_BUTTONS
  // The highlight starts on Deny and Enter commits only after the user has moved it.
  // A new call starts over, so a highlight never carries to a call it was not chosen for.
  const identity = `${session.id}:${call?.id ?? session.tool_idx}`
  const [choice, setChoice] = useState<{ identity: string; at: number; moved: boolean }>({ identity, at: buttons.length - 1, moved: false })
  const current = choice.identity === identity ? choice : { identity, at: buttons.length - 1, moved: false }
  // Keys that land before the next render count from the highlight they already moved.
  const choiceRef = useRef(current)
  if (choiceRef.current.identity !== identity) choiceRef.current = current
  const scroll = useRef<ScrollBoxRenderable | null>(null)
  const keyRef = useRef<(key: string, shift: boolean) => void>(noop)
  keyRef.current = (key: string, shift: boolean) => {
    const box = scroll.current
    if (key === "up") box?.scrollBy(-1)
    else if (key === "down") box?.scrollBy(1)
    else if (key === "pageup") box?.scrollBy(-1, "viewport")
    else if (key === "pagedown") box?.scrollBy(1, "viewport")
    else if (key === "home") box?.scrollTo(0)
    else if (key === "end") box?.scrollTo(box.scrollHeight)
    else if (key === "left" || key === "right" || key === "tab") {
      const step = key === "left" || key === "tab" && shift ? -1 : 1
      const from = choiceRef.current
      const next = { identity, at: (from.at + step + buttons.length) % buttons.length, moved: true }
      choiceRef.current = next
      setChoice(next)
    } else if ((key === "return" || key === "enter") && choiceRef.current.moved) {
      send(approvalRequest(session, buttons[choiceRef.current.at]!.key))
    }
  }
  useEffect(() => {
    const handle = (key: string, shift: boolean) => keyRef.current(key, shift)
    approvalKeys.current = handle
    return () => { if (approvalKeys.current === handle) approvalKeys.current = null }
  }, [])
  // Root padding 4, border 2, padding 2; each button adds its own 2 cells of padding.
  const used = buttons.reduce((sum, button) => sum + [...button.label].length + 2, 0)
  const hintRoom = Math.max(0, width - 8 - used - 1)
  const hint = current.moved
    ? fitSegments(APPROVAL_HINT, APPROVAL_HINT_ARMED_DROP, hintRoom)
    : fitSegments(APPROVAL_HINT_IDLE, APPROVAL_HINT_IDLE_DROP, hintRoom)
  const stacked = width < 65 && plan
  return (
    <box border borderStyle="rounded" borderColor={theme.warn} paddingLeft={1} paddingRight={1} flexDirection="column" flexShrink={0} height={Math.min(12, Math.max(6, height - 11))}>
      <scrollbox ref={scroll} flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={scrollbars(theme)}>
        <text fg={theme.warn}>{name}</text>
        {!plan && call ? <text fg={theme.fg}>{toolHint(call.function.arguments)}</text> : null}
        {session.approval_reason ? <text fg={theme.dim}>{session.approval_reason}</text> : null}
        {detail ? <text fg={theme.fg} selectable>{detail}</text> : null}
      </scrollbox>
      <box flexDirection={stacked ? "column" : "row"} flexShrink={0}>
        {buttons.map((button, index) => (
          <Choice key={button.key} label={button.label} theme={theme} selected={index === current.at} onPress={() => send(approvalRequest(session, button.key))} />
        ))}
        {!stacked && [...hint].length <= hintRoom && hint ? <text flexShrink={1} wrapMode="none" fg={theme.dim}>{` ${hint}`}</text> : null}
      </box>
    </box>
  )
}

/**
 * A tool payload for a person to read: one `key: value` line per argument, string values
 * unescaped (a multi-line value starts under its key, indented two cells). Anything that is
 * not a JSON object shows pretty JSON, or the raw text when it does not parse.
 */
export function approvalDetail(args: string): string {
  let parsed: unknown
  try { parsed = JSON.parse(args) } catch { return args }
  if (parsed == null || typeof parsed !== "object" || Array.isArray(parsed)) return JSON.stringify(parsed, null, 2)
  const lines: string[] = []
  for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
    const text = typeof value === "string" ? value : JSON.stringify(value, null, 2) ?? String(value)
    if (!text.includes("\n")) lines.push(`${key}: ${text}`)
    else lines.push(`${key}:`, ...text.split("\n").map((line) => `  ${line}`))
  }
  return lines.join("\n")
}

export function approvalRequest(session: SessionSnap, key: string): unknown {
  const call = session.pending_tool_calls[session.tool_idx]
  return call?.function.name === "plan_ready" || call?.function.name === "mission_ready"
    ? { PlanDecision: { decision: key === "y" ? "approve" : key === "a" ? "compact" : "deny" } }
    : { ApproveTool: { approve: key === "y", call_id: call?.id ?? null } }
}

function RewindOverlay({
  rewind,
  theme,
  send,
}: {
  rewind: { entries: string[]; selected: number }
  theme: Theme
  send: (request: unknown) => void
}) {
  const { width } = useTerminalSize()
  const count = rewind.entries.length
  const selected = count === 0 ? 0 : Math.min(rewind.selected, count - 1)
  const [start, setStart] = useState(0)
  useEffect(() => {
    setStart((current) => paletteWindow(current, selected, count, REWIND_VISIBLE))
  }, [selected, count])
  // The selection the daemon will have once the steps already sent land.
  const expected = useRef<number | null>(null)
  useEffect(() => {
    if (expected.current === selected) expected.current = null
  }, [selected])
  const latest = useRef({ count, selected })
  latest.current = { count, selected }
  // The wheel moves the window only; the highlight and the daemon stay put.
  const onWheel = useCallback((event: { scroll?: { direction?: string } }) => {
    const step = event.scroll?.direction === "down" ? 1 : event.scroll?.direction === "up" ? -1 : 0
    if (!step) return
    const max = Math.max(0, latest.current.count - REWIND_VISIBLE)
    setStart((current) => Math.max(0, Math.min(max, current + step)))
  }, [])
  const pickRef = useRef<(absolute: number) => void>(noop)
  pickRef.current = (absolute: number) => {
    const base = expected.current ?? selected
    const steps = absolute - base
    if (steps === 0) {
      // A click on the highlighted row rewinds to it, like Enter.
      if (expected.current == null) send({ SendKey: { code: "Enter", mods: 0 } })
      return
    }
    const code = steps > 0 ? "Down" : "Up"
    for (let i = 0; i < Math.abs(steps); i++) send({ SendKey: { code, mods: 0 } })
    expected.current = absolute
  }
  const first = Math.max(0, Math.min(start, count - REWIND_VISIBLE))
  // Sized to its entries: a short history draws no empty rows.
  const shownRows = Math.max(1, Math.min(count, REWIND_VISIBLE))
  const slots = Array.from({ length: shownRows }, (_, index) => {
    const absolute = first + index
    return absolute < count ? rewind.entries[absolute] : null
  })
  // Root padding 2+2, border 2, padding 2.
  const room = Math.max(8, width - 8)
  // A dim turn number before each row, so two entries with the same text are told apart.
  const digits = String(Math.max(1, count)).length
  const title = count > REWIND_VISIBLE ? ` edit a previous message · newest last ${selected + 1}/${count} ` : " edit a previous message · newest last "
  return (
    <box
      height={shownRows + 3}
      flexShrink={0}
      border
      borderStyle="rounded"
      borderColor={theme.accent}
      title={title}
      titleColor={theme.accent}
      flexDirection="column"
      paddingLeft={1}
      paddingRight={1}
      onMouseScroll={onWheel}
    >
      <box flexGrow={1} flexDirection="column">
        {slots.map((entry, index) => {
          if (entry == null) return <box key={`empty-${index}`} height={1} />
          const absolute = first + index
          const on = absolute === selected
          return (
            <box
              key={`${absolute}-${entry.slice(0, 12)}`}
              height={1}
              flexShrink={0}
              backgroundColor={on ? theme.selBg : theme.bg}
              onMouseDown={() => pickRef.current(absolute)}
            >
              <text wrapMode="none">
                <span fg={on ? theme.selFg : theme.dim}>{`#${absolute + 1}`.padEnd(digits + 2)}</span>
                <span fg={on ? theme.selFg : theme.fg}>{previewLine(entry, Math.max(1, room - digits - 2 - (absolute === count - 1 ? REWIND_LATEST.length : 0)))}</span>
                {absolute === count - 1 ? <span fg={on ? theme.selFg : theme.dim}>{REWIND_LATEST}</span> : null}
              </text>
            </box>
          )
        })}
      </box>
      <text wrapMode="none" fg={theme.dim}>{fitSegments(REWIND_HINT, REWIND_HINT_DROP, room)}</text>
    </box>
  )
}

const REWIND_VISIBLE = 7
const REWIND_HINT = ["Select (↑↓)", "Page (pgup/pgdn)", "First/last (home/end)", "Rewind (enter)", "Cancel (esc)"] as const
const REWIND_LATEST = " · latest"
/** Indices of REWIND_HINT in the order they give way on narrow terminals; Esc stays. */
const REWIND_HINT_DROP = [2, 1, 0, 3] as const

/**
 * Join hint segments with " · ", dropping them in `dropOrder` until the row fits `room`.
 * Segments are dropped whole, never cut mid-word.
 */
export function fitSegments(segments: readonly string[], dropOrder: readonly number[], room: number): string {
  const kept = segments.map(() => true)
  const join = () => segments.filter((_, index) => kept[index]).join(" · ")
  for (const index of dropOrder) {
    if ([...join()].length <= room) break
    kept[index] = false
  }
  return join()
}

function previewLine(text: string, max: number): string {
  const flat = text.replace(/[\n\t\r]/g, " ")
  const chars = [...flat]
  if (chars.length <= max) return flat
  return `${chars.slice(0, Math.max(0, max - 1)).join("")}…`
}

/** Terminal cells `text` takes (wide glyphs count two). */
export function cellWidth(text: string): number {
  return Bun.stringWidth(text)
}

/**
 * `text` on one line in at most `room` cells, with an ellipsis as the last (or, for `head`,
 * the first) visible cell when it is cut. Titles lose their tail, model ids their head.
 */
export function fitCells(text: string, room: number, head = false): string {
  const flat = text.replace(/[\n\t\r]/g, " ")
  if (cellWidth(flat) <= room) return flat
  if (room <= 0) return ""
  const chars = [...flat]
  const out: string[] = []
  let used = 1
  for (let i = 0; i < chars.length; i++) {
    const char = chars[head ? chars.length - 1 - i : i]!
    const w = cellWidth(char)
    if (used + w > room) break
    out.push(char)
    used += w
  }
  return head ? `…${out.reverse().join("")}` : `${out.join("")}…`
}

/** A tip that fits `room` cells, cut at a word boundary with an ellipsis when it does not. */
export function fitTip(tip: string, room: number): string {
  if (cellWidth(tip) <= room) return tip
  if (room <= 1) return room === 1 ? "…" : ""
  const cut = fitCells(tip, room).slice(0, -1)
  const space = cut.lastIndexOf(" ")
  // A cut that ends a word keeps it. A single long word is cut where it is; otherwise
  // stop at the last whole word.
  const whole = /^\s/.test(tip.slice(cut.length))
  const kept = whole || space <= 0 ? cut : cut.slice(0, space)
  return `${kept.replace(/[\s,.;:]+$/, "")}…`
}

function attachmentLabel(attachment: { kind?: string | null; marker_n: number; label?: string | null }): string {
  return attachment.label || `${attachment.kind === "pasted_text" ? "Pasted Text" : "Image"} #${attachment.marker_n}`
}

// A chip is its label and the × button, each with one cell of padding on both sides.
const CHIP_CHROME = 5
const CHIP_LABEL_MAX = 24
const CHIP_LABEL_MIN = 8

/**
 * Staged attachment chips on one row of `room` cells: labels fitted with an ellipsis, as many
 * as fit, and a `+N more` chip for the rest, so the count is always on screen.
 */
export function chipLayout(labels: readonly string[], room: number): { labels: string[]; more: number } {
  const out: string[] = []
  let used = 0
  for (let i = 0; i < labels.length; i++) {
    const gap = i > 0 ? 1 : 0
    const rest = labels.length - i - 1
    const reserve = rest > 0 ? cellWidth(`+${rest} more`) + 3 : 0
    const space = room - used - gap - reserve - CHIP_CHROME
    const full = fitCells(labels[i]!, CHIP_LABEL_MAX)
    if (cellWidth(full) <= space) {
      out.push(full)
      used += gap + cellWidth(full) + CHIP_CHROME
      continue
    }
    // The first chip always shows, shortened as far as it must be; later ones keep a minimum.
    if (space >= CHIP_LABEL_MIN || (i === 0 && space >= 2)) out.push(fitCells(labels[i]!, space))
    break
  }
  return { labels: out, more: labels.length - out.length }
}

export type HeaderParts ={ version: string; update: string; mode: string; model: string }

function headerLeft(parts: HeaderParts): string {
  return `Koma${parts.version ? ` ${parts.version}` : ""}${parts.update} | ${parts.mode}`
}

/**
 * The composer's Koma / mode / model row on one line in `room` cells, with a one-cell gap.
 * Shortened by priority: the update notice becomes `↑0.5.0`, the model id loses its provider
 * prefix and date suffix, the version goes, the model loses its head down to 12 cells, then
 * to nothing, then the update notice goes and the mode label is cut last.
 */
/** A model label without its provider prefix and date suffix: `claude-sonnet-4-5 · high`. */
export function shortModel(label: string): string {
  return label.replace(/^[^\s/]+\//, "").replace(/[-@]\d{8}(?=\s|$)/, "")
}

/** Cells kept free on each side of the Latest hint in the status row. */
const LATEST_GAP = 2
/** The status row keeps at least this much room for its own parts before it shows the hint. */
const LATEST_MIN_HEADER = 20

/**
 * Whether the status row has the Latest hint, and the room left for its own parts (`fitHeader`
 * shortens the model first). Below the minimum the hint is left out: End still jumps.
 */
export function latestSlot(scrolledBack: boolean, room: number): { room: number } | null {
  if (!scrolledBack) return null
  const rest = room - cellWidth(LATEST_LABEL) - 2 * LATEST_GAP
  return rest >= LATEST_MIN_HEADER ? { room: rest } : null
}

/** The hint's column in the status row: centred, then moved off the mode and the model if they reach it. */
export function latestColumn(parts: HeaderParts, room: number): number {
  const hint = cellWidth(LATEST_LABEL)
  const left = cellWidth(headerLeft(parts))
  const right = parts.model ? cellWidth(parts.model) : 0
  const centred = Math.floor((room - hint) / 2)
  return Math.max(left + LATEST_GAP, Math.min(centred, room - right - LATEST_GAP - hint))
}

export function fitHeader(version: string, latest: string | null | undefined, mode: string, model: string, room: number): HeaderParts {
  const parts: HeaderParts = { version, update: latest ? ` (new ${latest} update)` : "", mode, model }
  const left = () => cellWidth(headerLeft(parts))
  const fits = () => left() + (parts.model ? 1 + cellWidth(parts.model) : 0) <= room
  if (fits()) return parts
  if (latest) parts.update = ` ↑${latest}`
  if (fits()) return parts
  const short = shortModel(model)
  parts.model = short
  if (fits()) return parts
  parts.version = ""
  if (fits()) return parts
  const squeeze = (min: number) => {
    const space = room - left() - 1
    parts.model = space >= min ? fitCells(short, space, true) : parts.model
  }
  squeeze(12)
  if (fits()) return parts
  squeeze(4)
  if (!fits()) parts.model = ""
  if (fits()) return parts
  parts.update = ""
  if (fits()) return parts
  parts.mode = fitCells(mode, Math.max(0, room - cellWidth("Koma | ")))
  return parts
}

/**
 * The usage readout in `room` cells. Parts drop by priority: the cache count first, then
 * the token counts, then the cost; the context share goes last.
 */
export function fitReadout(parts: { context: string; input: string; cache: string; output: string; cost: string }, room: number): string {
  const cost = parts.cost ? ` ${parts.cost}` : ""
  const tries = [
    `${parts.context} ${parts.input}${parts.cache} ${parts.output}${cost}`,
    `${parts.context} ${parts.input} ${parts.output}${cost}`,
    `${parts.context}${cost}`,
    parts.context,
  ]
  return tries.find((text) => cellWidth(text) <= room) ?? ""
}

function Palette({
  snap,
  theme,
  onPick,
}: {
  snap: Snapshot
  theme: Theme
  /**
   * Move the daemon selection to this daemon `palette_sel`, or with `activate`, pick the
   * highlighted row (Enter). Keep its identity.
   */
  onPick: (target: number, activate: boolean) => void
}) {
  const suggestions = commandSuggestions(snap.global.command_palette, snap.global.palette_sel)
  const commands = suggestions.rows
  const files = snap.global.file_palette ?? []
  const command = commands.length > 0
  const rows = command
    ? commands.map((row) => ({ label: row.name, detail: row.desc }))
    : files.map((row) => ({ label: row, detail: "" }))
  const selected = rows.length === 0 ? 0 : command ? suggestions.selected : Math.min(snap.global.palette_sel, rows.length - 1)
  return (
    <SuggestPopup
      rows={rows}
      selected={selected}
      title={command ? " commands " : " files "}
      theme={theme}
      paths={!command}
      onPress={(absolute) => onPick(command ? commands[absolute]!.sourceIndex : absolute, absolute === selected)}
    />
  )
}

/**
 * The `/` and `@` popup: a window of one-line rows over a list, the highlight kept in view.
 * On short terminals it shows fewer rows, down to its content, so it never squeezes the
 * view above it below three rows. The chat and the secure room both draw through it.
 */
export function SuggestPopup({
  rows,
  selected,
  title,
  theme,
  paths = false,
  onPress,
}: {
  rows: { label: string; detail: string }[]
  selected: number
  title: string
  theme: Theme
  /** Labels are file paths: they lose their head, not their tail, when cut. */
  paths?: boolean
  onPress: (absolute: number) => void | Promise<void>
}) {
  const { width: columns, height: lines } = useTerminalSize()
  // Sized to its matches, capped by the terminal height, so it never draws empty rows
  // and the view above keeps at least three rows.
  const visible = paletteWindowRows(lines, rows.length)
  const signature = rows.map((row) => row.label).join("\n")
  const signatureRef = useRef(signature)
  const [start, setStart] = useState(0)
  useEffect(() => {
    const listChanged = signatureRef.current !== signature
    signatureRef.current = signature
    setStart((current) => paletteWindow(listChanged ? 0 : current, selected, rows.length, visible))
  }, [selected, rows.length, signature, visible])
  const latest = useRef({ length: rows.length, visible })
  latest.current = { length: rows.length, visible }
  // The wheel moves the window only; it never moves the highlight or picks a row.
  const onWheel = useCallback((event: { scroll?: { direction?: string } }) => {
    const step = event.scroll?.direction === "down" ? 1 : event.scroll?.direction === "up" ? -1 : 0
    if (!step) return
    const max = Math.max(0, latest.current.length - latest.current.visible)
    setStart((current) => Math.max(0, Math.min(max, current + step)))
  }, [])
  const boxRef = useRef<BoxRenderable | null>(null)
  const [measured, setMeasured] = useState<number | null>(null)
  const onSize = useCallback(() => {
    const next = boxRef.current?.width ?? 0
    if (next > 0) setMeasured((current) => current === next ? current : next)
  }, [])
  if (rows.length === 0) return null
  const first = Math.max(0, Math.min(start, rows.length - visible))
  // Border 2 and the row's own padding 2; seeded from the root's content width.
  const room = Math.max(1, (measured ?? columns - 4) - 4)
  const shown = Array.from({ length: visible }, (_, index) => rows[first + index] ?? null)
  // One description column for the window: labels pad to the widest, capped at a share of the row.
  const column = labelColumn(shown.map((row) => row?.label ?? ""), room)
  const name = title.trim()
  const framed = rows.length > visible ? ` ${name} ${selected + 1}/${rows.length} ` : title
  return (
    <box
      ref={boxRef}
      height={visible + 2}
      flexShrink={0}
      border
      borderStyle="rounded"
      borderColor={theme.dim}
      flexDirection="column"
      title={framed}
      titleColor={theme.dim}
      onSizeChange={onSize}
      onMouseScroll={onWheel}
    >
      {shown.map((row, index) => {
        const absolute = first + index
        if (!row) return <box key={`empty-${index}`} height={1} flexShrink={0} />
        return (
          <Choice
            key={`${row.label}-${absolute}`}
            label={row.label}
            detail={row.detail}
            theme={theme}
            width={room}
            labelWidth={column}
            path={paths}
            selected={absolute === selected}
            onPress={() => onPress(absolute)}
          />
        )
      })}
    </box>
  )
}

function Composer({
  snap,
  session,
  theme,
  pressure,
  cleaning = false,
  focused,
  compact = false,
  interaction,
  send: sendRequest,
  sendTracked,
  flushRef,
  onFlushError,
  roomOn = false,
  latestRef,
  pagerRef,
  scrolledBack = false,
}: {
  snap: Snapshot
  session: SessionSnap
  theme: Theme
  pressure: Pressure
  cleaning?: boolean
  focused: boolean
  compact?: boolean
  interaction?: ReactNode
  send: (request: unknown) => void
  sendTracked: (request: unknown) => Promise<string>
  flushRef: { current: () => Promise<boolean> }
  onFlushError: (text: string) => void
  roomOn?: boolean | string
  /** Jumps the transcript to its newest messages (HistoryPane fills it). */
  latestRef?: { current: (() => void) | null }
  /** Pages the transcript (HistoryPane fills it). */
  pagerRef?: { current: HistoryPager | null }
  /** The transcript is scrolled back: the status row shows the Latest hint between mode and model. */
  scrolledBack?: boolean
}) {
  const { height, width } = useTerminalSize()
  // The live session for queued key tasks, which run after the render that queued them.
  const liveSession = useRef(session)
  liveSession.current = session
  const renderer = useRenderer()
  const area = useRef<TextareaRenderable | null>(null)
  const lastSent = useRef(snap.global.input)
  const lastCursor = useRef(snap.global.cursor)
  const focusRef = useRef(focused)
  focusRef.current = focused
  const applying = useRef(false)
  const pendingPaste = useRef<{ base: string; toast: string; done: () => void } | null>(null)
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const flushToken = useRef(0)
  // ReplaceInput requests whose snapshot echo has not come back yet, oldest first.
  // A snapshot input that matches one is our own echo, never a remote edit.
  const unechoed = useRef<SentDraft[]>([])
  const sendSeq = useRef(0)
  // The last ReplaceInput sent before the newest key or edit request. The daemon
  // handles requests in order, so once that request's result shows up, echoes of
  // drafts up to here have arrived or never will.
  const keyBarrier = useRef(0)
  // The newest local draft, kept outside the textarea so unmount can still flush it.
  const localText = useRef(snap.global.input)
  const localCursor = useRef(snap.global.cursor)
  const globalRef = useRef(snap.global)
  globalRef.current = snap.global
  const mounted = useRef(false)
  const [lines, setLines] = useState(Math.max(1, snap.global.input.split("\n").length))
  const [draft, setDraft] = useState(snap.global.input)
  const [wrapped, setWrapped] = useState(1)
  // The chips row and the queue's rule sit above the composer; a tall draft gives up their
  // rows so the transcript keeps its minimum.
  const stacked = (snap.global.pending_attachments.length > 0 ? 1 : 0) + (session.pending_steer.length > 0 ? 1 : 0)
  const innerCap = session.awaiting_approval || compact ? 1 : Math.max(1, Math.floor(height / 2) - 2 - stacked)
  // Soft-wrapped rows count too, or the textarea scrolls inside a box that never grows.
  const boxHeight = Math.min(innerCap, Math.max(1, lines, wrapped)) + 2
  const capRef = useRef(innerCap)
  capRef.current = innerCap
  // Draft rows hidden above and below the box (a tall draft scrolls inside it).
  const [above, setAbove] = useState(0)
  const [below, setBelow] = useState(0)
  useEffect(() => {
    const count = Math.max(1, area.current?.virtualLineCount ?? 1)
    setWrapped((current) => current === count ? current : count)
  }, [draft, width])
  const paletteOpen = commandSuggestions(snap.global.command_palette, snap.global.palette_sel).rows.length > 0 || (snap.global.file_palette?.length ?? 0) > 0
  // Esc closes the / or @ popup on the client only. It stays closed for this trigger
  // word, and comes back once the word changes.
  const token = triggerToken(draft)
  const [dismissed, setDismissed] = useState<string | null>(null)
  const paletteVisible = paletteOpen && dismissed !== token
  useEffect(() => {
    if (dismissed !== null && (dismissed !== token || !paletteOpen)) setDismissed(null)
  }, [token, paletteOpen])
  // The daemon selection after every palette step already sent. Steps are relative,
  // so the next ones count from here, not from a snapshot that has not caught up.
  const expectedSel = useRef<number | null>(null)
  const paletteSignature = useMemo(
    () => `${snap.global.command_palette.map((row) => row.name).join("\n")}\u0000${(snap.global.file_palette ?? []).join("\n")}`,
    [snap.global.command_palette, snap.global.file_palette],
  )
  useEffect(() => {
    if (expectedSel.current === snap.global.palette_sel) expectedSel.current = null
  }, [snap.global.palette_sel])
  useEffect(() => { expectedSel.current = null }, [paletteSignature])
  // Prompt recall: the daemon walks earlier prompts while this is set.
  const recalling = useRef(false)
  // The draft recall started from. The daemon stashes it and gives it back past the newest
  // prompt; editing a recalled prompt makes that stash unreachable, so it moves to `orphan`.
  const recallStash = useRef("")
  // The daemon replaced the draft (a remote change, never our own echo) since recall
  // started. Up with no history replaces nothing, so the draft on screen is still the
  // draft and nothing is stashed out of reach.
  const recallAway = useRef(false)
  // A draft lost that way, restored once by Up on the next empty composer.
  const orphan = useRef<string | null>(null)
  // The draft a double Esc cleared, restored once by Up on the empty composer.
  const cleared = useRef<string | null>(null)
  // The text the last Ctrl+U, Ctrl+K, or Ctrl+W removed, for Ctrl+Y.
  const killed = useRef("")
  // Enter went to the daemon; the empty draft it sends back is not an undoable clear.
  const submitted = useRef(false)
  const escClear = useRef<string | null>(null)
  const lastEsc = useRef(0)
  const lastSnapInput = useRef(snap.global.input)
  // A queued follow-up armed for removal by Delete, waiting for Enter.
  const armedSteer = useRef<number | null>(null)
  const tips = useTips()
  const [notice, setNotice] = useState<string | null>(null)
  const noticeTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const showNotice = useCallback((text: string | null, ms = 0) => {
    if (noticeTimer.current) clearTimeout(noticeTimer.current)
    noticeTimer.current = null
    setNotice(text)
    if (text && ms > 0) noticeTimer.current = setTimeout(() => { noticeTimer.current = null; setNotice(null) }, ms)
  }, [])
  const steerFocus = snap.global.pending_steer_focus
  const steerCount = session.pending_steer.length
  useEffect(() => {
    if (armedSteer.current === null) return
    armedSteer.current = null
    showNotice(null)
  }, [steerFocus, steerCount, snap.global.pending_steer_sel])
  const keyQueue = useRef(Promise.resolve())
  useKeyboard((key) => {
    if (key.eventType === "release" || key.defaultPrevented || !focused) return
    const name = key.name
    if (name !== "escape") {
      // Any other key disarms a pending double Esc, as it does in the daemon.
      if (lastEsc.current) {
        lastEsc.current = 0
        if (armedSteer.current === null) showNotice(null)
      }
      escClear.current = null
    }
    // Shift+Tab is the mode cycle (Auto → Normal → Plan → SDLC). The textarea
    // does not own it, and it must fire even when no slash palette is open.
    if (name === "tab" && key.shift) {
      key.preventDefault()
      keyQueue.current = keyQueue.current.then(async () => {
        if (await flush() && focusRef.current) send({ SendKey: { code: "BackTab", mods: 0 } })
      })
      return
    }
    const text = area.current?.plainText ?? localText.current
    if (snap.global.pending_steer_focus) {
      key.preventDefault()
      if (armedSteer.current !== null) {
        const armed = armedSteer.current
        armedSteer.current = null
        showNotice(null)
        if (name === "return" || name === "enter" || name === "kpenter") {
          // Delete removes the highlighted follow-up in the daemon. Only the armed row.
          if (armed === snap.global.pending_steer_sel) {
            keyQueue.current = keyQueue.current.then(async () => { if (await flush()) send({ SendKey: { code: "Delete", mods: 0 } }) })
          }
          return
        }
        if (name === "escape") return
      }
      // Backspace never deletes a queued follow-up. Delete arms it, Enter confirms.
      if (name === "backspace") return
      if (name === "delete") {
        armedSteer.current = snap.global.pending_steer_sel
        showNotice(STEER_REMOVE_NOTICE)
        return
      }
      if (!ctrlKeyActs(key, text, snap.global.pending_attachments.length, canBackground(session))) return
      const wire = forwardKey(key)
      keyQueue.current = keyQueue.current.then(async () => { if (wire && await flush()) send({ SendKey: wire }) })
      return
    }
    const plain = !key.ctrl && !key.meta && !key.shift
    if (!paletteOpen && session.pending_steer.length > 0 && name === "up" && plain && area.current && area.current.visualCursor.visualRow <= 0) {
      // Up on the top row enters the queued follow-ups before prompt recall.
      key.preventDefault()
      keyQueue.current = keyQueue.current.then(async () => { if (await flush()) send({ SendKey: { code: "Up", mods: 0 } }) })
      return
    }
    if (key.ctrl && ["b", "e", "p", "r", "v", "x"].includes(name) || key.meta && name === "e") {
      // Ctrl+E stays line-end while the draft has text.
      if (!ctrlKeyActs(key, text, snap.global.pending_attachments.length, canBackground(session))) return
      key.preventDefault()
      keyQueue.current = keyQueue.current.then(async () => {
        const request = { SendKey: { code: { Char: name }, mods: key.ctrl ? 2 : 4 } }
        if (key.ctrl && name === "v") await daemonEdit(request)
        else if (await flush() && focusRef.current) {
          // Ctrl+R resends and starts a turn; the daemon ignores it while one runs.
          if (key.ctrl && name === "r" && !liveSession.current.waiting) latestRef?.current?.()
          send(request)
        }
      })
      return
    }
    if (key.ctrl && !key.meta && !key.shift && (name === "u" || name === "k" || name === "w")) {
      // The textarea does the cut; keep what it removed for Ctrl+Y.
      const before = area.current?.plainText
      if (before) queueMicrotask(() => {
        const cut = cutText(before, area.current)
        if (cut) killed.current = cut
      })
      return
    }
    if (key.ctrl && !key.meta && !key.shift && name === "y") {
      // Ctrl+Y puts the last cut back at the caret.
      key.preventDefault()
      const current = area.current
      if (!current || !killed.current) return
      if (current.hasSelection()) current.deleteSelection()
      current.insertText(killed.current)
      return
    }
    if (name === "escape") {
      key.preventDefault()
      // Esc closes an open popup and does nothing else.
      if (paletteVisible) {
        setDismissed(token)
        lastEsc.current = 0
        return
      }
      // Esc stops a running turn. It must not wait behind a paste or a slow draft flush,
      // and a failed flush must not swallow it. The draft keeps syncing on its own timer.
      if (session.working || session.waiting || session.streaming != null) {
        send({ SendKey: { code: "Esc", mods: 0 } })
        return
      }
      const now = Date.now()
      const second = lastEsc.current > 0 && now - lastEsc.current <= DOUBLE_ESC_MS
      lastEsc.current = second ? 0 : now
      if (text !== "") {
        if (second) {
          escClear.current = text
          showNotice(null)
        } else {
          showNotice(ESC_CLEAR_NOTICE, DOUBLE_ESC_MS)
        }
      }
      keyQueue.current = keyQueue.current.then(async () => {
        const ok = await flush()
        if (!ok) return
        send({ SendKey: { code: "Esc", mods: 0 } })
      })
      return
    }
    if (paletteVisible) {
      // PgUp/PgDn move one window of the popup, which is shorter on short terminals.
      const move = paletteMoveFor(name, paletteRows(height))
      if (move === null && name !== "tab") return
      key.preventDefault()
      if (name === "tab") stepPalette(0, "Tab")
      else stepPalette(move!)
      return
    }
    if (paletteOpen && name === "tab") {
      // Tab brings a dismissed popup back.
      key.preventDefault()
      setDismissed(null)
      return
    }
    if (!key.meta && (name === "pageup" || name === "pagedown") && !key.ctrl) {
      // The transcript scrolls from the keyboard wherever the wheel scrolls it.
      key.preventDefault()
      pagerRef?.current?.page(name === "pageup" ? -1 : 1)
      return
    }
    if (name === "end" && !key.meta && !key.shift && (key.ctrl || text === "")) {
      // End on an empty draft, or Ctrl+End anywhere, returns to the newest message.
      // End with a draft stays the textarea's line end.
      key.preventDefault()
      latestRef?.current?.()
      return
    }
    if (!plain || paletteOpen || (name !== "up" && name !== "down")) return
    const current = area.current
    if (!current) return
    if (name === "up" && text === "" && (cleared.current !== null || orphan.current !== null)) {
      // Up right after a double Esc brings the cleared draft back once; otherwise a draft
      // an edited recall left behind in the daemon's stash.
      key.preventDefault()
      const restored = cleared.current ?? orphan.current ?? ""
      if (cleared.current !== null) cleared.current = null
      else orphan.current = null
      current.setText(restored)
      current.cursorOffset = current.editBuffer.measureText(restored)
      schedule()
      return
    }
    // Recall works at the composer's edges: Up on the top visual row of any draft starts
    // it (the daemon stashes the draft); Down on the bottom row walks forward only while
    // recalling, and past the newest prompt the daemon gives the stashed draft back.
    const row = current.visualCursor.visualRow
    const edge = name === "up" ? row <= 0 : row >= Math.max(1, current.virtualLineCount) - 1
    if (!edge) return
    if (name === "down" && !recalling.current) return
    if (name === "up" && !recalling.current) {
      if (session.pending_steer.length > 0) return
      recalling.current = true
      recallStash.current = text
      recallAway.current = false
    }
    key.preventDefault()
    const code = name === "up" ? "Up" : "Down"
    keyQueue.current = keyQueue.current.then(async () => { if (await flush() && focusRef.current) send({ SendKey: { code, mods: 0 } }) })
  })

  /** Send the palette steps for one move, counted from the selection the daemon will have. */
  function stepPalette(move: PaletteMove, then?: "Tab" | "Enter", beforeThen?: () => void) {
    keyQueue.current = keyQueue.current.then(async () => {
      if (!await flush() || !focusRef.current) return
      const global = globalRef.current
      const base = expectedSel.current ?? global.palette_sel
      const target = paletteTarget(global.command_palette, global.file_palette?.length ?? 0, base, move)
      const delta = target - base
      for (let i = 0; i < Math.abs(delta); i++) send({ SendKey: { code: delta < 0 ? "Up" : "Down", mods: 0 } })
      if (delta !== 0) expectedSel.current = target
      if (then) {
        expectedSel.current = null
        beforeThen?.()
        send({ SendKey: { code: then, mods: 0 } })
      }
    })
  }

  const pickRef = useRef<(target: number, activate: boolean) => void>(noop)
  pickRef.current = (target: number, activate: boolean) => {
    if (!focused) return
    keyQueue.current = keyQueue.current.then(async () => {
      if (!await flush() || !focusRef.current) return
      const base = expectedSel.current ?? globalRef.current.palette_sel
      const delta = target - base
      if (delta === 0 && activate) {
        // A click on the highlighted row picks it, like Enter on the popup.
        expectedSel.current = null
        send({ SendKey: { code: "Enter", mods: 0 } })
        return
      }
      for (let i = 0; i < Math.abs(delta); i++) send({ SendKey: { code: delta < 0 ? "Up" : "Down", mods: 0 } })
      if (delta !== 0) expectedSel.current = target
    })
  }
  const onPick = useCallback((target: number, activate: boolean) => pickRef.current(target, activate), [])
  const pasteRef = useRef<(event: PasteEvent) => void>(noop)
  pasteRef.current = (event: PasteEvent) => {
    event.preventDefault()
    if (!focused) return
    const pasted = new TextDecoder().decode(event.bytes)
    area.current?.deleteSelection()
    // An empty paste changes nothing; do not hold Enter and Esc waiting for it.
    if (!pasted) return
    keyQueue.current = keyQueue.current.then(() => daemonEdit({ Paste: { text: pasted } }))
  }
  const onPaste = useCallback((event: PasteEvent) => pasteRef.current(event), [])
  const submitRef = useRef<() => void>(noop)
  submitRef.current = () => {
    if (!focused) return
    // `/tips` is the terminal's own: it flips the tips line and sends nothing to the daemon.
    if (isTipsCommand(area.current?.plainText ?? "")) {
      showNotice(tipsNotice(toggleTips()), 2500)
      area.current?.setText("")
      scheduleRef.current()
      return
    }
    if (paletteOpen && dismissed === token) {
      // Enter must not run a row the user cannot see: it brings the popup back, like Tab.
      setDismissed(null)
      return
    }
    const current = area.current
    if (!paletteOpen && current && !current.hasSelection()) {
      // A backslash before the caret turns Enter into a new line, as in a shell.
      const text = current.plainText
      const at = utf16Offset(text, charIndexOf(current))
      if (at > 0 && text[at - 1] === "\\") {
        current.deleteCharBackward()
        current.newLine()
        return
      }
    }
    // Sending a recalled prompt leaves the stashed draft behind in the daemon.
    if (!paletteOpen && recalling.current && recallAway.current && recallStash.current !== "") orphan.current = recallStash.current
    recallStash.current = ""
    recallAway.current = false
    recalling.current = false
    cleared.current = null
    // Captured at the keypress: Enter on a popup row picks it and sends nothing.
    const picking = paletteOpen
    if (!picking) submitted.current = true
    const staged = snap.global.pending_attachments.length
    stepPalette(0, "Enter", () => {
      if (submitFollows(localText.current, liveSession.current.waiting, picking, staged)) latestRef?.current?.()
    })
  }
  const onSubmit = useCallback(() => submitRef.current(), [])
  const onEdit = useCallback(() => scheduleRef.current(), [])

  useEffect(() => {
    const read = () => {
      const view = area.current
      const count = Math.max(1, view?.editorView.getTotalVirtualLineCount() ?? 1)
      setLines((previous) => previous === count ? previous : count)
      // Rows scrolled out of a draft taller than the box can grow, for the border marker.
      const rows = Math.max(1, view?.height ?? 1)
      const top = view && count > capRef.current ? Math.max(0, view.scrollY) : 0
      setAbove(top)
      setBelow(view && count > capRef.current ? Math.max(0, count - top - rows) : 0)
    }
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])

  useEffect(() => {
    const current = area.current
    if (!current) return
    let text = snap.global.input
    let cursor = snap.global.cursor
    const daemonText = text
    const daemonCursor = cursor
    const local = current.plainText
    const pasted = pendingPaste.current
    const previousInput = lastSnapInput.current
    lastSnapInput.current = daemonText
    // The first empty draft after Enter is the sent message leaving the composer.
    const sentClear = daemonText === "" && submitted.current
    if (daemonText === "") submitted.current = false
    if (daemonText === "" && previousInput !== "") {
      // The daemon emptied the draft: a sent message, a clear, or recall walked past
      // the newest prompt. Recall is over; a double Esc clear can be undone once.
      recalling.current = false
      recallStash.current = ""
      recallAway.current = false
      if (escClear.current !== null) cleared.current = escClear.current
      escClear.current = null
    }
    if (!mounted.current) {
      // The textarea starts from this snapshot's text; only the caret needs placing.
      mounted.current = true
      if (text === local) {
        setCaretChar(current, cursor)
        localCursor.current = cursor
        lastSent.current = text
        lastCursor.current = cursor
        return
      }
    }
    if (pasted) {
      if (text === pasted.base) return
      text = mergeComposerChange(pasted.base, local, text)
      cursor = charIndexAt(text, utf16Offset(daemonText, cursor) + text.length - daemonText.length)
      pendingPaste.current = null
      pasted.done()
    } else {
      const sent = unechoed.current
      const at = sent.findIndex((entry) => entry.text === text)
      // A flush is scheduled or a request is unanswered, so the daemon's caret and
      // text are about to change again.
      const busy = timer.current !== null || sent.some((entry) => !entry.acked)
      const ours = at >= 0
      if (ours) sent.splice(0, at + 1)
      if (ours || text === local) {
        // Our own echo, or the daemon already agrees. Never put it back into the
        // textarea: that would undo every edit made since it was sent.
        const caret = charIndexOf(current)
        if (text === local && !ours && !busy && caret === lastCursor.current && caret !== cursor && !current.hasSelection()) {
          // Same text, and the caret has not moved here since the last sync: the daemon moved it.
          setCaretChar(current, cursor)
          localCursor.current = cursor
          lastCursor.current = cursor
          return
        }
        if (text === local && !busy) {
          lastSent.current = text
          lastCursor.current = cursor
        }
        setDraft(local)
        if (local !== text || (caret !== cursor && !current.hasSelection())) schedule()
        return
      }
      // A remote change (recall, completion, marker, clear). Drafts sent before the key
      // that caused it can no longer echo; forget them so a later remote text that
      // happens to match one is not mistaken for an echo. Rebase edits the daemon has
      // not seen yet onto it.
      if (recalling.current && recallStash.current !== "") {
        // Recall moved the draft. Once the stashed draft itself comes back (Down past the
        // newest prompt), the daemon holds nothing more: editing it loses nothing.
        if (text === recallStash.current && recallAway.current) recallStash.current = ""
        else recallAway.current = true
      }
      const barrier = keyBarrier.current
      const stale = sent.findIndex((entry) => entry.seq > barrier)
      sent.splice(0, stale < 0 ? sent.length : stale)
      if (local !== lastSent.current) {
        const merged = mergeComposerChange(lastSent.current, local, text)
        cursor = charIndexAt(merged, utf16Offset(text, cursor) + merged.length - text.length)
        text = merged
      }
    }
    applying.current = true
    if (local !== text) {
      // A sent message empties the input; nothing to undo there. Other remote edits
      // (a clear, recall, a completion) stay undoable with Ctrl+Z.
      if (sentClear) current.setText("")
      else current.replaceText(text)
      setDraft(text)
      setLines(Math.max(1, text.split("\n").length))
    }
    setCaretChar(current, cursor)
    lastSent.current = daemonText
    lastCursor.current = daemonCursor
    localText.current = text
    localCursor.current = cursor
    queueMicrotask(() => {
      applying.current = false
      if (text !== daemonText) schedule()
    })
  }, [snap.global.input, snap.global.cursor])

  // Local prompt state belongs to one session. A foreground switch drops it, so Up
  // never restores another session's cleared draft. Runs after the snapshot effect.
  const foreground = useRef(snap.foreground_id)
  useEffect(() => {
    if (foreground.current === snap.foreground_id) return
    foreground.current = snap.foreground_id
    cleared.current = null
    escClear.current = null
    recalling.current = false
    recallStash.current = ""
    recallAway.current = false
    orphan.current = null
    expectedSel.current = null
    armedSteer.current = null
    lastEsc.current = 0
    setDismissed(null)
    showNotice(null)
  }, [snap.foreground_id])

  // A paste or Ctrl+V that leaves the draft alone still answers with a toast
  // (no image on the clipboard, attachment limit). Stop waiting then.
  useEffect(() => {
    const pasted = pendingPaste.current
    if (!pasted || pasted.toast === toastKey(snap.global)) return
    pendingPaste.current = null
    pasted.done()
    schedule()
  }, [snap.global.toast, snap.global.toast_event_id])

  useEffect(() => {
    return () => {
      if (timer.current) clearTimeout(timer.current)
      focusRef.current = false
      pendingPaste.current?.done()
      pendingPaste.current = null
      // Keys typed just before a menu or route change replaced the chat would be lost
      // with the debounce timer. Send them now; nothing is left to await the answer.
      const text = localText.current
      const cursor = localCursor.current
      if (text === lastSent.current && cursor === lastCursor.current) return
      const sent = unechoed.current
      if (sent.some((entry) => !entry.acked && entry.text === text && entry.cursor === cursor)) return
      send({ ReplaceInput: { text, cursor } })
    }
  }, [])

  function send(request: unknown) {
    keyBarrier.current = sendSeq.current
    sendRequest(request)
  }

  async function flush(): Promise<boolean> {
    if (timer.current) {
      clearTimeout(timer.current)
      timer.current = null
    }
    const token = ++flushToken.current
    const current = area.current
    if (!current) return false
    const text = current.plainText
    const cursor = charIndexOf(current)
    localText.current = text
    localCursor.current = cursor
    if (text === lastSent.current && cursor === lastCursor.current) return true
    const sent = unechoed.current
    // The same draft is already on its way (a timer flush, then Enter): wait for that
    // answer instead of sending a duplicate.
    let entry = sent.findLast((item) => !item.acked && item.text === text && item.cursor === cursor)
    if (!entry) {
      entry = { text, cursor, seq: ++sendSeq.current, acked: false, result: Promise.resolve("") }
      sent.push(entry)
      if (sent.length > UNECHOED_CAP) sent.splice(0, sent.length - UNECHOED_CAP)
      entry.result = sendTracked({ ReplaceInput: { text, cursor } })
    }
    const mine = entry
    const result = await mine.result
    if (!mine.acked && result === "ack") {
      mine.acked = true
      if (mine.seq === sendSeq.current) {
        lastSent.current = text
        lastCursor.current = cursor
      }
    } else if (result !== "ack") {
      const at = sent.indexOf(mine)
      if (at >= 0) sent.splice(at, 1)
    }
    if (token !== flushToken.current) return result === "ack"
    if (result !== "ack") {
      onFlushError(result)
      return false
    }
    return true
  }
  flushRef.current = flush

  async function daemonEdit(request: unknown): Promise<void> {
    if (!focusRef.current || !await flush()) return
    while (focusRef.current && area.current && (area.current.plainText !== lastSent.current || charIndexOf(area.current) !== lastCursor.current)) {
      if (!await flush()) return
    }
    if (!focusRef.current) return
    await new Promise<void>((resolve) => {
      const timeout = setTimeout(() => {
        pendingPaste.current = null
        resolve()
        schedule()
      }, DAEMON_EDIT_WAIT_MS)
      pendingPaste.current = { base: area.current?.plainText ?? "", toast: toastKey(globalRef.current), done: () => { clearTimeout(timeout); resolve() } }
      send(request)
    })
  }

  function schedule() {
    const current = area.current
    if (current) {
      if (!applying.current && current.plainText !== localText.current) {
        // A local edit. An edited recalled prompt is an ordinary draft, and the cleared
        // draft is no longer what Up should bring back. The draft recall stashed is now
        // out of the daemon's reach: keep it for Up on the next empty composer.
        if (recalling.current && recallAway.current && recallStash.current !== "") orphan.current = recallStash.current
        recallStash.current = ""
        recallAway.current = false
        recalling.current = false
        submitted.current = false
        if (current.plainText !== "") cleared.current = null
      }
      localText.current = current.plainText
      localCursor.current = charIndexOf(current)
    }
    if (applying.current || pendingPaste.current) return
    const text = localText.current
    setDraft(text)
    setLines(Math.max(1, text.split("\n").length))
    if (timer.current) clearTimeout(timer.current)
    timer.current = setTimeout(() => {
      timer.current = null
      void flush()
    }, 30)
  }

  const scheduleRef = useRef(schedule)
  scheduleRef.current = schedule
  useEffect(() => () => { if (noticeTimer.current) clearTimeout(noticeTimer.current) }, [])

  const version = snap.global.current_version
  const mode = modeMark(snap.global.agent_mode, session)
  const modeColor = mode.color === "success" ? theme.success : mode.color === "warn" ? theme.warn : mode.color === "error" ? theme.error : theme.info
  // Inside the root padding (4): the header's own padding (2), the chips' left inset (1).
  const headerRoom = Math.max(0, width - 6)
  const latest = latestSlot(scrolledBack, headerRoom)
  const header = fitHeader(version, snap.global.latest_version, mode.label, modelLabel(session.resolved_model_id, session.effort), latest ? latest.room : headerRoom)
  const latestAt = latest ? latestColumn(header, headerRoom) : 0
  const staged = snap.global.pending_attachments
  const chips = staged.length ? chipLayout(staged.map(attachmentLabel), Math.max(0, width - 5)) : null
  const overflow = above > 0 || below > 0 ? ` ${[above > 0 ? `↑ ${above} more` : "", below > 0 ? `↓ ${below} more` : ""].filter(Boolean).join(" · ")} ` : ""
  // The border between its corners, the marker on the left, and the title's own spaces.
  const titleRoom = Math.max(0, width - 4 - 4 - (overflow ? cellWidth(overflow) + 2 : 0) - 2)
  const named = sessionTitle(session)
  const title = named && titleRoom >= 2 ? ` ${fitCells(named, titleRoom)} ` : undefined
  return (
    <box flexDirection="column" flexShrink={0}>
      {!session.awaiting_approval && chips ? <box height={1} flexShrink={0} flexDirection="row" columnGap={1} paddingLeft={1}>
        {snap.global.pending_attachments.slice(0, chips.labels.length).map((attachment, index) => <box key={`${attachment.kind}-${attachment.marker_n}`} flexDirection="row" flexShrink={0}>
          <Choice neutral label={chips.labels[index] ?? ""} theme={theme} onPress={() => {
            if (!focused) return
            keyQueue.current = keyQueue.current.then(async () => {
              if (!await flush()) return
              const marker = `[${attachment.kind === "pasted_text" ? "Pasted Text" : "Image"} #${attachment.marker_n}]`
              const text = area.current?.plainText ?? ""
              const at = text.indexOf(marker)
              if (at < 0) return
              if (area.current) setCaretChar(area.current, charIndexAt(text, at))
              if (await flush()) send({ SendKey: { code: { Char: "e" }, mods: 4 } })
            })
          }} />
          <Choice neutral label="×" theme={theme} onPress={() => {
            if (!focused) return
            keyQueue.current = keyQueue.current.then(() => daemonEdit({ RemoveAttachment: { marker_n: attachment.marker_n, kind: attachment.kind ?? "image" } }))
          }} />
        </box>)}
        {chips.more > 0 ? <Choice neutral label={`+${chips.more} more`} theme={theme} onPress={() => {
          if (!focused) return
          // Ctrl+P opens the staged attachments list in the daemon.
          keyQueue.current = keyQueue.current.then(async () => { if (await flush() && focusRef.current) send({ SendKey: { code: { Char: "p" }, mods: 2 } }) })
        }} /> : null}
      </box> : null}
      <box height={1} flexShrink={0} flexDirection="row" justifyContent="space-between" paddingLeft={1} paddingRight={1}>
        <text height={1} flexShrink={0} wrapMode="none">
          <span fg={theme.fg}>Koma</span>
          {header.version ? <span fg={theme.dim}>{` ${header.version}`}</span> : null}
          {header.update ? <span fg={theme.warn}>{header.update}</span> : null}
          <span fg={theme.dim}> | </span>
          <span fg={modeColor}>{header.mode}</span>
        </text>
        {latest ? <box height={1} flexShrink={0} width={latestAt - cellWidth(headerLeft(header))} /> : null}
        {latest ? <LatestLink theme={theme} onPress={() => latestRef?.current?.()} label={LATEST_LABEL} /> : null}
        {latest ? <box height={1} flexGrow={1} minWidth={0} /> : null}
        {header.model ? <text height={1} flexShrink={0} wrapMode="none" fg={theme.dim}>{header.model}</text> : null}
      </box>
      {paletteVisible && !interaction ? <PaletteHint theme={theme} width={width} files={!commandSuggestions(snap.global.command_palette, snap.global.palette_sel).rows.length} /> : tips ? <Tips theme={theme} width={width} /> : null}
      <box flexDirection="column" flexShrink={0}>{interaction ?? (paletteVisible ? <Palette snap={snap} theme={theme} onPick={onPick} /> : null)}<FolderGuide draft={draft} cwd={session.cwd} theme={theme} /></box>
      <box height={boxHeight} flexShrink={0}>
      {/* The accent marks the box that owns the keys. An open interaction (rewind, approval, a menu)
          takes them, so the composer dims; the palette is not one, since typing still lands here. */}
      <box
        border
        borderStyle="rounded"
        borderColor={focused && !interaction ? theme.accent : theme.dim}
        title={title}
        titleAlignment="right"
        titleColor={focused && !interaction ? theme.accent : theme.dim}
        flexGrow={1}
        flexDirection="row"
        paddingLeft={0}
        paddingRight={2}
      >
      <text fg={theme.accent}>{`${promptMark(draft)} `}</text>
      <textarea
        ref={area}
        flexGrow={1}
        flexBasis={0}
        minWidth={0}
        focused={focused && !snap.global.pending_steer_focus}
        wrapMode="word"
        {...{ focusable: true }}
        initialValue={snap.global.input}
        textColor={theme.fg}
        focusedTextColor={theme.fg}
        backgroundColor={theme.bg}
        focusedBackgroundColor={theme.bg}
        cursorColor={theme.accent}
        keyBindings={paletteVisible ? COMPOSER_PALETTE_KEYS : COMPOSER_BINDINGS}
        onPaste={onPaste}
        onContentChange={onEdit}
        onCursorChange={onEdit}
        onSubmit={onSubmit}
      />
      </box>
      {overflow ? <box position="absolute" left={2} top={0} height={1} zIndex={1}>
        <text height={1} wrapMode="none" bg={theme.bg} fg={theme.dim}>{overflow}</text>
      </box> : null}
      <box position="absolute" left={2} right={2} bottom={0} height={1} zIndex={1} flexDirection="row" justifyContent="space-between">
        {notice ? <text height={1} bg={theme.bg} fg={theme.warn}>{` ${fitNotice(notice, Math.max(1, width - 10))} `}</text> : <Status snap={snap} session={session} theme={theme} width={width} cleaning={cleaning} />}
      </box>
      </box>
      <RamLine pressure={pressure} session={session} theme={theme} roomOn={roomOn} />
    </box>
  )
}

interface SentDraft {
  text: string
  cursor: number
  seq: number
  acked: boolean
  result: Promise<string>
}

const UNECHOED_CAP = 32
const noop = () => {}
// The daemon's double-Esc window.
const DOUBLE_ESC_MS = 800
export const ESC_CLEAR_NOTICE = "Esc again clears the draft"
export const STEER_REMOVE_NOTICE = "Remove this follow-up? Enter confirms · Esc cancels"

/** The word a / or @ popup is matching: the text after the last space or line break. */
function triggerToken(draft: string): string {
  return draft.slice(Math.max(draft.lastIndexOf(" "), draft.lastIndexOf("\n")) + 1)
}

/** Palette moves for the keys a visible / or @ popup owns. */
function paletteMoveFor(name: string, page: number): PaletteMove | null {
  switch (name) {
    case "up": return -1
    case "down": return 1
    case "pageup": return -page
    case "pagedown": return page
    case "home": return "home"
    case "end": return "end"
    default: return null
  }
}

/**
 * App chords that share a key with the editor act only when they can do something:
 * Ctrl+E (internet toggle) on an empty draft, Ctrl+P (attachments) with something
 * staged. Otherwise the editor keeps the key and nothing is sent.
 */
/**
 * Whether Enter on the flushed draft `text` jumps the transcript to the newest message.
 * Only a submit that starts a turn adds to the transcript: a queued follow-up shows in the
 * queue box, and a slash command opens a menu or replaces the history itself.
 */
export function submitFollows(text: string, waiting: boolean, paletteOpen: boolean, staged = 0): boolean {
  if (paletteOpen || waiting) return false
  const head = text.trimStart()
  if (head === "") return staged > 0
  if (head.startsWith("/")) return false
  if (head.startsWith("!")) return head.slice(1).trim() !== ""
  return true
}

/**
 * Whether Ctrl+B has something to send to the background: a live turn (which may own a
 * foreground bash job) or a running sub-agent the session still waits on.
 */
export function canBackground(session: SessionSnap): boolean {
  if (session.working || session.waiting || session.streaming != null) return true
  return session.subagents.some((row) => row.status === "running" && !row.detached)
}

/**
 * What one cut took out of `before`: the textarea leaves the caret where the removed
 * run started, so it is read from there. Empty when nothing was removed.
 */
export function cutText(before: string, area: CaretArea | null): string {
  const after = area?.plainText ?? before
  const gone = before.length - after.length
  if (!area || gone <= 0) return ""
  const at = utf16Offset(after, charIndexOf(area))
  if (before.slice(0, at) !== after.slice(0, at) || before.slice(at + gone) !== after.slice(at)) return ""
  return before.slice(at, at + gone)
}

function ctrlKeyActs(key: { name: string; ctrl?: boolean; meta?: boolean }, draft: string, staged: number, background: boolean): boolean {
  if (!key.ctrl || key.meta) return true
  if (key.name === "e") return draft === ""
  if (key.name === "p") return staged > 0
  // Ctrl+B backgrounds running work; with nothing running it stays caret-left.
  if (key.name === "b") return background
  return true
}

// Shorter forms of a notice, longest first, for narrow terminals. Each still names the
// way out (Esc), which the rulebook drops last.
const NOTICE_FORMS: Readonly<Record<string, readonly string[]>> = {
  [STEER_REMOVE_NOTICE]: ["Remove follow-up? Enter · Esc cancels", "Enter remove · Esc cancel"],
}

function noticeSegments(notice: string): string[] {
  return notice.split(/(?<=\?) | · /)
}

function joinSegments(segments: readonly string[]): string {
  let out = ""
  for (const segment of segments) out = out === "" ? segment : `${out}${out.endsWith("?") ? " " : " · "}${segment}`
  return out
}

/**
 * A status-slot notice that fits. It tries the notice, then its shorter forms. If none
 * fits, segments (ending at " · " or after a question) drop from the end, but a segment
 * that starts with Esc drops last; a lone segment that is still too long drops whole words.
 */
export function fitNotice(notice: string, room: number): string {
  const fits = (text: string) => [...text].length <= room
  const forms = NOTICE_FORMS[notice]
  if (fits(notice)) return notice
  if (forms) for (const form of forms) if (fits(form)) return form
  const kept = noticeSegments(forms?.[forms.length - 1] ?? notice)
  for (let i = kept.length - 1; i >= 0 && kept.length > 1 && !fits(joinSegments(kept)); i--) {
    if (!kept[i].startsWith("Esc")) kept.splice(i, 1)
  }
  const words = joinSegments(kept).split(" ")
  while (words.length > 1 && !fits(words.join(" "))) words.pop()
  return words.join(" ")
}
// How long a paste or Ctrl+V holds later keys while the daemon edits the draft.
// A change or a toast ends the wait sooner.
const DAEMON_EDIT_WAIT_MS = 1000

function toastKey(global: Snapshot["global"]): string {
  return `${global.toast_event_id ?? ""}\u0000${global.toast?.[0] ?? ""}\u0000${global.toast?.[1] ?? ""}`
}

export const COMPOSER_TIPS = [
  "/help lists commands and shortcuts",
  "Shift+Tab cycles Auto, Normal, Plan, and SDLC",
  "Tab completes a slash command or an @ file",
  "Shift+Enter, Ctrl+J, or \\ then Enter starts a new line",
  "Ctrl+Z undoes",
  "Esc stops a running turn",
  "Esc Esc on an empty prompt edits a previous message",
  "/usage opens the spend ledger",
  "/notification keeps notices after the toast fades",
  "Ctrl+C asks before quitting",
  "/new starts a session and keeps this one running",
  "/new kill starts a session and closes this one",
  "/resume opens the session hub",
  "/remote adds a host. /new remote only picks one",
  "/mode sets Auto, Normal, Plan, or SDLC",
  "/effort sets how hard the model thinks",
  "/free switches this session to koma-free",
  "/settings changes theme, model, and provider",
  "/model switches the model for a role",
  "/compact summarizes the conversation",
  "/clear clears the chat and keeps the archive",
  "Ctrl+R resends the last message",
  "Ctrl+V pastes an image from the clipboard",
  "Ctrl+E on an empty prompt toggles internet simple or full",
  "Esc Esc clears the draft, and Up brings it back",
  "Up on the first line recalls earlier messages",
  "Ctrl+End, or End on an empty prompt, returns to the newest message",
  "PgUp and PgDn scroll the conversation",
  "Home and End move within a line; Ctrl+Home goes to the top",
  "Ctrl+Y puts back what Ctrl+U, Ctrl+K, or Ctrl+W cut",
  "/bash lists foreground and background jobs",
  "/todo shows the session task list",
  "/skill loads or unloads a skill",
  "/cd changes the session working directory",
  "/update installs the latest koma and reopens this session",
]

/** Model name, plus the selected effort when `/effort` is not the model default. */
export function modelLabel(model: string, effort: string): string {
  const level = effort.trim()
  if (!level) return model
  if (!model) return level
  return `${model} · ${level}`
}

/** Composer glyph. The typed character stays in the draft. */
export function promptMark(input: string): string {
  const head = input[0]
  if (head === "!") return "[>]"
  if (head === "/") return "[/]"
  if (head === "@") return "[@]"
  return "[$]"
}

/**
 * The tip types `TIP_STEP_CHARS` characters every `TIP_STEP_MS`: about 55 characters a
 * second, in renders at the renderer's 30 fps instead of one per character.
 */
export const TIP_STEP_CHARS = 2
export const TIP_STEP_MS = 36
/** How long a fully typed tip stays before the next one starts. */
export const TIP_PAUSE_MS = 3000

/** The revealed count after one typing step; an odd-length tip ends exactly at its length. */
export function nextTipCount(count: number, length: number): number {
  return Math.min(length, count + TIP_STEP_CHARS)
}

/** Characters revealed so far of the tip fitted to the row (cut at a word, with an ellipsis). */
export function tipReveal(tip: string, count: number, width: number): string {
  const text = fitTip(tip, Math.max(0, width))
  return [...text].slice(0, Math.max(0, count)).join("")
}

// Root padding (4), the row's right padding (2), the bulb (2) and "Tips: " (6).
const TIP_INSET = 14

const PALETTE_HINT = ["Run (enter)", "Complete (tab)", "Select (↑↓)", "Page (pgup/pgdn)", "Close (esc)"] as const
const FILE_HINT = ["Pick (enter)", "Complete (tab)", "Select (↑↓)", "Page (pgup/pgdn)", "Close (esc)"] as const
/** Paging goes first, then the arrows, Tab and Enter; Esc stays. */
const PALETTE_HINT_DROP = [3, 2, 1, 0] as const
// Root padding (4), the row's left inset (2, under the bulb) and its right padding (2).
const PALETTE_HINT_INSET = 8

/** The `/` and `@` popup's keys, in the Tips row while the popup is open. */
export function paletteHint(width: number, files = false): string {
  return fitSegments(files ? FILE_HINT : PALETTE_HINT, PALETTE_HINT_DROP, Math.max(0, width - PALETTE_HINT_INSET))
}

const PaletteHint = memo(function PaletteHint({ theme, width, files }: { theme: Theme; width: number; files: boolean }) {
  return (
    <box height={1} flexShrink={0} paddingLeft={2} paddingRight={2}>
      <text height={1} wrapMode="none" fg={theme.dim}>{paletteHint(width, files)}</text>
    </box>
  )
})

export function Tips({ theme, width, tips = COMPOSER_TIPS }: { theme: Theme; width: number; tips?: string[] }) {
  const [index, setIndex] = useState(0)
  const [count, setCount] = useState(0)
  const tip = tips[index] ?? ""
  const room = Math.max(0, width - TIP_INSET)
  const full = fitTip(tip, room)
  const visible = tipReveal(tip, count, room)
  const length = [...full].length
  const typing = count < length
  useEffect(() => {
    // Depend on count, not the typing flag. The flag stays true for the whole
    // line, so a timer keyed only to it reveals one character and then stops.
    if (count < length) {
      const timer = setTimeout(() => setCount((value) => nextTipCount(value, length)), TIP_STEP_MS)
      return () => clearTimeout(timer)
    }
    const timer = setTimeout(() => {
      setIndex((value) => (value + 1) % tips.length)
      setCount(0)
    }, TIP_PAUSE_MS)
    return () => clearTimeout(timer)
  }, [count, length, index])
  return (
    <box height={1} flexDirection="row" paddingRight={2}>
      <text width={2} height={1} flexShrink={0} wrapMode="none" fg={typing ? theme.accent : theme.warn}>💡</text>
      <text flexGrow={1} height={1} wrapMode="none">
        <span fg={theme.dim}>Tips: </span>
        <span fg={theme.fg}>{visible}</span>
        {typing ? <span fg={theme.accent}>▍</span> : null}
      </text>
    </box>
  )
}

// Root padding (4) and the status slot's insets inside the composer border (4).
const STATUS_INSET = 8

function Status({ snap, session, theme, width, cleaning = false }: { snap: Snapshot; session: SessionSnap; theme: Theme; width: number; cleaning?: boolean }) {
  const thinking = isThinking(snap.global.status, session)
  // Quiet: "Cleanup…" takes the ready slot. Live: it rides after the turn timer.
  const showCleanup = cleaning && !thinking
  const label = showCleanup ? CLEANUP_LABEL : statusLabel(snap.global.status)
  const live = thinking || showCleanup
  const elapsed = useWorkElapsed(showCleanup ? 0 : snap.global.work_elapsed_ms, live)
  const room = Math.max(0, width - STATUS_INSET)
  const time = elapsed == null || showCleanup ? "" : `  ${(elapsed / 1000).toFixed(1)}s `
  const cleanup = cleaning && thinking ? `· ${CLEANUP_LABEL} ` : ""
  // The spinner and its spaces, or the spaces around a still label, plus the timer.
  const fixed = (elapsed == null ? 2 : 3) + cellWidth(time) + cellWidth(cleanup)
  const parts = usageParts(session)
  // The status label comes first; the readout takes what is left after a one-cell gap.
  const readout = parts ? fitReadout(parts, room - fixed - cellWidth(label) - 3) : ""
  const shown = fitCells(label, Math.max(0, room - fixed - (readout ? cellWidth(readout) + 3 : 0)))
  return (
    <>
      <text height={1} bg={theme.bg} wrapMode="none">
        {elapsed == null ? (
          <span fg={theme.dim}>{` ${shown} `}</span>
        ) : (
          [
            <span key="spin" fg={theme.accent}>{` ${SPINNER[Math.floor(elapsed / 80) % SPINNER.length] ?? "⠋"} `}</span>,
            <span key="status" fg={theme.fg}>{shown}</span>,
            time ? <span key="time" fg={theme.dim}>{time}</span> : null,
            cleanup ? <span key="cleanup" fg={theme.dim}>{cleanup}</span> : null,
          ]
        )}
      </text>
      {readout ? <text height={1} bg={theme.bg} fg={theme.accent} wrapMode="none">{` ${readout} `}</text> : null}
    </>
  )
}

function RamLine({ pressure, session, theme, roomOn = false }: { pressure: Pressure; session: SessionSnap; theme: Theme; roomOn?: boolean | string }) {
  const [rss, setRss] = useState(() => memoryFootprint())
  useEffect(() => {
    const timer = setInterval(() => setRss(memoryFootprint()), 1000)
    return () => clearInterval(timer)
  }, [])
  const tone = ramTone(pressure)
  const color = tone === "error" ? theme.error : tone === "warn" ? theme.warn : theme.dim
  const mb = Math.round(rss / (1024 * 1024))
  return (
    <box height={1} flexDirection="row" justifyContent="space-between" paddingLeft={1} paddingRight={1}>
      <text fg={color}>{`RAM[${mb}mb]`}</text>
      <box flexDirection="row" columnGap={2}>
        {roomOn ? <RoomMark theme={theme} label={roomMarkLabel(roomOn)} /> : null}
        <DrssMark active={session.context_usage?.drss_active === true} theme={theme} />
      </box>
    </box>
  )
}

/** The secure room is still working in the background. `/security` goes back to it. */
export function roomMarkLabel(roomOn: boolean | string): string {
  return typeof roomOn === "string" && roomOn ? `◉ ultra · ${roomOn}` : "◉ secure room"
}

export function RoomMark({ theme, label = "◉ secure room" }: { theme: Theme; label?: string }) {
  const [tick, setTick] = useState(0)
  useEffect(() => {
    const timer = setInterval(() => setTick((value) => value + 1), 500)
    return () => clearInterval(timer)
  }, [])
  return <text fg={tick % 2 === 0 ? theme.accent : theme.dim}>{label}</text>
}

const DRSS_LABEL = "[DRSS]"
const DRSS_GAP = 4

/** Head index of the legacy comet. Past the label, the mark rests dim for `DRSS_GAP` frames. */
export function drssHead(elapsedMs: number): number {
  const period = [...DRSS_LABEL].length + DRSS_GAP
  return Math.floor(elapsedMs / 80) % period
}

function DrssMark({ active, theme }: { active: boolean; theme: Theme }) {
  const [now, setNow] = useState(0)
  useEffect(() => {
    if (!active) return
    const timer = setInterval(() => setNow(Date.now()), 80)
    return () => clearInterval(timer)
  }, [active])
  if (!active) return <text fg={theme.dim}>[!]</text>
  const head = drssHead(now)
  return (
    <text>
      {[...DRSS_LABEL].map((ch, index) => (
        <span key={index} fg={index === head ? theme.accent : index + 1 === head ? theme.fg : theme.dim}>{ch}</span>
      ))}
    </text>
  )
}

/** Turn failures are already a toast and stay in /notification. */
export const CLEANUP_LABEL = "cleanup…"

export function statusLabel(status: string): string {
  if (/^\s*error:/i.test(status)) return "ready"
  return status
}

function isThinking(status: string, session: SessionSnap): boolean {
  if (session.awaiting_approval) return false
  if (status.trim().toLowerCase() === "interrupted") return false
  if (session.working || session.waiting || session.streaming || session.stream_reasoning) return true
  return statusLooksLive(status)
}

/** A live phase is one word, like "thinking". A stop, a slash notice, or an approval stays still. */
export function statusLooksLive(status: string): boolean {
  const word = status.trim().toLowerCase()
  if (!word || word === "ready" || word === "interrupted" || word.includes("approve")) return false
  if (/[\s:<]/.test(word)) return false
  return true
}

function useWorkElapsed(anchor: number | null, running: boolean): number | null {
  const [tick, setTick] = useState(0)
  const started = useRef(Date.now())
  const base = useRef(0)
  useEffect(() => {
    if (!running) return
    started.current = Date.now()
    base.current = anchor ?? 0
  }, [running, anchor])
  useEffect(() => {
    if (!running) return
    const timer = setInterval(() => setTick((value) => value + 1), 80)
    return () => clearInterval(timer)
  }, [running])
  if (!running) return null
  void tick
  return base.current + (Date.now() - started.current)
}

/**
 * The usage readout parts. A ClaudeAI (Plan) session carries `plan_limits`: its cost slot
 * shows the plan windows (`5h 12% · week 62%`) instead of dollars, and is empty while no
 * window is known. Every other session shows `$cost` as before.
 */
export function usageParts(session: SessionSnap, nowSec: number = Date.now() / 1000): { context: string; input: string; cache: string; output: string; cost: string } | null {
  const usage: ContextUsage | null = session.context_usage
  const input = usage ? usage.prompt_tokens : session.tokens_in
  const plan = session.plan_limits ? planReadout(session.plan_limits, nowSec) : null
  if (!usage && input === 0 && session.tokens_out === 0 && session.cost === 0 && !plan) return null
  const context =
    usage && usage.effective_window > 0
      ? `${usage.estimated ? "~" : ""}${Math.round((usage.prompt_tokens / usage.effective_window) * 100)}%`
      : "—%"
  const cached = usage?.cached_tokens ?? session.tokens_cached
  const cache = cached > 0 || usage?.cached_tokens != null ? `[${fmtCount(cached)}]` : ""
  const cost = plan == null ? `$${session.cost.toFixed(4)}` : plan
  return { context, input: `↑${fmtCount(input)}`, cache, output: `↓${fmtCount(session.tokens_out)}`, cost }
}

/**
 * One clickable row or button, always one line. With `width` (the cells its text may use)
 * the label and description are fitted with an ellipsis as the last visible cell; `path`
 * labels lose their head instead of their tail.
 */
export function Choice({
  label,
  detail,
  theme,
  selected,
  neutral = false,
  width,
  labelWidth,
  path = false,
  onPress,
}: {
  neutral?: boolean
  label: string
  detail?: string
  theme: Theme
  selected?: boolean
  width?: number
  /** Pad (or cut) the label to this many cells, so descriptions line up across rows. */
  labelWidth?: number
  path?: boolean
  onPress: () => void
}) {
  const [hot, setHot] = useState(false)
  const bg = selected ? theme.selBg : hot ? theme.panel : theme.bg
  const labelFg = selected ? theme.selFg : hot ? theme.accent : neutral ? theme.dim : theme.accent
  const detailFg = selected ? theme.selFg : theme.dim
  const aligned = labelWidth != null && width != null && detail ? padLabel(label, labelWidth, path) : label
  const fitted = width == null ? null : fitRow(aligned, detail ?? "", width, path)
  const shownLabel = fitted ? fitted.label : label
  const shownDetail = fitted ? fitted.detail : detail
  return (
    <box
      height={1}
      flexShrink={0}
      paddingLeft={1}
      paddingRight={1}
      backgroundColor={bg}
      onMouseOver={() => setHot(true)}
      onMouseOut={() => setHot(false)}
      onMouseDown={onPress}
    >
      <text wrapMode="none">
        <span fg={labelFg}>{shownLabel}</span>
        {shownDetail ? <span fg={detailFg}>{`  ${shownDetail}`}</span> : null}
      </text>
    </box>
  )
}

function charKey(char: string): unknown {
  return { SendKey: { code: { Char: char }, mods: 0 } }
}

function payloadPreview(args: string): string {
  try { return JSON.stringify(JSON.parse(args), null, 2) } catch { return args }
}

function planDigest(args: string): string | null {
  try {
    const parsed = JSON.parse(args) as { highlights?: unknown }
    return typeof parsed.highlights === "string" && parsed.highlights.trim() !== "" ? parsed.highlights : null
  } catch {
    return null
  }
}

/** The argument a card header names, on one line and uncut, and whether it is a path. */
function hintSource(args: string): { text: string; path: boolean } {
  try {
    const parsed = JSON.parse(args) as Record<string, unknown>
    for (const key of ["path", "file", "command", "cmd", "query", "pattern"]) {
      const value = parsed[key]
      if (typeof value === "string" && value.trim()) return { text: flatLine(value), path: key === "path" || key === "file" }
    }
    const first = Object.values(parsed).find((value) => typeof value === "string" && value.trim())
    if (typeof first === "string") return { text: flatLine(first), path: false }
  } catch {
    // Arguments are not JSON yet; show the raw tail.
  }
  return { text: flatLine(args), path: false }
}

function toolHint(args: string): string {
  return oneLine(hintSource(args).text)
}

/**
 * Fit a header hint into `room` cells with an ellipsis as the last visible cell.
 * Paths lose their head (`…/dir/file.rs`), anything else its tail.
 */
export function fitHint(hint: string, room: number, path: boolean): string {
  const text = flatLine(hint)
  if (text.length <= room) return text
  if (room < 4) return ""
  return path ? `…${text.slice(text.length - (room - 1))}` : `${text.slice(0, room - 1)}…`
}

function flatLine(text: string): string {
  return text.replace(/\s+/g, " ").trim()
}

function oneLine(text: string): string {
  const line = flatLine(text)
  return line.length > 48 ? `${line.slice(0, 48)}…` : line
}

/** Characters a tool payload shows when opened; a write's whole file stays out of the transcript. */
export const PAYLOAD_CHARS = 600

/** The opened payload: pretty JSON, capped by lines and by characters. */
export function payloadBody(args: string): string {
  const text = clip(payloadPreview(args || "{}"))
  return text.length > PAYLOAD_CHARS ? `${text.slice(0, PAYLOAD_CHARS)}…` : text
}

function capResult(text: string): string {
  const lines = text.split("\n")
  if (lines.length <= 15) return text
  return [...lines.slice(0, 14), "...."].join("\n")
}

function clip(text: string): string {
  const lines = text.split("\n")
  if (lines.length <= 8) return text
  return `${lines.slice(0, 8).join("\n")}\n…`
}

function fmtCount(n: number): string {
  if (n < 1000) return String(n)
  if (n < 1_000_000) return `${(n / 1000).toFixed(1)}K`
  return `${(n / 1_000_000).toFixed(1)}M`
}

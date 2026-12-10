import { LocalUsageLane, UsageContext, UsageReader } from "./usage-reader.ts"
import { FormGuard } from "./modes/drafts.ts"
import { Action, Fullscreen, Note } from "./modes/bits.tsx"
import type { SyntaxStyle } from "@opentui/core"
import { useKeyboard, usePaste } from "@opentui/react"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { Approval, approvalKeys, approvalRequest, Chat, type HistoryAccess } from "./chat.tsx"
import { copyStream, copyText, type ClipboardStream } from "./copy.ts"
import { PAGE_BYTES, PAGE_MESSAGES } from "./history.ts"
import { useColumns } from "./columns.ts"
import { forwardKey } from "./keys.ts"
import { OpeningSplash, WarmingSplash, warmSplash } from "./loading.tsx"
import { AgentViewer, agentAt, isRunning, SubagentPanel } from "./modes/subagents.tsx"
import { placeOf, selectedOf } from "./modes/place.ts"
import { nativeMenuInput } from "./modes/bits.tsx"
import type { MenuAction } from "./modes/actions.ts"
import { ModeSurface } from "./modes/surface.tsx"
import { foregroundSession, fullyLoaded, modeName, type RemoteHandoff, type Snapshot } from "./protocol.ts"
import { QuitScreen, quitState } from "./quit.tsx"
import { rewindOf } from "./screens.tsx"
import { RoomScreen } from "./room.tsx"
import { roomRunning, ultraRunning } from "./paths.ts"
import { DaemonLink } from "./socket.ts"
import { SuspendedScreen } from "./suspended.tsx"
import { themeFor, type Theme } from "./theme.ts"
import { Toast, type LocalNotice } from "./toast.tsx"
import { useWarningToasts } from "./runtime-warnings.ts"

export function SessionScreen({
  id,
  initialPalette = "dark",
  syntaxStyle,
  onHome,
  onOpen,
  onExit,
  onRestart,
  onSuspendedExit,
  onRemote,
  onUpdate,
  onRecycle,
  onPalette,
  ctrlC,
  transport,
}: {
  id: string
  initialPalette?: string
  transport?: import("./transport.ts").DaemonTransport
  syntaxStyle: SyntaxStyle
  onHome: () => void
  onOpen: (id: string) => void
  onExit: () => void
  onRestart?: () => void
  onSuspendedExit?: () => void
  onRemote: (remote: RemoteHandoff) => void
  /** Hands the terminal to the launcher to install and reopen `id`. Local sessions only. */
  onUpdate?: (id: string) => void
  /** Hands the terminal to the launcher to reopen `id` without installing. Local sessions only. */
  onRecycle?: (id: string) => void
  onPalette: (name: string) => void
  ctrlC?: { current: () => void }
}) {
  const [attempt, setAttempt] = useState(0)
  const [room, setRoom] = useState(false)
  // /ultra: how the room is entered (the picker's rows ride in the snapshot), and the preset it runs.
  const [ultraEntry, setUltraEntry] = useState<{ preset: string | null; legacy: boolean } | null>(null)
  const [ultraPreset, setUltraPreset] = useState<string | null>(null)
  // The room keeps running after /leave, so the chat shows whether it is still up.
  const [roomOn, setRoomOn] = useState<boolean | string>(false)
  useEffect(() => {
    if (transport?.remote) return
    let dead = false
    const check = () => {
      const probe = ultraPreset ? ultraRunning(ultraPreset, id).then((up) => up ? ultraPreset : false) : roomRunning(id)
      void probe.then((up) => { if (!dead) setRoomOn(up) }).catch(() => {})
    }
    check()
    const timer = setInterval(check, 4000)
    return () => { dead = true; clearInterval(timer) }
  }, [id, room, transport?.remote, ultraPreset])
  const usageReaderRef = useRef<UsageReader | null>(null)
  const [usageReader, setUsageReader] = useState<UsageReader | null>(null)
  useEffect(() => {
    // A remote connection can only use its remote lane; never instantiate a local reader.
    const lane = transport?.remote ? transport.usage : new LocalUsageLane()
    const reader = lane ? new UsageReader(lane) : null
    usageReaderRef.current = reader
    setUsageReader(reader)
    return () => { reader?.dispose(); if (usageReaderRef.current === reader) usageReaderRef.current = null }
  }, [id, transport, attempt])
  const columns = useColumns()
  const [snap, setSnap] = useState<Snapshot | null>(null)
  const [phase, setPhase] = useState<"connecting" | "live" | "error">("connecting")
  const [error, setError] = useState("")
  const [notice, setNotice] = useState<LocalNotice | null>(null)
  const linkRef = useRef<DaemonLink | null>(null)
  const formGuard = useRef(new FormGuard())
  const [leavePrompt, setLeavePrompt] = useState(false)
  const [killArmed, setKillArmed] = useState<number | null>(null)
  const killArmedRef = useRef<number | null>(null)
  const [leaveSelected, setLeaveSelected] = useState(0)
  const [pending, setPending] = useState(0)
  const snapRef = useRef<Snapshot | null>(null)
  const report = useCallback((text: string) => {
    if (!text) {
      setError("")
      return
    }
    // A live session already has the toast row. The connect screen is the only place
    // that still keeps the message, because there is no chat to hang a toast on.
    if (snapRef.current) setNotice({ id: crypto.randomUUID(), text, kind: "error" })
    else setError(text)
  }, [])
  // A runtime warning is a toast, never a line on stderr over the screen.
  useWarningToasts(useCallback((text: string) => setNotice({ id: crypto.randomUUID(), text, kind: "info" }), []))
  const phaseRef = useRef(phase)
  const decision = useRef<string | null>(null)
  const send = useCallback((request: unknown) => {
    const link = linkRef.current
    const current = snapRef.current
    if (phaseRef.current !== "live") return
    if (current && request && typeof request === "object" && ("ApproveTool" in request || "PlanDecision" in request)) {
      const fg = foregroundSession(current)
      if (!fg?.awaiting_approval) return
      const identity = `${fg.id}:${fg.pending_tool_calls[fg.tool_idx]?.id ?? fg.tool_idx}`
      if (decision.current === identity) return
      decision.current = identity
    }
    if (link && current && (placeOf(current.global.mode) === "full" || modeName(current.global.mode) === "Model") && request && typeof request === "object") {
      const r = request as Record<string, unknown>
      let action: MenuAction | null = null
      if (r.MenuSelect) action = { Select: r.MenuSelect as Extract<MenuAction, { Select: unknown }>["Select"] }
      else if (r.MenuReplace) action = { Replace: r.MenuReplace as { field: string; value: string } }
      else if (r.MenuAction) action = r.MenuAction as MenuAction
      else if (r.SendKey) action = { Key: r.SendKey as import("./keys.ts").WireKey }
      if (action) {
        if (!(typeof action === "object" && "Replace" in action)) nativeMenuInput.flush?.()
        if ("Key" in Object(action) && typeof action === "object" && "Key" in action && action.Key.code === "Esc" && formGuard.current.canLeave(current.global.mode) && formGuard.current.dirty(current.global.mode)) {
          setLeaveSelected(0)
          setLeavePrompt(true)
          return
        }
        const tracked = action === "Save"
        if (tracked) {setPending((n) => n+1);setError("")}
        void link.sendMenu(modeName(current.global.mode), action).then((error) => { if (error) report(error) }).finally(() => {if (tracked) setPending((n) => Math.max(0,n-1))})
        return
      }
    }
    link?.send(request)
  }, [])
  const sendTracked = useCallback((request: unknown) => {
    return linkRef.current?.sendTracked(request) ?? Promise.resolve("not connected")
  }, [])
  // One object for the life of the screen; it reads the current link when called.
  const history = useMemo<HistoryAccess>(() => ({
    fetch: (sessionId, at) => linkRef.current?.fetchHistory(sessionId, at).then((page) => page != null) ?? Promise.resolve(false),
    view: (sessionId, view) => linkRef.current?.setView(sessionId, view),
  }), [])
  const copying = useRef(false)

  useEffect(() => {
    let dead = false
    formGuard.current = new FormGuard()
    const link = new DaemonLink(
      (next) => {
        if (dead) return
        if (next) formGuard.current.observe(next.global.mode)
        const fg = next ? foregroundSession(next) : null
        const identity = fg?.awaiting_approval ? `${fg.id}:${fg.pending_tool_calls[fg.tool_idx]?.id ?? fg.tool_idx}` : null
        if (decision.current !== identity) decision.current = null
        snapRef.current = next
        setSnap(next)
        setPhase(next ? "live" : "connecting")
      },
      (control) => {
        if (dead) return
        if (control.kind === "exit") {
          onExit()
          return
        }
        if (control.kind === "disconnect") {
          phaseRef.current = "error"
          setError(control.text)
          setPhase("error")
          return
        }
        if (control.kind === "home") {
          onHome()
          return
        }
        if (control.kind === "open") {
          onOpen(control.id)
          return
        }
        if (control.kind === "new") {
          if (control.kill) link.send("QuitDaemon")
          onOpen(crypto.randomUUID())
          return
        }
        if (control.kind === "select") {
          const current = snapRef.current
          const fg = current ? foregroundSession(current) : null
          if (!fg || copying.current) return
          if (fullyLoaded(fg) || !link.historyWindow) {
            const text = transcriptOf(current)
            if (text) {
              copyText(text)
              setNotice({ id: crypto.randomUUID(), text: "copied the transcript" })
            }
            return
          }
          // Most of the history is on the daemon: stream it page by page to the clipboard.
          const out = copyStream()
          if (!out) {
            report("No clipboard helper could start.")
            return
          }
          copying.current = true
          void streamTranscript(link, fg.id, out)
            .catch(() => "interrupted" as const)
            .then((outcome) => {
              // An interrupted copy must not leave a partial transcript on the clipboard.
              if (outcome === "done") out.end()
              else out.abort()
              copying.current = false
              if (dead) return
              if (outcome === "done") setNotice({ id: crypto.randomUUID(), text: "copied the transcript" })
              else setNotice({ id: crypto.randomUUID(), text: "The transcript copy was interrupted: the history changed or the daemon went away.", kind: "error" })
            })
          return
        }
        if (control.kind === "remote") {
          onRemote(control.remote)
          return
        }
        if (control.kind === "secure") {
          if (transport?.remote) {
            report("/security stays on this machine. Open the session locally to enter the room.")
            return
          }
          link.detach()
          setUltraEntry(null)
          setUltraPreset(null)
          setRoom(true)
          return
        }
        if (control.kind === "ultra") {
          if (transport?.remote) {
            report("/ultra stays on this machine. Open the session locally to enter the room.")
            return
          }
          link.detach()
          setUltraEntry({ preset: control.preset, legacy: control.legacy })
          setRoom(true)
          return
        }
        if (control.kind === "update") {
          if (transport?.remote || !onUpdate) {
            report("/update only works in a local session. On the host, run `koma update`.")
            return
          }
          link.detach()
          onUpdate(id)
          return
        }
        if (control.kind === "error" && control.text) {
          report(control.text)
          if (!snapRef.current) setPhase("error")
        }
      },
      transport,
    )
    link.onDisconnect = () => usageReaderRef.current?.dispose()
    // Domain replies are observable even when no structural snapshot changes.
    link.events.on("ExtensionOpResult", (result) => { if (!dead && !result.ok && result.error) report(result.error) })
    link.events.on("AgentOp", (result) => { if (!dead && !result.ok && result.error) report(result.error) })
    link.events.on("WebSearchValues", (result) => { if (!dead && result.error) report(result.error) })
    link.events.on("Notifications", ({ reply }) => { if (!dead && reply.error) report(reply.error) })
    linkRef.current = link
    void link.start(id).catch((err: unknown) => {
      if (dead) return
      setError(err instanceof Error ? err.message : String(err))
      setPhase("error")
    })
    return () => {
      dead = true
      link.detach()
      if (linkRef.current === link) linkRef.current = null
    }
  }, [id, transport, attempt])

  phaseRef.current = phase

  useEffect(() => {
    const name = snap?.global.palette
    if (name) onPalette(name)
  }, [snap?.global.palette, onPalette])

  const suspendedExit = onSuspendedExit ?? onExit
  const restart = () => {
    linkRef.current?.detach()
    phaseRef.current = "connecting"
    setPhase("connecting")
    snapRef.current = null
    setSnap(null)
    setError("")
    setNotice(null)
    setLeavePrompt(false)
    decision.current = null
    if (onRestart) onRestart()
    else setAttempt((value) => value + 1)
  }

  const interrupt = useCallback(() => {
    if (phaseRef.current !== "live") { suspendedExit(); return }
    if (quitState(snapRef.current?.global.mode)) return
    send({ SendKey: { code: { Char: "c" }, mods: 2 } })
  }, [send, suspendedExit])

  useEffect(() => {
    if (!ctrlC) return
    ctrlC.current = interrupt
    return () => { ctrlC.current = () => {} }
  }, [ctrlC, interrupt])

  const leaveStale = leavePrompt && snap != null && (!formGuard.current.canLeave(snap.global.mode) || !formGuard.current.dirty(snap.global.mode))
  useEffect(() => { if (leaveStale) setLeavePrompt(false) }, [leaveStale])

  const theme = themeFor(snap?.global.palette ?? initialPalette)
  const session = snap ? foregroundSession(snap) : null
  const mode = snap ? modeName(snap.global.mode) : ""
  const quit = snap ? quitState(snap.global.mode) : null
  const rewind = snap ? rewindOf(snap.global.mode) : null
  const warming = snap ? warmSplash(snap.global.mode) : null
  const place = snap ? placeOf(snap.global.mode) : null
  const subagents = !quit && Boolean(snap?.global.subagents_open) && place == null && rewind == null
  const viewer = !quit && snap?.global.agent_viewer != null && place == null && rewind == null
  const menuKeys = place != null || subagents || viewer
  const subagentSel = snap?.global.subagent_sel ?? 0
  useEffect(() => {
    killArmedRef.current = null
    setKillArmed(null)
  }, [subagents, subagentSel])
  const chat = quit != null || mode === "Chat" || rewind != null || place === "overlay" || subagents
  const approval = Boolean(session?.awaiting_approval)
  const busy = Boolean(session && (session.working || session.waiting || session.streaming))
  const [exiting, setExiting] = useState<number | null>(null)
  const dismissNotice = useCallback((noticeId: string) => setNotice((current) => current?.id === noticeId ? null : current), [])
  // Validation text the daemon puts in `status` while a full-screen menu is open. The
  // keyboard path has no other place for it, so it shows in a reserved row.
  const fullName = snap && place === "full" ? mode : null
  const statusBase = useRef<{ mode: string | null; status: string }>({ mode: null, status: "" })
  if (statusBase.current.mode !== fullName) statusBase.current = { mode: fullName, status: snap?.global.status ?? "" }
  const status = snap?.global.status ?? ""
  const slot = pending
    ? "Waiting for daemon\u2026"
    : fullName != null && !busy && status !== "" && status !== statusBase.current.status && status !== notice?.text && !isProgressStatus(status)
      ? status
      : ""
  const slotText = slot.length > columns ? slot.slice(0, Math.max(1, columns - 1)).trimEnd() + "\u2026" : slot
  const slotColor = pending ? theme.info : ERROR_STATUS.test(slot) ? theme.warn : theme.dim

  function chooseQuit(index: number) {
    if (exiting != null) return
    if (index === 2) {
      send({ SendKey: { code: "Esc", mods: 0 } })
      return
    }
    setExiting(index)
    if (index === 0) {
      send("QuitDaemon")
      send("Detach")
      onExit()
      return
    }
    send({ SendKey: { code: "Esc", mods: 0 } })
    send("Detach")
    onExit()
  }

  function moveTo(index: number) {
    if (!snap) return
    const from = selectedOf(snap.global.mode)
    const delta = index - from
    if (delta === 0) {
      if (["Effort", "Skill", "Attachments", "Help"].includes(modeName(snap.global.mode))) send({ SendKey: { code: "Enter", mods: 0 } })
      return
    }
    const code = delta > 0 ? "Down" : "Up"
    const steps = Math.min(Math.abs(delta), 40)
    for (let i = 0; i < steps; i++) send({ SendKey: { code, mods: 0 } })
  }

  function decideLeave(action: MenuAction) {
    setLeavePrompt(false)
    if (snapRef.current) void linkRef.current?.sendMenu(modeName(snapRef.current.global.mode), action).then((error) => { if (error) report(error) })
  }

  usePaste((event) => {
    if (room) return
    if (quit || exiting != null || approval && !warming) { event.preventDefault(); event.stopPropagation() }
  })

  useKeyboard((key) => {
    if (key.eventType === "release" || phase === "error" || room) return
    if (exiting != null) { key.preventDefault(); key.stopPropagation(); return }
    if ((key.ctrl && key.name === "c") || key.sequence === "\u0003" || key.name === "ctrl+c") {
      interrupt()
      return
    }
    if (phase !== "live") {
      if (key.name === "escape") onHome()
      return
    }
    if (approval && !quit && !warming && phase === "live") {
      key.preventDefault()
      key.stopPropagation()
      const name = key.name.toLowerCase()
      const call = session?.pending_tool_calls[session.tool_idx]
      const plan = call?.function.name === "plan_ready" || call?.function.name === "mission_ready"
      if (session && (name === "y" || name === "n" || name === "escape" || plan && name === "a")) {
        send(approvalRequest(session, name === "escape" ? "n" : name))
      } else if (!key.ctrl && !key.meta && APPROVAL_PASS.has(name)) {
        // Scroll and button keys go to the card only; the composer and any screen under it never see them.
        approvalKeys.current?.(name, Boolean(key.shift))
      }
      return
    }
    if (leavePrompt && !approval && !quit) {
      if (typeof key.preventDefault === "function") key.preventDefault()
      if (key.name === "escape") setLeavePrompt(false)
      else if (key.name === "tab") setLeaveSelected((n)=>(n+(key.shift?2:1))%3)
      else if (key.name === "left") setLeaveSelected((n)=>(n+2)%3)
      else if (key.name === "right") setLeaveSelected((n)=>(n+1)%3)
      else if (key.name === "s") decideLeave("Save")
      else if (key.name === "d") decideLeave({Key:{code:"Esc",mods:0}})
      else if (["enter","return"].includes(key.name)) {
        if (leaveSelected===2) setLeavePrompt(false)
        else decideLeave(leaveSelected===0 ? "Save" : {Key:{code:"Esc",mods:0}})
      }
      return
    }
    if (warming && phase === "live" && !quit && key.name === "escape") {
      if (typeof key.preventDefault === "function") key.preventDefault()
      send({ SendKey: { code: "Esc", mods: 0 } })
      return
    }
    if (rewind && phase === "live" && !quit) {
      const prevent = () => {
        if (typeof key.preventDefault === "function") key.preventDefault()
      }
      if (key.name === "up") {
        prevent()
        send({ SendKey: { code: "Up", mods: 0 } })
      } else if (key.name === "down") {
        prevent()
        send({ SendKey: { code: "Down", mods: 0 } })
      } else if (key.name === "pageup") {
        prevent()
        for (let i = 0; i < 10; i++) send({ SendKey: { code: "Up", mods: 0 } })
      } else if (key.name === "pagedown") {
        prevent()
        for (let i = 0; i < 10; i++) send({ SendKey: { code: "Down", mods: 0 } })
      } else if (key.name === "home" || key.name === "end") {
        prevent()
        const code = key.name === "home" ? "Up" : "Down"
        for (let i = 0; i < Math.min(200, rewind.entries.length); i++) send({ SendKey: { code, mods: 0 } })
      } else if (key.name === "escape") {
        prevent()
        send({ SendKey: { code: "Esc", mods: 0 } })
      } else if (key.name === "return" || key.name === "enter") {
        prevent()
        send({ SendKey: { code: "Enter", mods: 0 } })
      }
      return
    }
    if (menuKeys && phase === "live" && !quit) {
      if (subagents && !viewer) {
        const armedAt = killArmedRef.current
        const arm = (value: number | null) => { killArmedRef.current = value; setKillArmed(value) }
        const prevent = () => { if (typeof key.preventDefault === "function") key.preventDefault() }
        const sel = snapRef.current?.global.subagent_sel ?? 0
        const target = agentAt(foregroundSession(snapRef.current!)?.subagents, sel)
        if (key.ctrl && key.name === "x") {
          prevent()
          if (armedAt == null && isRunning(target)) arm(sel)
          else if (armedAt != null) arm(null)
          return
        }
        if (armedAt != null && (armedAt !== sel || !isRunning(target))) arm(null)
        else if (armedAt != null) {
          if (key.name === "escape") { prevent(); arm(null); return }
          if (key.name === "return" || key.name === "enter" || key.name === "y") {
            prevent()
            arm(null)
            send({ SendKey: { code: { Char: "x" }, mods: 2 } })
            return
          }
          arm(null)
        }
      }
      if (modeName(snapRef.current?.global.mode) === "Usage" && ["left", "right", "up", "down", "home", "end", "pageup", "pagedown", "r"].includes(key.name)) return
      if (nativeMenuInput.listNavigation && modeName(snapRef.current?.global.mode) === "Model" && (key.name === "pageup" || key.name === "pagedown")) {
        if (typeof key.preventDefault === "function") key.preventDefault()
        for (let i = 0; i < 4; i++) send({ SendKey: { code: key.name === "pageup" ? "Up" : "Down", mods: 0 } })
        return
      }
      if (nativeMenuInput.current) {
        const navigation = ["escape", "tab", "return", "enter"].includes(key.name) || nativeMenuInput.multiline && key.ctrl && key.name === "x" || nativeMenuInput.listNavigation && (["up", "down"].includes(key.name) || key.ctrl && ["r", "x", "f"].includes(key.name))
        if (!navigation || nativeMenuInput.multiline && ["return", "enter", "tab"].includes(key.name)) return
      }
      if (typeof key.preventDefault === "function") key.preventDefault()
      const wire = forwardKey(key)
      if (wire) send({ SendKey: wire })
      return
    }
    if (quit && phase === "live") {
      if (exiting != null) return
      if (key.name === "left") send({ SendKey: { code: "Left", mods: 0 } })
      else if (key.name === "right") send({ SendKey: { code: "Right", mods: 0 } })
      else if (key.name === "tab" && key.shift) send({ SendKey: { code: "BackTab", mods: 0 } })
      else if (key.name === "tab") send({ SendKey: { code: "Tab", mods: 0 } })
      else if (key.name === "k") chooseQuit(0)
      else if (key.name === "d") chooseQuit(1)
      else if (key.name === "escape") chooseQuit(2)
      else if (key.name === "return" || key.name === "enter") chooseQuit(quit.selected)
      return
    }
    if (phase !== "live" || !chat) {
      if (key.name === "escape") onHome()
      return
    }
  })

  // Every hook above runs on every render. Returning earlier changes the hook count
  // and React throws "Rendered fewer hooks than expected" the moment `room` turns on.
  if (room) {
    const entry = ultraEntry ? { ...ultraEntry, cards: snapRef.current?.global.ultra_presets ?? [] } : undefined
    return <RoomScreen id={id} theme={theme} syntaxStyle={syntaxStyle} ctrlC={ctrlC} entry={entry} onPreset={(p) => setUltraPreset(p)} onLeave={() => { setRoom(false); setAttempt((n) => n + 1) }} />
  }
  if (phase === "connecting") {
    return <OpeningSplash theme={theme} escBack />
  }
  if (phase === "error") {
    return <SuspendedScreen error={error} theme={theme} onRestart={restart} onExit={suspendedExit} />
  }
  if (!snap) return null
  if (warming) {
    return <WarmingSplash theme={theme} warm={warming} />
  }
  if (leavePrompt && !approval && !quit) {
    return <Fullscreen title="Unsaved changes" theme={theme} hint={<box flexDirection="row"><Action label="Save (s)" primary={leaveSelected === 0} theme={theme} onPress={() => decideLeave("Save")} /><Action label="Discard (d)" primary={leaveSelected === 1} theme={theme} onPress={() => decideLeave({ Key: { code: "Esc", mods: 0 } })} /><Action label="Keep editing (esc)" primary={leaveSelected === 2} theme={theme} onPress={() => setLeavePrompt(false)} /></box>}><Note text="Save these changes before leaving?" color={theme.warn} theme={theme} /></Fullscreen>
  }
  if (place === "full") {
    return <box flexDirection="column" flexGrow={1} minHeight={0}><Notices snap={snap} notice={notice} theme={theme} onDismiss={dismissNotice} top={1} />{slot ? <box position="absolute" top={0} left={0} right={0} height={1} zIndex={40}><text wrapMode="none" fg={slotColor}>{slotText}</text></box> : null}<UsageContext.Provider value={usageReader && linkRef.current?.usageReader ? { reader: usageReader, session: id } : null}><ModeSurface mode={snap.global.mode} theme={theme} columns={columns} onMove={moveTo} disabled={approval} send={approval ? () => {} : send} /></UsageContext.Provider>{approval && session ? <Approval session={session} theme={theme} send={send} /> : null}</box>
  }
  if (viewer) {
    return <box flexDirection="column" flexGrow={1} minHeight={0}><Notices snap={snap} notice={notice} theme={theme} onDismiss={dismissNotice} /><AgentViewer agent={agentAt(session?.subagents, snap.global.agent_viewer)} theme={theme} />{approval && session ? <Approval session={session} theme={theme} send={send} /> : null}</box>
  }
  if (!chat) {
    return <box flexDirection="column" flexGrow={1} minHeight={0}><Notices snap={snap} notice={notice} theme={theme} onDismiss={dismissNotice} /><OtherMode name={mode} theme={theme} note="" />{approval && session ? <Approval session={session} theme={theme} send={send} /> : null}</box>
  }
  const overlay = place === "overlay"
    ? <ModeSurface mode={snap.global.mode} theme={theme} columns={columns} onMove={moveTo} send={send} />
    : subagents
      ? (
        <SubagentPanel
          agents={session?.subagents ?? []}
          pending={session?.pending_subagents ?? []}
          selected={snap.global.subagent_sel}
          theme={theme}
          armed={killArmed != null && killArmed === snap.global.subagent_sel && isRunning(agentAt(session?.subagents, snap.global.subagent_sel))}
          onMove={(index) => {
            if (index >= (session?.subagents ?? []).length) return
            const from = snap.global.subagent_sel
            const delta = index - from
            if (delta === 0) return
            const code = delta > 0 ? "Down" : "Up"
            for (let i = 0; i < Math.min(Math.abs(delta), 40); i++) send({ SendKey: { code, mods: 0 } })
          }}
        />
      )
      : null
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg}>
      <Chat
        snap={snap}
        theme={theme}
        syntaxStyle={syntaxStyle}
        focused={!quit && exiting == null && !approval && !rewind && !menuKeys}
        rewind={rewind}
        overlay={overlay}
        modalOverlay={quit ? <QuitScreen state={quit} theme={theme} exiting={exiting} onPick={chooseQuit} /> : null}
        notice={notice}
        onNoticeDismiss={() => setNotice((current) => current?.id === notice?.id ? null : current)}
        send={send}
        sendTracked={sendTracked}
        onFlushError={report}
        roomOn={roomOn}
        history={history}
        onRecycle={onRecycle && !transport?.remote ? (sessionId) => { linkRef.current?.detach(); onRecycle(sessionId) } : undefined}
      />
    </box>
  )
}

/**
 * Write the user and assistant text of `sessionId`'s whole history to `out`, joined by
 * blank lines as `transcriptOf` does, one daemon page at a time. No page is stored, and
 * each goes before the next is asked for. Stops as "interrupted" when the history epoch
 * changes (a rewind or resync rewrote it) or the daemon does not answer.
 */
export async function streamTranscript(
  link: Pick<DaemonLink, "readHistory">,
  sessionId: string,
  out: Pick<ClipboardStream, "write">,
): Promise<"done" | "interrupted"> {
  let at = 0
  let epoch: number | null = null
  let first = true
  for (;;) {
    const page = await link.readHistory(sessionId, { after: at }, { maxMessages: PAGE_MESSAGES, maxBytes: PAGE_BYTES })
    if (!page) return "interrupted"
    if (epoch == null) epoch = page.history_epoch
    if (page.history_epoch !== epoch) return "interrupted"
    let chunk = ""
    // A page never opens on a tool result, so it may start before `at`: skip what was written.
    page.messages.forEach((message, i) => {
      if (page.from_index + i < at) return
      if (message.role !== "user" && message.role !== "assistant") return
      if (message.content.trim().length === 0) return
      chunk += first ? message.content : "\n\n" + message.content
      first = false
    })
    const next = page.from_index + page.messages.length
    if (chunk) await out.write(chunk)
    if (page.messages.length === 0 || next >= page.total) return "done"
    if (next <= at) return "interrupted"
    at = next
  }
}

function transcriptOf(snap: Snapshot | null): string {
  const session = snap ? foregroundSession(snap) : null
  if (!session) return ""
  return session.messages
    .filter((row) => row.role === "user" || row.role === "assistant")
    .map((row) => row.content)
    .filter((text) => text.trim().length > 0)
    .join("\n\n")
}

/** Turn-progress text the daemon keeps in `status`; it is not validation. */
/**
 * Keys the approval card itself handles: scrolling its detail and moving or committing its
 * highlighted button. Every other key is stopped by the approval branch.
 */
const APPROVAL_PASS: ReadonlySet<string> = new Set(["up", "down", "pageup", "pagedown", "home", "end", "tab", "left", "right", "return", "enter"])

const ERROR_STATUS = /required|failed|cannot|can't|error|invalid|not found|unable|denied/i
function isProgressStatus(text: string): boolean {
  return text === "thinking" || text === "ready" || text.startsWith("running ") || text.startsWith("fetching")
}

/**
 * The daemon toast and the local notice for screens that have no chat to hang them on.
 * Drawn over the top rows (below `top`) so a notice never moves the content below it.
 */
function Notices({ snap, notice, theme, onDismiss, top = 0 }: { snap: Snapshot; notice: LocalNotice | null; theme: Theme; onDismiss: (id: string) => void; top?: number }) {
  const toast = snap.global.toast
  if (!toast && !notice) return null
  return <box position="absolute" top={top} left={0} right={0} zIndex={50} flexDirection="column">
    {toast ? <Toast key={`daemon:${snap.global.toast_event_id ?? toast.join(":")}`} id={snap.global.toast_event_id ?? toast.join(":")} kind={toast[0]} text={toast[1]} theme={theme} hidden={notice != null} /> : null}
    {notice ? <Toast key={`local:${notice.id}`} id={notice.id} kind={notice.kind ?? "error"} text={notice.text} theme={theme} onDismiss={() => onDismiss(notice.id)} /> : null}
  </box>
}

function OtherMode({ name, theme, note }: { name: string; theme: Theme; note: string }) {
  return (
    <box flexDirection="column" flexGrow={1} padding={1} gap={1} backgroundColor={theme.bg}>
      <text fg={theme.accent}>{name}</text>
      <text>This screen is still on koma legacy.</text>
      {note ? <text fg={theme.warn}>{note}</text> : null}
      <text fg={theme.dim}>esc home</text>
    </box>
  )
}

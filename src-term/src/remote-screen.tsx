import type { SyntaxStyle } from "@opentui/core"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import { useEffect, useRef, useState } from "react"
import { Action, Fullscreen, InputField, Lines, Note, PaneTabs, Panel, fitSegments, nativeMenuInput, type HintSegment, type Line } from "./modes/bits.tsx"
import { age } from "./hub.tsx"
import { RemoteBridge, type RemoteEvent, type RemoteSession } from "./remote.ts"
import type { RemoteHandoff } from "./protocol.ts"
import { SessionScreen } from "./session.tsx"
import { SuspendedScreen } from "./suspended.tsx"
import type { Theme } from "./theme.ts"
import { parentOf } from "./remote-path.ts"

const NEW_ROW = "\u0000new-session"
type Stage = "progress" | "auth" | "sessions" | "directories" | "live" | "error"
type Group = "live" | "history"
// Same tabs and wording as the local hub: live sessions are "Cooking".
const GROUPS: { id: Group; label: string }[] = [{ id: "live", label: "Cooking" }, { id: "history", label: "History" }]
export function RemoteScreen({ remote, theme, palette = "dark", syntaxStyle, onHome, onExit, onRemote, onPalette, ctrlC }: {
  remote: RemoteHandoff; theme: Theme; palette?: string; syntaxStyle: SyntaxStyle; onHome: () => void; onExit: () => void; onRemote: (remote: RemoteHandoff) => void; onPalette: (palette: string) => void; ctrlC: { current: () => void }
}) {
  const { width: columns } = useTerminalDimensions()
  const resumeId = useRef(remote.sessionId)
  const bridge = useRef<RemoteBridge | null>(null)
  const [attempt, setAttempt] = useState(0)
  const [stage, setStage] = useState<Stage>("progress")
  const [progress, setProgress] = useState("Authenticating")
  const [error, setError] = useState("")
  const [password, setPassword] = useState("")
  const [sessions, setSessions] = useState<{ live: RemoteSession[]; history: RemoteSession[] }>({ live: [], history: [] })
  const [group, setGroup] = useState<"live" | "history">("live")
  const [selected, setSelected] = useState<string | null>(null)
  const [path, setPath] = useState("/")
  const [loadedPath, setLoadedPath] = useState("/")
  const [dirs, setDirs] = useState<string[]>([])
  const [directoryPending,setDirectoryPending]=useState(false)
  const [dirSel, setDirSel] = useState(0)
  const [directoryFocus, setDirectoryFocus] = useState(false)
  const [sessionId, setSessionId] = useState("")
  const [armed, setArmed] = useState<{ id: string; name: string; group: "live" | "history" } | null>(null)
  const [exitArmed, setExitArmed] = useState(false)
  useEffect(() => {
    let dead = false
    const link = new RemoteBridge((event: RemoteEvent) => {
      if (dead) return
      if (event === "Disconnected") return
      if ("Progress" in event) { setProgress(event.Progress.stage); setStage("progress") }
      else if ("AuthRequired" in event) { setPassword(""); setError(event.AuthRequired.error || ""); setStage("auth") }
      else if ("Sessions" in event) { setSessions(event.Sessions); setStage("sessions"); setError("") }
      else if ("Directories" in event) { setPath(event.Directories.path); setLoadedPath(event.Directories.path); setDirectoryPending(false);setDirs(event.Directories.entries); setDirSel(0); setStage("directories"); setError("") }
      else if ("Connected" in event) { resumeId.current = event.Connected.session_id; setSessionId(event.Connected.session_id); setStage("live"); setError("") }
      else if ("ConnectionLost" in event) { setError(event.ConnectionLost.message); setStage("error"); link.dispose() }
      else if ("Error" in event) { setDirectoryPending(false);setError(event.Error.message); setStage((old) => old === "sessions" || old === "directories" ? old : "error") }
    })
    bridge.current = link
    setStage("progress")
    link.start({ ...remote, sessionId: resumeId.current })
    return () => { dead = true; link.dispose(); if (bridge.current === link) bridge.current = null }
  }, [remote, attempt])
  useEffect(() => {
    if (stage !== "sessions") return
    const timer = setInterval(() => bridge.current?.command("Sessions"), 2000)
    return () => clearInterval(timer)
  }, [stage])
  useEffect(() => {
    if (stage === "live") return
    ctrlC.current = stage === "error" ? onExit : armExit
    return () => { ctrlC.current = () => {} }
  }, [stage, ctrlC, onExit])
  useEffect(() => { if (stage === "live" || stage === "error") setExitArmed(false) }, [stage])
  // An armed target that vanished (killed elsewhere) is no longer armed.
  useEffect(() => { if (armed && !sessions[armed.group].some((s) => s.session_id === armed.id)) setArmed(null) }, [sessions, armed])
  const restart = () => { bridge.current?.dispose(); setStage("progress"); setError(""); setAttempt((value) => value + 1) }
  // Ctrl+C and SIGINT arm a confirmation; a second one confirms.
  const exitState = useRef(false)
  exitState.current = exitArmed
  const armExit = () => { if (exitState.current) onExit(); else { exitState.current = true; setExitArmed(true) } }
  const real = sessions[group]
  const list = group === "live" ? [{ session_id: NEW_ROW } as RemoteSession, ...real] : real
  const index = Math.max(0, list.findIndex((s) => s.session_id === selected))
  const current = list[index]?.session_id === NEW_ROW ? undefined : list[index]
  const goHub = () => { bridge.current?.command("Disconnect"); bridge.current?.command("Sessions"); setStage("progress"); setProgress("Loading sessions") }
  const open = (id: string | null, cwd: string | null = null) => { setArmed(null); bridge.current?.command({ Open: { session_id: id, cwd } }); setStage("progress"); setProgress("Connecting") }
  const authenticate = () => { bridge.current?.command({ Password: { value: password } }); setError(""); setPassword(""); setStage("progress"); setProgress("Authenticating") }
  const loadDirs = (value: string) => { setArmed(null); bridge.current?.command({ Directories: { path: value } }); setDirectoryPending(true);setStage("directories"); setProgress("Listing remote directories") }
  const pickGroup = (next: Group) => { setGroup(next); setArmed(null) }
  const toggleGroup = () => pickGroup(group === "live" ? "history" : "live")
  // Enter and a click on Open folder do the same thing: an edited path loads first,
  // then the highlighted folder, else the current folder reloads.
  const openFolder = () => { if (!directoryFocus && path !== loadedPath) loadDirs(path); else if (dirs[dirSel]) loadDirs(dirs[dirSel]!); else loadDirs(path) }
  const backToSessions = () => { bridge.current?.command("Sessions"); setDirectoryPending(false); setStage("sessions") }
  const remove = () => {
    if (!current) return
    if (!armed || armed.id !== current.session_id || armed.group !== group) { setArmed({ id: current.session_id, name: current.name || current.session_id, group }); return }
    bridge.current?.command(armed.group === "live" ? { Kill: { session_id: armed.id } } : { Delete: { session_id: armed.id } })
    setArmed(null)
  }
  const pathWasEmpty = useRef(false)
  useKeyboard((key) => {
    // Remember whether the path field was empty before this key edits it.
    if (key.eventType !== "release") pathWasEmpty.current = (nativeMenuInput.current?.plainText ?? "") === ""
    if (key.eventType === "release" || stage === "live" || stage === "error") return
    if (key.ctrl && key.name === "c" || key.sequence === "\u0003" || key.name === "ctrl+c") { armExit(); return }
    if (exitArmed) {
      if (key.name === "escape") setExitArmed(false)
      else if (["return", "enter"].includes(key.name)) onExit()
      return
    }
    if (key.name === "escape") { if (armed && stage === "sessions") setArmed(null); else if (stage === "directories") backToSessions(); else onHome(); return }
    if (key.name === "tab") { if (stage === "sessions") toggleGroup(); else if (stage === "directories") setDirectoryFocus((old) => !old); return }
    if (stage === "directories" && key.ctrl && key.name === "s") { open(null, loadedPath); return }
    if (stage === "directories" && key.name === "backspace" && !key.ctrl && !key.meta && (nativeMenuInput.current ? pathWasEmpty.current : true)) { loadDirs(parentOf(loadedPath)); return }
    // Up/Down move the folder highlight whichever box has focus; the path field is one line.
    if (nativeMenuInput.current && !["return", "enter"].includes(key.name) && !(stage === "directories" && ["up", "down"].includes(key.name))) return
    if (["return", "enter"].includes(key.name)) {
      if (stage === "auth") authenticate()
      else if (armed && stage === "sessions") remove()
      else if (stage === "sessions" && list[index]?.session_id === NEW_ROW) loadDirs("/")
      else if (stage === "sessions" && current) open(current.session_id)
      else if (stage === "directories") openFolder()
    }
    if (stage === "sessions" && (key.name === "up" || key.name === "down")) { setSelected(list[Math.max(0, Math.min(list.length - 1, index + (key.name === "down" ? 1 : -1)))]?.session_id ?? null); setArmed(null) }
    if (stage === "sessions" && key.ctrl && key.name === "n") loadDirs("/")
    if (stage === "sessions" && key.ctrl && key.name === "x") remove()
    if (stage === "directories" && ["up", "down"].includes(key.name)) setDirSel((old) => Math.max(0, Math.min(dirs.length - 1, old + (key.name === "down" ? 1 : -1))))
  })
  if (stage === "error") return <SuspendedScreen error={error} theme={theme} onRestart={restart} onExit={onExit} />
  if (stage === "live" && bridge.current) return <SessionScreen key={sessionId} id={sessionId} initialPalette={palette} transport={bridge.current.transport} syntaxStyle={syntaxStyle} onHome={goHub} onOpen={(id) => open(id)} onExit={onHome} onRestart={restart} onSuspendedExit={onExit} onRemote={onRemote} onPalette={onPalette} ctrlC={ctrlC} />
  const act = (fn: () => void) => () => { setExitArmed(false); exitState.current = false; fn() }
  const cancelArm = () => { if (exitArmed) { setExitArmed(false); exitState.current = false } else setArmed(null) }
  const confirming = exitArmed || (armed !== null && stage === "sessions")
  const isNew = list[index]?.session_id === NEW_ROW
  // One footer row: segments drop by priority instead of wrapping (as in the hub).
  // The App root pads every screen by 2 columns on each side.
  const showParent = (directoryFocus || path === "") && parentOf(loadedPath) !== loadedPath
  const segments: HintSegment[] = stage === "auth" ? [{ id: "auth", label: "Authenticate (enter)", drop: 9 }, { id: "back", label: "Back (esc)", drop: 8 }]
    : stage === "sessions" ? [
      { id: "switch", label: "Switch (tab)", drop: 2 },
      ...(current ? [{ id: "open", label: "Open (enter)", drop: 6 }] : []),
      { id: "new", label: "New session (ctrl+n)", drop: 3 },
      ...(current ? [{ id: "stop", label: group === "live" ? "Stop (ctrl+x)" : "Delete (ctrl+x)", drop: 4 }] : []),
      { id: "back", label: "Back (esc)", drop: 5 },
    ]
    : stage === "directories" ? [
      ...(dirs.length > 0 || path !== loadedPath ? [{ id: "open", label: "Open folder (enter)", drop: 3 }] : []),
      ...(showParent ? [{ id: "parent", label: "Parent (backspace)", drop: 2 }] : []),
      { id: "select", label: "Select folder (ctrl+s)", drop: 5 },
      { id: "focus", label: directoryFocus ? "Path (tab)" : "List (tab)", drop: 1 },
      { id: "back", label: "Back (esc)", drop: 6 },
    ]
    : [{ id: "back", label: "Back (esc)", drop: 6 }]
  const kept = fitSegments(segments, columns - 4)
  const press: Record<string, () => void> = {
    auth: authenticate,
    switch: toggleGroup,
    open: stage === "directories" ? openFolder : () => { if (isNew) loadDirs("/"); else if (current) open(current.session_id) },
    new: () => loadDirs("/"),
    stop: remove,
    parent: () => loadDirs(parentOf(loadedPath)),
    select: () => open(null, loadedPath),
    focus: () => setDirectoryFocus((old) => !old),
    back: () => { if (stage === "directories") backToSessions(); else onHome() },
  }
  // The armed question sits on the footer row with its buttons, as in the hub.
  const question = exitArmed ? "Exit koma?" : armed ? `${armed.group === "live" ? "Stop" : "Delete"} ${armed.name.slice(0, 24)} (${armed.id.slice(0, 8)})?` : ""
  const actions = <box flexDirection="row" flexShrink={0}>
    {confirming ? <>
      <box paddingLeft={1} paddingRight={1} flexShrink={1} minWidth={0}><text fg={theme.warn} wrapMode="none">{question}</text></box>
      <Action label="Confirm (enter)" primary theme={theme} onPress={() => { if (exitArmed) onExit(); else remove() }} />
      <Action label="Cancel (esc)" theme={theme} onPress={cancelArm} />
    </> : segments.filter((seg) => kept.has(seg.id)).map((seg) => <Action key={seg.id} label={seg.label} primary={seg.id === "auth" || seg.id === "select"} theme={theme} onPress={seg.id === "back" ? press.back! : act(press[seg.id]!)} />)}
  </box>
  // Same row shape as the hub: name left, then detail and badge right-aligned.
  const rows: Line[] = list.map((s): Line => s.session_id === NEW_ROW ? { label: "+ New session", color: "accent", split: true }
    : group === "live" ? { split: true, label: s.name || s.session_id.slice(0, 8), detail: `${s.pwd} · ${s.session_id.slice(0, 8)}`, badge: { text: s.working ? "working" : "ready", role: s.working ? "success" : "info" } }
    : { split: true, label: s.name || s.session_id.slice(0, 8), detail: [s.pwd, age(s.updated_at ?? 0), s.session_id.slice(0, 8)].filter(Boolean).join(" · ") })
  return <Fullscreen title={`Remote / ${remote.target}`} hint={actions} theme={theme}>
    {error ? <Note text={error} color={theme.error} theme={theme} /> : null}
    {stage === "progress" ? <Note text={progress} color={theme.info} theme={theme} /> : null}
    {stage === "auth" ? <InputField key={`password-${attempt}`} label="SSH password" value="" active={!exitArmed} secret onChange={setPassword} theme={theme} /> : null}
    {stage === "sessions" ? <><PaneTabs<Group> tabs={GROUPS} active={group} theme={theme} onPick={(next) => { setExitArmed(false); exitState.current = false; pickGroup(next) }} />
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}><Panel key={group} title={`${group === "live" ? "Cooking" : "History"} · ${real.length}`} hot theme={theme}>{group === "history" && real.length === 0 ? <text fg={theme.dim}> No saved sessions</text> : <Lines rows={rows} selected={index} onPress={(i) => { setExitArmed(false); exitState.current = false; setArmed(null); setSelected(list[i]!.session_id); if (list[i]!.session_id === NEW_ROW) loadDirs("/") }} theme={theme} />}</Panel></box></> : null}
    {stage === "directories" ? <>{directoryPending ? <Note text="Listing remote directories…" color={theme.info} theme={theme} /> : null}<InputField key={loadedPath} field="directory" label="Remote working directory" value={path} active={!directoryFocus && !exitArmed} onChange={setPath} theme={theme} /><Panel title="Directories" hot={directoryFocus && !exitArmed} theme={theme}><Lines rows={dirs.map((label) => ({ label }))} selected={dirSel} theme={theme} onPress={(i) => { setExitArmed(false); exitState.current = false; setDirSel(i); loadDirs(dirs[i]!) }} /></Panel></> : null}
  </Fullscreen>
}

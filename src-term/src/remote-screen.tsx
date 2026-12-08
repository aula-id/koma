import type { SyntaxStyle } from "@opentui/core"
import { useKeyboard } from "@opentui/react"
import { useEffect, useRef, useState } from "react"
import { Action, Fullscreen, InputField, Lines, Note, Panel, nativeMenuInput, type Line } from "./modes/bits.tsx"
import { RemoteBridge, type RemoteEvent, type RemoteSession } from "./remote.ts"
import type { RemoteHandoff } from "./protocol.ts"
import { SessionScreen } from "./session.tsx"
import { SuspendedScreen } from "./suspended.tsx"
import type { Theme } from "./theme.ts"
import { parentOf } from "./remote-path.ts"

const NEW_ROW = "\u0000new-session"
type Stage = "progress" | "auth" | "sessions" | "directories" | "live" | "error"
export function RemoteScreen({ remote, theme, palette = "dark", syntaxStyle, onHome, onExit, onRemote, onPalette, ctrlC }: {
  remote: RemoteHandoff; theme: Theme; palette?: string; syntaxStyle: SyntaxStyle; onHome: () => void; onExit: () => void; onRemote: (remote: RemoteHandoff) => void; onPalette: (palette: string) => void; ctrlC: { current: () => void }
}) {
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
  const toggleGroup = () => { setGroup((g) => g === "live" ? "history" : "live"); setArmed(null) }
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
    if (key.name === "escape") { if (armed && stage === "sessions") setArmed(null); else if (stage === "directories") { bridge.current?.command("Sessions"); setDirectoryPending(false); setStage("sessions") } else onHome(); return }
    if (key.name === "tab") { if (stage === "sessions") toggleGroup(); else if (stage === "directories") setDirectoryFocus((old) => !old); return }
    if (stage === "directories" && key.ctrl && key.name === "s") { open(null, loadedPath); return }
    if (stage === "directories" && key.name === "backspace" && !key.ctrl && !key.meta && (nativeMenuInput.current ? pathWasEmpty.current : true)) { loadDirs(parentOf(loadedPath)); return }
    if (nativeMenuInput.current && !["return", "enter"].includes(key.name)) return
    if (["return", "enter"].includes(key.name)) {
      if (stage === "auth") authenticate()
      else if (armed && stage === "sessions") remove()
      else if (stage === "sessions" && list[index]?.session_id === NEW_ROW) loadDirs("/")
      else if (stage === "sessions" && current) open(current.session_id)
      else if (stage === "directories") { if (!directoryFocus && path !== loadedPath) loadDirs(path); else if (dirs[dirSel]) loadDirs(dirs[dirSel]!); else loadDirs(path) }
    }
    if (stage === "sessions" && (key.name === "up" || key.name === "down")) { setSelected(list[Math.max(0, Math.min(list.length - 1, index + (key.name === "down" ? 1 : -1)))]?.session_id ?? null); setArmed(null) }
    if (stage === "sessions" && key.ctrl && key.name === "x") remove()
    if (stage === "directories" && directoryFocus && ["up", "down"].includes(key.name)) setDirSel((old) => Math.max(0, Math.min(dirs.length - 1, old + (key.name === "down" ? 1 : -1))))
  })
  if (stage === "error") return <SuspendedScreen error={error} theme={theme} onRestart={restart} onExit={onExit} />
  if (stage === "live" && bridge.current) return <SessionScreen key={sessionId} id={sessionId} initialPalette={palette} transport={bridge.current.transport} syntaxStyle={syntaxStyle} onHome={goHub} onOpen={(id) => open(id)} onExit={onHome} onRestart={restart} onSuspendedExit={onExit} onRemote={onRemote} onPalette={onPalette} ctrlC={ctrlC} />
  const act = (fn: () => void) => () => { setExitArmed(false); exitState.current = false; fn() }
  const cancelArm = () => { if (exitArmed) { setExitArmed(false); exitState.current = false } else setArmed(null) }
  const confirming = exitArmed || (armed !== null && stage === "sessions")
  const actions = <box flexDirection="column" flexShrink={0}>{exitArmed ? <Note text="Exit koma? Confirm (enter) · Cancel (esc)" color={theme.warn} theme={theme} /> : null}<box flexDirection="row" flexWrap="wrap" flexShrink={0}>
    {confirming ? <>
      <Action label={exitArmed ? "Confirm (enter)" : `Confirm ${armed!.group === "live" ? "kill" : "delete"} (enter)`} primary theme={theme} onPress={() => { if (exitArmed) onExit(); else remove() }} />
      <Action label="Cancel (esc)" theme={theme} onPress={cancelArm} />
    </> : <>
    {stage === "auth" ? <Action label="Authenticate (enter)" primary theme={theme} onPress={act(authenticate)} /> : null}
    {stage === "sessions" ? <><Action label="Open (enter)" theme={theme} onPress={act(() => { if (list[index]?.session_id === NEW_ROW) loadDirs("/"); else if (current) open(current.session_id) })} /><Action label="New session" theme={theme} onPress={act(() => loadDirs("/"))} /><Action label={group === "live" ? "History (tab)" : "Live (tab)"} theme={theme} onPress={act(toggleGroup)} /><Action label={group === "live" ? "Kill (ctrl+x)" : "Delete (ctrl+x)"} theme={theme} onPress={act(remove)} /></> : null}
    {stage === "directories" ? <><Action label="Open folder (enter)" theme={theme} onPress={act(() => { if (path !== loadedPath || !dirs[dirSel]) loadDirs(path); else loadDirs(dirs[dirSel]!) })} /><Action label="Parent (backspace)" theme={theme} onPress={act(() => loadDirs(parentOf(loadedPath)))} /><Action label="Select folder (ctrl+s)" primary theme={theme} onPress={act(() => open(null, loadedPath))} /><Action label="List / path (tab)" theme={theme} onPress={act(() => setDirectoryFocus((old) => !old))} /></> : null}
    <Action label="Back (esc)" theme={theme} onPress={() => { if (stage === "directories") { bridge.current?.command("Sessions"); setDirectoryPending(false); setStage("sessions") } else onHome() }} />
    </>}
  </box></box>
  const rows: Line[] = list.map((s): Line => s.session_id === NEW_ROW ? { label: "+ New session", color: "accent" } : ({ label: s.name || s.session_id, detail: `${s.pwd} · ${s.session_id.slice(0, 8)}`, badge: { text: s.working ? "working" : group === "live" ? "ready" : "saved", role: s.working ? "success" : "info" } }))
  return <Fullscreen title={`Remote / ${remote.target}`} hint={actions} theme={theme}>
    {error ? <Note text={error} color={theme.error} theme={theme} /> : null}
    {stage === "progress" ? <Note text={progress} color={theme.info} theme={theme} /> : null}
    {stage === "auth" ? <InputField key={`password-${attempt}`} label="SSH password" value="" active={!exitArmed} secret onChange={setPassword} theme={theme} /> : null}
    {stage === "sessions" ? <><Note text={armed ? `${armed.group === "live" ? "Stop" : "Delete"} ${armed.name} (${armed.id})?` : `${group} · ${real.length} sessions`} theme={theme} color={armed ? theme.warn : theme.dim} /><Lines rows={rows} selected={index} onPress={(i) => { setExitArmed(false); exitState.current = false; setArmed(null); setSelected(list[i]!.session_id); if (list[i]!.session_id === NEW_ROW) loadDirs("/") }} theme={theme} /></> : null}
    {stage === "directories" ? <>{directoryPending ? <Note text="Listing remote directories…" color={theme.info} theme={theme} /> : null}<InputField key={loadedPath} field="directory" label="Remote working directory" value={path} active={!directoryFocus && !exitArmed} onChange={setPath} theme={theme} /><Panel title="Directories" hot={!directoryFocus} theme={theme}><Lines rows={dirs.map((label) => ({ label }))} selected={dirSel} theme={theme} onPress={(i) => { setExitArmed(false); exitState.current = false; setDirSel(i); loadDirs(dirs[i]!) }} /></Panel></> : null}
  </Fullscreen>
}

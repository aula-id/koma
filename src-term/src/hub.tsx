import { Action, Fullscreen, InputField, InputSuspendedContext, Lines, Note, PaneTabs, Panel, fitSegments, nativeMenuInput, type Line } from "./modes/bits.tsx"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import { basename } from "node:path"
import { useEffect, useRef, useState, type ReactNode } from "react"
import { deleteSession, killSession, listSessions, type HistorySession, type LiveSession, type SessionsFile } from "./paths.ts"
import type { Theme } from "./theme.ts"

const SPINNER = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

type Pane = "cooking" | "history"
const PANES: { id: Pane; label: string }[] = [{ id: "cooking", label: "Cooking" }, { id: "history", label: "History" }]

export function Hub({ theme, onOpen, onBack, onQuit, currentId, overlay }: { overlay?: ReactNode; onQuit?: () => void; theme: Theme; onOpen: (id: string) => void; onBack?: () => void; currentId?: string | null }) {
  const disabled = Boolean(overlay)
  const { width: columns, height: rows_ } = useTerminalDimensions()
  const liveIdentity = useRef<string | null>(null)
  const historyIdentity = useRef<string | null>(null)
  const queryRef = useRef("")
  const [rows, setRows] = useState<SessionsFile>({ live: [], history: [] })
  const [error, setError] = useState("")
  const [query, setQuery] = useState("")
  const [pane, setPane] = useState<Pane>("cooking")
  const [cookingSel, setCookingSel] = useState(0)
  const [historySel, setHistorySel] = useState(0)
  const [armed, setArmed] = useState<string | null>(null)
  const [tick, setTick] = useState(0)
  const [actionError, setActionError] = useState("")

  useEffect(() => {
    let dead = false
    const load = () => {
      listSessions()
        .then((next) => {
          if (dead) return
          setRows(next)
          const needle=queryRef.current.toLowerCase().trim()
          const live=next.live
          const history=next.history.filter((r)=>matches(needle,r.name,r.pwd,r.session_id,r.dir_label))
          if (liveIdentity.current) setCookingSel(Math.max(0,live.findIndex((r)=>r.session_id===liveIdentity.current)+1))
          if (historyIdentity.current) setHistorySel(Math.max(0,history.findIndex((r)=>r.session_id===historyIdentity.current)))
          setError("")
        })
        .catch((err: unknown) => {
          if (dead) return
          setError(err instanceof Error ? err.message : String(err))
        })
    }
    load()
    const timer = setInterval(load, 2000)
    return () => {
      dead = true
      clearInterval(timer)
    }
  }, [])

  // Spinner frames only matter while a working badge is on screen.
  const spinning = pane === "cooking" && rows.live.some((row) => row.working)
  useEffect(() => {
    if (!spinning) return
    const spin = setInterval(() => setTick((value) => value + 1), 80)
    return () => clearInterval(spin)
  }, [spinning])

  const needle = query.trim().toLowerCase()
  // The search box lives on History, so the query never hides Cooking rows.
  const live = rows.live
  const history = rows.history.filter((row) => matches(needle, row.name, row.pwd, row.session_id, row.dir_label))
  const cookingCount = live.length + 1
  const cookingIndex = Math.min(cookingSel, cookingCount - 1)
  const historyIndex = history.length === 0 ? 0 : Math.min(historySel, history.length - 1)
  const glyph = SPINNER[tick % SPINNER.length] ?? "⠋"
  liveIdentity.current = live[cookingIndex-1]?.session_id ?? null
  historyIdentity.current = history[historyIndex]?.session_id ?? null
  queryRef.current = query

  function openCooking() {
    if (disabled) return
    if (cookingIndex === 0) {
      onOpen(crypto.randomUUID())
      return
    }
    const row = live[cookingIndex - 1]
    if (row) onOpen(row.session_id)
  }

  function openHistory() {
    if (disabled) return
    const row = history[historyIndex]
    if (row) onOpen(row.session_id)
  }

  function remove() {
    if (disabled) return
    const id = pane === "cooking" ? live[cookingIndex - 1]?.session_id : history[historyIndex]?.session_id
    if (!id) return
    if (armed === id) {
      setArmed(null)
      void (pane === "cooking" ? killSession(id) : deleteSession(id)).then(() => { setActionError(""); return listSessions().then(setRows) }).catch((err: unknown) => setActionError(err instanceof Error ? err.message : String(err)))
    } else setArmed(id)
  }

  /** Confirm only when the armed row is still the selected one; a stale arm is dropped. */
  function confirmArmed() {
    const id = pane === "cooking" ? live[cookingIndex - 1]?.session_id : history[historyIndex]?.session_id
    if (id && id === armed) remove()
    else setArmed(null)
  }

  useKeyboard((key) => {
    if (key.eventType === "release" || disabled) return
    setActionError("")
    if (armed) {
      const enter = key.name === "return" || key.name === "enter"
      if (key.ctrl && key.name === "c") { setArmed(null); return }
      if (enter || (key.ctrl && key.name === "x")) { key.preventDefault(); confirmArmed(); return }
      if (key.name === "escape") { key.preventDefault(); setArmed(null); return }
      if (key.name === "up" || key.name === "down" || key.name === "tab") setArmed(null)
      else { key.preventDefault(); return }
    }
    if (key.name === "q" && onQuit && !key.defaultPrevented && !key.ctrl && !key.meta && !nativeMenuInput.current) {
      onQuit()
      return
    }
    if (key.name === "escape") {
      if (armed) setArmed(null)
      else if (pane === "history" && query) {setQuery("");nativeMenuInput.current?.setText("")}
      else onBack?.()
      return
    }
    if (key.name === "tab") {
      setPane((current) => (current === "cooking" ? "history" : "cooking"))
      setArmed(null)
      return
    }
    if (key.name === "up") {
      if (pane === "cooking") setCookingSel((value) => Math.max(0, value - 1))
      else setHistorySel((value) => Math.max(0, value - 1))
      return
    }
    if (key.name === "down") {
      if (pane === "cooking") setCookingSel((value) => Math.min(cookingCount - 1, value + 1))
      else setHistorySel((value) => Math.min(Math.max(history.length - 1, 0), value + 1))
      return
    }
    const page = Math.max(1, rows_ - 14)
    const step = key.name === "pageup" ? -page : key.name === "pagedown" ? page : key.name === "home" ? -Infinity : key.name === "end" ? Infinity : 0
    if (step !== 0) {
      key.preventDefault()
      setArmed(null)
      const move = (value: number, last: number) => Math.max(0, Math.min(last, value + step))
      if (pane === "cooking") setCookingSel((value) => move(Math.min(value, cookingCount - 1), cookingCount - 1))
      else setHistorySel((value) => move(Math.min(value, Math.max(history.length - 1, 0)), Math.max(history.length - 1, 0)))
      return
    }
    if (key.name === "return" || key.name === "enter") {
      if (pane === "cooking") openCooking()
      else openHistory()
      return
    }
    if (key.ctrl && key.name === "n") {
      key.preventDefault()
      onOpen(crypto.randomUUID())
      return
    }
    if (key.ctrl && key.name === "x") {
      remove()
      return
    }
    if (pane !== "history" || nativeMenuInput.current) return
    if (key.name === "backspace") {
      setQuery((value) => value.slice(0, -1))
      return
    }
    if (key.name === "q" || key.ctrl || key.meta) return
    if (key.name && key.name.length === 1 && key.name >= " ") {
      setQuery((value) => value + key.name)
    }
  })

  const liveRows: Line[] = [{ label: "+ New session", color: "accent", split: true }, ...live.map((row): Line => ({ split: true, label: row.name || row.session_id.slice(0, 8), detail: `${basename(row.pwd)} · ${row.session_id.slice(0,8)}`, badge: { text: row.session_id === currentId ? "current" : row.working ? `${glyph} working` : "ready", role: row.working ? "success" : "info" } }))]
  const historyRows: Line[] = history.map((row) => ({ split: true, label: row.name || row.session_id.slice(0, 8), detail: `${row.dir_label || basename(row.pwd)} · ${age(row.updated_at)} · ${row.session_id.slice(0, 8)}` }))
  // Footer segments drop by priority instead of wrapping: Quit, Switch, New session, Stop/Delete, Back go first;
  // Open (enter), the main action, goes last. The App root pads every screen by 2 columns on each side.
  const stopLabel = pane === "cooking" ? "Stop (ctrl+x)" : "Delete (ctrl+x)"
  const hasTarget = pane === "cooking" ? cookingIndex > 0 : history.length > 0
  const segments = [
    { id: "switch", label: "Switch (tab)", drop: 2 },
    ...(hasTarget ? [{ id: "open", label: "Open (enter)", drop: 6 }] : []),
    { id: "new", label: "New session (ctrl+n)", drop: 3 },
    ...(hasTarget ? [{ id: "stop", label: stopLabel, drop: 4 }] : []),
    ...(onBack ? [{ id: "back", label: "Back (esc)", drop: 5 }] : []),
    ...(onQuit && pane === "cooking" ? [{ id: "quit", label: "Quit (q)", drop: 1 }] : []),
  ]
  const kept = fitSegments(segments, columns - 4)
  const show = (id: string) => kept.has(id)
  const target = [...live,...history].find((s)=>s.session_id===armed)
  return <box flexDirection="column" flexGrow={1} minHeight={0}><Fullscreen title={<box flexDirection="row" height={1}><text fg={theme.accent} wrapMode="none">{" Koma / Sessions"}</text>{actionError ? <text fg={theme.error} wrapMode="none">{`  ${actionError}`}</text> : null}</box>} theme={theme} hint={overlay ? undefined : <box flexDirection="column" flexShrink={0}>
    <box flexDirection="row" flexWrap="wrap">{armed ? <><box paddingLeft={1} paddingRight={1}><text fg={theme.warn} wrapMode="none">{`${pane === "cooking" ? "Stop" : "Delete"} ${(target?.name || armed.slice(0, 8)).slice(0, 24)} (${armed.slice(0, 8)})?`}</text></box><Action disabled={disabled} label="Confirm (enter)" theme={theme} onPress={confirmArmed} /><Action disabled={disabled} label="Cancel (esc)" theme={theme} onPress={() => setArmed(null)} /></> : <>{show("switch") ? <Action disabled={disabled} label="Switch (tab)" theme={theme} onPress={() => { setPane((current) => current === "cooking" ? "history" : "cooking"); setArmed(null) }} /> : null}{show("open") ? <Action disabled={disabled} label="Open (enter)" theme={theme} onPress={() => {if(pane === "cooking")openCooking();else openHistory()}} /> : null}{show("new") ? <Action disabled={disabled} label="New session (ctrl+n)" theme={theme} onPress={() => onOpen(crypto.randomUUID())} /> : null}{show("stop") ? <Action disabled={disabled} label={stopLabel} theme={theme} onPress={remove} /> : null}{show("back") ? <Action disabled={disabled} label="Back (esc)" theme={theme} onPress={onBack!} /> : null}{show("quit") ? <Action disabled={disabled} label="Quit (q)" theme={theme} onPress={onQuit!} /> : null}</>}</box>
  </box>}>
    <PaneTabs<Pane> tabs={PANES} active={pane} disabled={disabled} theme={theme} onPick={(next)=>{setPane(next);setArmed(null)}} />
    {error ? <Note text={error} color={theme.error} theme={theme} /> : null}
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
      {pane === "cooking" ? <Panel key="cooking" title={`Cooking · ${live.length}`} hot={!disabled} theme={theme}><Lines rows={liveRows} selected={cookingIndex} theme={theme} onPress={(i)=>{if(disabled)return;setArmed(null);if(i===0){onOpen(crypto.randomUUID());return};if(i===cookingIndex){const row=live[i-1];if(row)onOpen(row.session_id);return};setCookingSel(i)}} /></Panel> :
      <Panel key="history" title={`History · ${history.length}`} hot={!disabled} theme={theme}>
        <InputSuspendedContext.Provider value={armed != null}><InputField label="Search sessions" placeholder="Name, folder or id" value={query} active={!disabled} onChange={(value)=>{setQuery(value);setHistorySel(0);setCookingSel(0)}} theme={theme} /></InputSuspendedContext.Provider>
        {history.length === 0 && query ? <text fg={theme.dim}> No sessions match</text> : <Lines rows={historyRows} selected={historyIndex} theme={theme} onPress={(i)=>{if(disabled)return;setArmed(null);if(i===historyIndex){const row=history[i];if(row)onOpen(row.session_id);return};setHistorySel(i)}} />}
      </Panel>
      }
    </box>
  </Fullscreen>{overlay}</box>
}

function matches(needle: string, ...parts: string[]): boolean {
  if (!needle) return true
  return parts.some((part) => part.toLowerCase().includes(needle))
}

export function age(seconds: number): string {
  if (!seconds) return ""
  const delta = Math.max(0, Math.floor(Date.now() / 1000) - seconds)
  if (delta < 60) return `${delta}s ago`
  if (delta < 3600) return `${Math.floor(delta / 60)}m ago`
  if (delta < 86400) return `${Math.floor(delta / 3600)}h ago`
  return `${Math.floor(delta / 86400)}d ago`
}

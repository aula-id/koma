import "./perf-guard-install.ts"
import "./runtime-warnings-install.ts"
import { writeFileSync } from "node:fs"
import { createCliRenderer, SyntaxStyle, type SyntaxStyle as SyntaxStyleHandle } from "@opentui/core"
import { createRoot, useKeyboard, useRenderer, useSelectionHandler } from "@opentui/react"
import { RemoteScreen } from "./remote-screen.tsx"
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import { useColumns } from "./columns.ts"
import { copyText } from "./copy.ts"
import { Hub } from "./hub.tsx"
import { launchPalette, listSessions, savedPalette } from "./paths.ts"
import type { RemoteHandoff } from "./protocol.ts"
import { QuitScreen, hubQuitStep, type QuitState } from "./quit.tsx"
import { SessionScreen } from "./session.tsx"
import { syntaxStyles } from "./syntax.ts"
import { themeFor } from "./theme.ts"
import { startMemoryLog } from "./memlog.ts"
import { MIN_COLUMNS, TooNarrow, isCtrlC, useTooSmallGuard } from "./too-small.tsx"

type Route = { kind: "hub" } | { kind: "session"; id: string } | { kind: "remote"; remote: RemoteHandoff }

function initialRoute(): Route {
  if (process.env.KOMA_REMOTE) return { kind: "remote", remote: JSON.parse(process.env.KOMA_REMOTE) as RemoteHandoff }
  if (process.env.KOMA_START === "hub") return { kind: "hub" }
  return { kind: "session", id: process.env.KOMA_SESSION || crypto.randomUUID() }
}

/** Matches `UPDATE_EXIT` in `src-agent/src/app/term_preview.rs`. */
const UPDATE_EXIT = 75
/** Matches `RECYCLE_EXIT`. The launcher respawns this view and leaves the daemon up. */
const RECYCLE_EXIT = 76
const UPDATE_FILE = process.env.KOMA_UPDATE_FILE

process.title = "koma"
startMemoryLog()

let onInterrupt = () => {}

function App({ syntaxStyle: baseSyntaxStyle }: { syntaxStyle: SyntaxStyleHandle }) {
  const renderer = useRenderer()
  const [route, setRoute] = useState<Route>(initialRoute)
  const [hubQuit, setHubQuit] = useState<QuitState | null>(null)
  const width = useColumns()
  const tooSmall = width < MIN_COLUMNS
  const routeRef = useRef(route)
  const hubQuitRef = useRef(hubQuit)
  const tooSmallRef = useRef(tooSmall)
  const sessionCtrlC = useRef<() => void>(() => {})
  routeRef.current = route
  hubQuitRef.current = hubQuit
  tooSmallRef.current = tooSmall
  // The saved palette, including while the hub is on screen. The hub paints dark
  // on its own; a session splash must not wait for the daemon snapshot.
  const [palette, setPalette] = useState(() => savedPalette())
  const shown = launchPalette(route.kind, palette)
  const theme = themeFor(shown)
  const syntaxStyle = useMemo(() => shown === "dark" ? baseSyntaxStyle : SyntaxStyle.fromStyles(syntaxStyles(themeFor(shown)), renderer.nativeScene), [shown, renderer, baseSyntaxStyle])
  useEffect(() => () => { if (syntaxStyle !== baseSyntaxStyle) syntaxStyle.destroy() }, [syntaxStyle, baseSyntaxStyle])
  renderer.setBackgroundColor(theme.bg)
  useEffect(() => {
    renderer.setBackgroundColor(theme.bg)
    renderer.setTerminalTitle("koma")
  }, [renderer, theme.bg])
  const returnSession = useRef<string | null>(null)
  const onHome = useCallback(() => setRoute((current) => { if (current.kind === "session") returnSession.current=current.id; return { kind: "hub" } }), [])
  const openHubQuit = () => { void listSessions().then((rows) => setHubQuit({working:rows.live.filter((r)=>r.working).length,total:rows.live.length,selected:0})).catch(()=>setHubQuit({working:0,total:0,selected:0})) }
  const onOpen = useCallback((id: string) => {
    setPalette(savedPalette())
    setRoute({ kind: "session", id })
  }, [])
  const onRemote = useCallback((remote: RemoteHandoff) => {
    setPalette(savedPalette())
    setRoute({ kind: "remote", remote })
  }, [])

  useEffect(() => {
    onInterrupt = () => {
      if (tooSmallRef.current) {
        renderer.destroy()
        syntaxStyle.destroy()
        process.exit(0)
      }
      if (routeRef.current.kind === "hub") {
        if (!hubQuitRef.current) openHubQuit()
        return
      }
      sessionCtrlC.current()
    }
  }, [])

  function leave() {
    renderer.destroy()
    syntaxStyle.destroy()
    process.exit(0)
  }

  function update(id: string) {
    writeFileSync(UPDATE_FILE!, id)
    renderer.destroy()
    syntaxStyle.destroy()
    process.exit(UPDATE_EXIT)
  }

  function recycle(id: string) {
    writeFileSync(UPDATE_FILE!, id)
    renderer.destroy()
    syntaxStyle.destroy()
    process.exit(RECYCLE_EXIT)
  }

  useSelectionHandler((selection) => {
    const text = selection.getSelectedText()
    if (text) copyText(text)
  })

  useTooSmallGuard(tooSmall, leave)

  useKeyboard((key) => {
    if (tooSmall) return
    if (route.kind !== "hub") return
    if (key.eventType === "release") return
    if (isCtrlC(key)) {
      if (!hubQuit) openHubQuit()
      return
    }
    if (hubQuit) {
      const step = hubQuitStep(hubQuit.selected, key)
      if (step?.kind === "move") setHubQuit((current) => current && { ...current, selected: step.selected })
      else if (step?.kind === "cancel") setHubQuit(null)
      else if (step?.kind === "close") leave()
      return
    }
  })

  let screen
  if (route.kind === "remote") {
    screen = <RemoteScreen remote={route.remote} theme={theme} palette={palette} syntaxStyle={syntaxStyle} onHome={onHome} onExit={leave} onRemote={onRemote} onPalette={setPalette} ctrlC={sessionCtrlC} />
  } else if (route.kind === "session") {
    screen = (
      <SessionScreen
        key={route.id}
        id={route.id}
        initialPalette={palette}
        syntaxStyle={syntaxStyle}
        onHome={onHome}
        onOpen={onOpen}
        onExit={leave}
        onRemote={onRemote}
        onUpdate={UPDATE_FILE ? update : undefined}
        onRecycle={UPDATE_FILE ? recycle : undefined}
        onPalette={setPalette}
        ctrlC={sessionCtrlC}
      />
    )
  } else {
    screen = <Hub overlay={hubQuit ? <QuitScreen scope="hub" state={hubQuit} theme={theme} exiting={null} onPick={(index) => {if(index===1)setHubQuit(null);else leave()}} /> : null} theme={theme} onOpen={onOpen} onQuit={() => { if (!hubQuit) openHubQuit() }} currentId={returnSession.current} onBack={returnSession.current ? () => onOpen(returnSession.current!) : undefined} />
  }
  return (
    <box flexGrow={1} flexDirection="column" backgroundColor={theme.bg} paddingLeft={2} paddingRight={2} position="relative">
      <box flexGrow={1} flexDirection="column" minHeight={0} visible={!tooSmall}>{screen}</box>
      {tooSmall ? <TooNarrow theme={theme} width={width} /> : null}
    </box>
  )
}

const bootKind = process.env.KOMA_REMOTE ? "remote" : process.env.KOMA_START === "hub" ? "hub" : "session"
const renderer = await createCliRenderer({
  exitOnCtrlC: false,
  exitSignals: ["SIGTERM", "SIGQUIT", "SIGABRT", "SIGHUP", "SIGPIPE", "SIGBREAK", "SIGBUS"],
  // A drag sends a resize on every pixel. The default debounce restarts on each
  // one, so the last frame stays frozen and the new columns keep ghost text.
  debounceDelay: 0,
  targetFps: 30,
})
// Every screen, panel and overlay hooks the one key handler while mounted (opentui
// removes each on unmount). /ultra stacks more than the default warning limit of 10,
// and the runtime's warning is written to stderr straight over the TUI.
renderer.keyInput.setMaxListeners(128)
// Each mounted panel listens for "resize" and "frame" on the renderer itself (removed on unmount): not a leak.
renderer.setMaxListeners(128)
// Keep painting through a drag. The signal path still coalesces; this follows
// the real tty size at 24fps and redraws the cells the emulator just exposed.
let followSize = true
setInterval(() => {
  if (!followSize) return
  const width = process.stdout.columns
  const height = process.stdout.rows
  if (!width || !height) return
  if (width === renderer.width && height === renderer.height) return
  try {
    renderer.resize(width, height)
  } catch {
    // The current frame still owns the buffer. The next tick retries.
  }
}, 42)
process.on("SIGINT", () => {
  onInterrupt()
})
renderer.setBackgroundColor(themeFor(launchPalette(bootKind, savedPalette())).bg)
renderer.setTerminalTitle("koma")
const syntaxStyle = SyntaxStyle.fromStyles(
  syntaxStyles(themeFor("dark")),
  renderer.nativeScene!,
)

createRoot(renderer).render(<App syntaxStyle={syntaxStyle} />)

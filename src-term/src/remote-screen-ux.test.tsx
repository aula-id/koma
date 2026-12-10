import { expect, test as bunTest } from "bun:test"

// The fake koma here is a `.ts` script run through its shebang, which Windows
// cannot execute (EFTYPE). The screen logic under test is platform-neutral, so
// these run on macOS and Linux only.
const test = process.platform === "win32" ? bunTest.skip : bunTest
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { act, useEffect, useMemo } from "react"
import { SyntaxStyle, rgbToHex } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { RemoteScreen } from "./remote-screen.tsx"
import { themeFor } from "./theme.ts"

const FAKE = join(import.meta.dir, "remote-screen.test-fixture.ts")
const SESSIONS = { live: [{ session_id: "live-1111-aaaa", name: "Live one", pwd: "/srv/app" }, { session_id: "live-2222-bbbb", name: "Live two", pwd: "/srv/other" }], history: [{ session_id: "hist-9999-zzzz", name: "Old one", pwd: "/srv/old" }] }

async function mk(env: Record<string, string> = {}, w = 80, h = 20) {
  const dir = mkdtempSync(join(tmpdir(), "koma-remote-ux-"))
  const log = join(dir, "cmd.log")
  writeFileSync(log, "")
  const saved = { bin: process.env.KOMA_BIN, log: process.env.ZZ_LOG, auth: process.env.ZZ_AUTH, sessions: process.env.ZZ_SESSIONS }
  process.env.KOMA_BIN = FAKE
  process.env.ZZ_LOG = log
  delete process.env.ZZ_AUTH; delete process.env.ZZ_SESSIONS
  Object.assign(process.env, env)
  const counts = { exit: 0, home: 0 }
  const ctrlC = { current: () => {} }
  const remote = { target: "dev@box", key: null, newSession: false, sessionId: null, hostId: null } as any
  function H() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    useEffect(() => () => style.destroy(), [style])
    return <RemoteScreen remote={remote} theme={themeFor("dark")} syntaxStyle={style} ctrlC={ctrlC} onExit={() => { counts.exit++ }} onHome={() => { counts.home++ }} onRemote={() => {}} onPalette={() => {}} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: w, height: h, exitOnCtrlC: false }) })
  const settle = async (ms = 150) => { await act(async () => { await new Promise((r) => setTimeout(r, ms)); await view.waitForVisualIdle() }) }
  const until = async (s: string) => { for (let i = 0; i < 60; i++) { await settle(50); if (view.captureCharFrame().includes(s)) return } throw new Error(`timeout waiting for ${s}\n${view.captureCharFrame()}`) }
  const cmds = () => readFileSync(log, "utf8").trim().split("\n").filter((l) => l && l !== '"Sessions"').map((l) => JSON.parse(l))
  const press = async (fn: () => unknown, ms = 100) => { await act(async () => { await fn() }); await settle(ms) }
  const done = async () => { await act(async () => { view.renderer.destroy() }); for (const [k, v] of [["KOMA_BIN", saved.bin], ["ZZ_LOG", saved.log], ["ZZ_AUTH", saved.auth], ["ZZ_SESSIONS", saved.sessions]] as const) { if (v === undefined) delete process.env[k]; else process.env[k] = v } }
  return { view, settle, until, counts, cmds, press, ctrlC, done }
}
const withSessions = { ZZ_SESSIONS: JSON.stringify(SESSIONS) }

test("empty host: the + New session row is selected and Enter loads directories", async () => {
  const t = await mk()
  try {
    await t.until("Cooking · 0")
    expect(t.view.captureCharFrame()).toContain("+ New session")
    await t.press(() => t.view.mockInput.pressEnter())
    await t.until("Remote working directory")
    expect(t.cmds()).toEqual([{ Directories: { path: "/" } }])
  } finally { await t.done() }
})

test("new-session row shifts real rows, is not killable, and a click activates it", async () => {
  const t = await mk(withSessions)
  try {
    await t.until("Live one")
    // First row is the new-session row: Ctrl+X arms nothing and sends nothing.
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    await t.press(() => t.view.mockInput.pressEnter())
    await t.until("Remote working directory")
    expect(t.cmds()).toEqual([{ Directories: { path: "/" } }])
  } finally { await t.done() }
  const c = await mk(withSessions)
  try {
    await c.until("Live one")
    const lines = c.view.captureCharFrame().split("\n")
    const y = lines.findIndex((l) => l.includes("+ New session") && !l.includes("Confirm"))
    await c.press(async () => { await c.view.mockMouse.click(lines[y]!.indexOf("+ New session") + 2, y) })
    await c.until("Remote working directory")
    expect(c.cmds()).toEqual([{ Directories: { path: "/" } }])
  } finally { await c.done() }
})

test("an armed kill is disarmed by Tab, so Enter on History never kills the live row", async () => {
  const t = await mk(withSessions)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    expect(t.view.captureCharFrame()).toContain("Stop Live one")
    await t.press(() => t.view.mockInput.pressTab())
    expect(t.view.captureCharFrame()).not.toContain("Stop Live one")
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    expect(t.view.captureCharFrame()).toContain("Delete Old one")
    expect(t.cmds()).toEqual([])
    await t.press(() => t.view.mockInput.pressEnter())
    expect(t.cmds()).toEqual([{ Delete: { session_id: "hist-9999-zzzz" } }])
  } finally { await t.done() }
})

test("Ctrl+X then Up/Down re-arms on the new row and Enter confirms only the armed row", async () => {
  const t = await mk(withSessions)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    await t.press(() => t.view.mockInput.pressArrow("down"))
    expect(t.view.captureCharFrame()).not.toContain("Stop Live one")
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    expect(t.cmds()).toEqual([])
    await t.press(() => t.view.mockInput.pressEnter())
    expect(t.cmds()).toEqual([{ Kill: { session_id: "live-2222-bbbb" } }])
  } finally { await t.done() }
})

async function toDirectories(t: Awaited<ReturnType<typeof mk>>) {
  await t.until("Live one")
  await t.press(() => t.view.mockInput.pressEnter())
  await t.until("Remote working directory")
}

test("Esc in directories returns to the sessions list and does not leave the remote", async () => {
  const t = await mk(withSessions)
  try {
    await toDirectories(t)
    expect(t.view.captureCharFrame()).toContain("Select folder (ctrl+s)")
    await t.press(() => t.view.mockInput.pressEscape(), 300)
    await t.until("Cooking · 2")
    expect(t.counts.home).toBe(0)
    expect(t.cmds()).toEqual([{ Directories: { path: "/" } }])
  } finally { await t.done() }
})

test("directories keys: Ctrl+S selects, Backspace on an empty path goes to Parent, Down moves the folder highlight from the path field", async () => {
  const t = await mk(withSessions)
  try {
    await toDirectories(t)
    await t.press(() => t.view.mockInput.pressKey("s", { ctrl: true }))
    expect(t.cmds().at(-1)).toEqual({ Open: { session_id: null, cwd: "/" } })
  } finally { await t.done() }
  const u = await mk(withSessions)
  try {
    await toDirectories(u)
    // Path field has focus: Down still moves the folder highlight, and Enter on the
    // unchanged path enters the highlighted folder.
    await u.press(() => u.view.mockInput.pressArrow("down"))
    await u.press(() => u.view.mockInput.pressEnter())
    await u.until("/beta")
    expect(u.cmds().at(-1)).toEqual({ Directories: { path: "/beta" } })
  } finally { await u.done() }
  const b = await mk(withSessions)
  try {
    await toDirectories(b)
    // Backspace erases the "/" first and must not leave the folder; only the next one, on an empty field, goes to Parent.
    await b.press(() => b.view.mockInput.pressBackspace())
    expect(b.cmds()).toEqual([{ Directories: { path: "/" } }])
    await b.press(() => b.view.mockInput.pressEnter())
    await b.press(() => b.view.mockInput.pressBackspace())
    expect(b.cmds()).toEqual([{ Directories: { path: "/" } }, { Directories: { path: "" } }, { Directories: { path: "/" } }])
  } finally { await b.done() }
})

test("Ctrl+C arms an exit confirmation; Esc cancels, Enter or a second Ctrl+C exits", async () => {
  const t = await mk(withSessions)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressCtrlC())
    expect(t.counts.exit).toBe(0)
    expect(t.view.captureCharFrame()).toContain("Exit koma?")
    await t.press(() => t.view.mockInput.pressEscape(), 300)
    await t.settle(500)
    expect(t.view.captureCharFrame()).not.toContain("Exit koma?")
    expect(t.counts.exit).toBe(0)
    await act(async () => { t.ctrlC.current() }); await t.settle()
    expect(t.view.captureCharFrame()).toContain("Exit koma?")
    expect(t.counts.exit).toBe(0)
    await t.press(() => t.view.mockInput.pressEnter())
    expect(t.counts.exit).toBe(1)
    expect(t.cmds()).toEqual([])
  } finally { await t.done() }
  const s = await mk(withSessions)
  try {
    await s.until("Live one")
    await s.press(() => s.view.mockInput.pressCtrlC())
    await s.press(() => s.view.mockInput.pressCtrlC())
    expect(s.counts.exit).toBe(1)
  } finally { await s.done() }
})

async function clickText(t: Awaited<ReturnType<typeof mk>>, text: string, nth = 0) {
  const lines = t.view.captureCharFrame().split("\n")
  const hits = lines.map((l, y) => [l.indexOf(text), y] as const).filter(([x]) => x >= 0)
  const [x, y] = hits[nth]!
  await t.press(async () => { await t.view.mockMouse.click(x + 1, y) })
}

test("mouse paths clear a stale arm: tab action, row click, and footer New session", async () => {
  const t = await mk(withSessions, 100, 20)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    expect(t.view.captureCharFrame()).toContain("Stop Live one")
    await clickText(t, "Cancel (esc)")
    expect(t.view.captureCharFrame()).not.toContain("Stop Live one")
    await clickText(t, "History")
    await t.press(() => t.view.mockInput.pressEnter())
    expect(t.cmds()).toEqual([{ Open: { session_id: "hist-9999-zzzz", cwd: null } }])
  } finally { await t.done() }
  const c = await mk(withSessions, 100, 20)
  try {
    await c.until("Live one")
    await c.press(() => c.view.mockInput.pressArrow("down"))
    await c.press(() => c.view.mockInput.pressKey("x", { ctrl: true }))
    await clickText(c, "Live two")
    expect(c.view.captureCharFrame()).not.toContain("Stop Live one")
    await c.press(() => c.view.mockInput.pressEnter())
    expect(c.cmds()).toEqual([{ Open: { session_id: "live-2222-bbbb", cwd: null } }])
  } finally { await c.done() }
  const d = await mk(withSessions, 100, 20)
  try {
    await d.until("Live one")
    await d.press(() => d.view.mockInput.pressArrow("down"))
    await d.press(() => d.view.mockInput.pressKey("x", { ctrl: true }))
    await clickText(d, "Cancel (esc)")
    await clickText(d, "New session (ctrl+n)")
    await d.until("Remote working directory")
    await d.press(() => d.view.mockInput.pressEnter())
    expect(d.cmds()).toEqual([{ Directories: { path: "/" } }, { Directories: { path: "/alpha" } }])
    await d.until("/alpha")
    await d.press(() => d.view.mockInput.pressEscape(), 300)
    await d.until("Cooking · 2")
    expect(d.counts.home).toBe(0)
    expect(d.cmds().some((c) => "Kill" in c)).toBe(false)
  } finally { await d.done() }
})

test("list focus: Tab, Down, Enter opens the highlighted folder and starts no session", async () => {
  const t = await mk(withSessions)
  try {
    await toDirectories(t)
    await t.press(() => t.view.mockInput.pressTab())
    await t.press(() => t.view.mockInput.pressArrow("down"))
    await t.press(() => t.view.mockInput.pressEnter())
    await t.until("/beta")
    expect(t.cmds()).toEqual([{ Directories: { path: "/" } }, { Directories: { path: "/beta" } }])
  } finally { await t.done() }
})

test("a footer action clears the armed exit confirmation", async () => {
  const t = await mk(withSessions, 100, 20)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressCtrlC())
    expect(t.view.captureCharFrame()).toContain("Exit koma?")
    await clickText(t, "Cancel (esc)")
    expect(t.view.captureCharFrame()).not.toContain("Exit koma?")
    await t.press(() => t.view.mockInput.pressEnter())
    expect(t.counts.exit).toBe(0)
  } finally { await t.done() }
})

test("the footer shows only Confirm/Cancel while the exit or kill confirmation is armed", async () => {
  const t = await mk(withSessions, 120, 20)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressCtrlC())
    let f = t.view.captureCharFrame()
    expect(f).toContain("Confirm (enter)")
    expect(f).toContain("Cancel (esc)")
    for (const s of ["Open (enter)", "New session (", "Switch (tab)", "Stop (ctrl+x)", "Back (esc)"]) expect(f).not.toContain(s)
    await t.press(() => t.view.mockInput.pressEscape())
    await t.press(() => t.view.mockInput.pressArrow("down"))
    await t.press(() => t.view.mockInput.pressKey("x", { ctrl: true }))
    f = t.view.captureCharFrame()
    expect(f).toContain("Confirm (enter)")
    expect(f).toContain("Cancel (esc)")
    for (const s of ["Open (enter)", "Switch (tab)", "Stop (ctrl+x)", "Back (esc)"]) expect(f).not.toContain(s)
    expect(t.cmds()).toEqual([])
  } finally { await t.done() }
})

test("Enter in a directory with no subfolders reloads and never starts a session", async () => {
  const t = await mk(withSessions)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressEnter())
    await t.until("Remote working directory")
    await t.press(() => t.view.mockInput.pressTab())
    for (const d of ["/alpha", "/alpha/alpha", "/alpha/alpha/alpha"]) {
      await t.press(() => t.view.mockInput.pressEnter())
      await t.until(d)
    }
    await t.press(() => t.view.mockInput.pressEnter())
    await t.settle(300)
    expect(t.cmds().some((c) => "Open" in c)).toBe(false)
  } finally { await t.done() }
})

/** Top border rows of every box on screen, with whether the border uses the accent colour. */
function accentBorders(t: Awaited<ReturnType<typeof mk>>) {
  const accent = themeFor("dark").accent
  const frame = t.view.captureSpans()
  return frame.lines.map((line) => {
    const corner = line.spans.find((span) => span.text.includes("╭"))
    return corner ? { text: line.spans.map((span) => span.text).join(""), hot: rgbToHex(corner.fg).toLowerCase() === accent.toLowerCase() } : null
  }).filter((row): row is { text: string; hot: boolean } => row !== null)
}

test("directory browser: exactly one box is accented, it follows Tab, and Down moves the highlight", async () => {
  const t = await mk(withSessions, 80, 24)
  try {
    await toDirectories(t)
    let boxes = accentBorders(t)
    expect(boxes.map((b) => [b.text.includes("Remote working directory") ? "path" : b.text.includes("Directories") ? "list" : "?", b.hot])).toEqual([["path", true], ["list", false]])
    const selectedRow = () => t.view.captureCharFrame().split("\n").find((l) => l.includes("›"))
    expect(selectedRow()).toContain("/alpha")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    expect(selectedRow()).toContain("/beta")
    await t.press(() => t.view.mockInput.pressTab())
    boxes = accentBorders(t)
    expect(boxes.map((b) => b.hot)).toEqual([false, true])
    await t.press(() => t.view.mockInput.pressArrow("down"))
    expect(selectedRow()).toContain("/gamma")
  } finally { await t.done() }
})

test("directory footer fits one row at 80 columns and drops Tab and Parent first", async () => {
  const t = await mk(withSessions, 80, 24)
  try {
    await toDirectories(t)
    const footer = () => t.view.captureCharFrame().split("\n").filter((l) => l.includes("(esc)"))
    expect(footer()).toHaveLength(1)
    expect(footer()[0]).toContain("Select folder (ctrl+s)")
    expect(footer()[0]).toContain("Back (esc)")
    expect(t.view.captureCharFrame()).not.toContain("(backspace)")
    await t.press(() => t.view.mockInput.pressTab())
    expect(footer()).toHaveLength(1)
    expect(footer()[0]).toContain("Select folder (ctrl+s)")
  } finally { await t.done() }
  const w = await mk(withSessions, 120, 24)
  try {
    await toDirectories(w)
    // At the root Parent goes nowhere; inside a folder with list focus it shows.
    expect(w.view.captureCharFrame()).not.toContain("Parent (backspace)")
    await w.press(() => w.view.mockInput.pressEnter())
    await w.until("/alpha")
    expect(w.view.captureCharFrame()).not.toContain("Parent (backspace)")
    await w.press(() => w.view.mockInput.pressTab())
    expect(w.view.captureCharFrame()).toContain("Parent (backspace)")
  } finally { await w.done() }
})

test("clicking Open folder with list focus and an edited path does what Enter does", async () => {
  const t = await mk(withSessions, 120, 24)
  try {
    await toDirectories(t)
    await t.press(() => t.view.mockInput.typeText("/nowhere"))
    await t.press(() => t.view.mockInput.pressTab())
    await clickText(t, "Open folder (enter)")
    await t.until("/alpha")
    expect(t.cmds().at(-1)).toEqual({ Directories: { path: "/alpha" } })
  } finally { await t.done() }
})

test("session picker matches the hub: tab row, titled box, right-aligned detail and badge", async () => {
  const t = await mk(withSessions, 80, 20)
  try {
    await t.until("Live one")
    const frame = t.view.captureCharFrame()
    const lines = frame.split("\n")
    expect(lines.some((l) => /Cooking\s+History/.test(l))).toBe(true)
    expect(lines.some((l) => l.includes("╭") && l.includes("Cooking · 2"))).toBe(true)
    const row = lines.find((l) => l.includes("Live one"))!
    expect(row).toMatch(/│.*Live one\s{4,}\/srv\/app · live-111\s+ready │/)
    expect(frame).toContain("Switch (tab)")
    expect(frame).not.toContain("Kill")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    expect(t.view.captureCharFrame()).toContain("Stop (ctrl+x)")
    await t.press(() => t.view.mockInput.pressTab())
    expect(t.view.captureCharFrame()).toContain("History · 1")
    expect(t.view.captureCharFrame()).toContain("Delete (ctrl+x)")
  } finally { await t.done() }
})

test("80 columns: the session footer keeps Open (enter) on one row for a live and a history row", async () => {
  const t = await mk(withSessions, 80, 24)
  try {
    await t.until("Live one")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    const footer = () => t.view.captureCharFrame().split("\n").filter((l) => l.includes("(esc)"))
    expect(footer()).toHaveLength(1)
    expect(footer()[0]).toContain("Open (enter)")
    await t.press(() => t.view.mockInput.pressTab())
    await t.until("Old one")
    await t.press(() => t.view.mockInput.pressArrow("down"))
    expect(footer()).toHaveLength(1)
    expect(footer()[0]).toContain("Open (enter)")
  } finally { await t.done() }
})

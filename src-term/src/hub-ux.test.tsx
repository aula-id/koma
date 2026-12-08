import { expect, spyOn, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { rgbToHex } from "@opentui/core"
import { Hub } from "./hub.tsx"
import { QuitScreen, hubQuitStep } from "./quit.tsx"
import { nativeMenuInput } from "./modes/bits.tsx"
import * as paths from "./paths.ts"
import { themeFor } from "./theme.ts"

const live = (n: number) => Array.from({ length: n }, (_, i) => ({ session_id: `live-${i}`, name: `Active ${i}`, pwd: "/tmp", working: false }))
const history = [
  { session_id: "hist-a", name: "Alpha saved", pwd: "/tmp", dir_label: "tmp", updated_at: 1 },
  { session_id: "hist-b", name: "Beta saved", pwd: "/tmp", dir_label: "tmp", updated_at: 1 },
]

async function mount(node: Parameters<typeof testRender>[0], width = 100, height = 30) {
  const view = await testRender(node, { width, height, exitOnCtrlC: false } as never)
  const settle = async () => { for (let n = 0; n < 4; n++) await act(async () => { await view.waitForVisualIdle() }) }
  await settle()
  return { view, settle }
}

test("q asks the app to open the exit confirmation and does not open a session", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(2), history })
  let quits = 0
  const opened: string[] = []
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={(id) => opened.push(id)} onQuit={() => quits++} />)
  try {
    expect(view.captureCharFrame()).toContain("Quit (q)")
    await act(async () => { await view.mockInput.typeText("q") }); await settle()
    expect(quits).toBe(1)
    expect(opened).toEqual([])
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("without onQuit the footer has no Quit action", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(1), history })
  const { view } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} />)
  try { expect(view.captureCharFrame()).not.toContain("Quit (q)") } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("q types into the History search instead of quitting", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(1), history })
  let quits = 0
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => quits++} />)
  try {
    await act(async () => { view.mockInput.pressTab() }); await settle()
    await act(async () => { await view.mockInput.typeText("q") }); await settle()
    expect(quits).toBe(0)
    expect(nativeMenuInput.current?.plainText).toBe("q")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("armed Stop swallows letters and q, Down cancels, Enter confirms only the armed row", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(3), history })
  const kill = spyOn(paths, "killSession").mockResolvedValue(undefined as never)
  let quits = 0
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => quits++} />)
  try {
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    expect(view.captureCharFrame()).toContain("Stop Active 0")
    await act(async () => { await view.mockInput.typeText("abq") }); await settle()
    expect(quits).toBe(0)
    expect(kill).not.toHaveBeenCalled()
    expect(view.captureCharFrame()).toContain("Stop Active 0")
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    expect(view.captureCharFrame()).not.toContain("Stop Active")
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(kill).not.toHaveBeenCalled()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    expect(view.captureCharFrame()).toContain("Stop Active 1")
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(kill).toHaveBeenCalledTimes(1)
    expect(kill).toHaveBeenCalledWith("live-1")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore(); kill.mockRestore() }
})

test("armed Delete in History leaves the search query unchanged", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(1), history })
  const del = spyOn(paths, "deleteSession").mockResolvedValue(undefined as never)
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} />)
  try {
    await act(async () => { view.mockInput.pressTab() }); await settle()
    await act(async () => { await view.mockInput.typeText("al") }); await settle()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    expect(view.captureCharFrame()).toContain("Delete Alpha saved")
    await act(async () => { await view.mockInput.typeText("zzq") }); await settle()
    expect(nativeMenuInput.current?.plainText).toBe("al")
    expect(del).not.toHaveBeenCalled()
    await act(async () => { view.mockInput.pressEscape(); await Bun.sleep(80) }); await settle()
    expect(view.captureCharFrame()).not.toContain("Delete Alpha")
    await act(async () => { await view.mockInput.typeText("p") }); await settle()
    expect(nativeMenuInput.current?.plainText).toBe("alp")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore(); del.mockRestore() }
})

test("hub exit dialog keeps at least four list rows at 80x18", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(8), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} overlay={<QuitScreen scope="hub" state={{ working: 2, total: 8, selected: 0 }} theme={themeFor("dark")} exiting={null} onPick={() => {}} />} />, 80, 18)
  try {
    await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("Close (c)")
    expect(frame).toContain("Cancel (esc)")
    expect(frame).not.toContain("Quit (k)")
    expect(frame).not.toContain("Detach (d)")
    expect(frame).toContain("Close this terminal. Sessions keep running.")
    const rows = frame.split("\n").filter((line) => /(New session|Active \d)/.test(line) && !line.includes("(enter)"))
    expect(rows.length).toBeGreaterThanOrEqual(4)
    const lines = frame.split("\n")
    const top = lines.findIndex((l) => l.includes("Confirm exit")), bottom = lines.findIndex((l, i) => i > top && l.includes("╰"))
    expect(bottom - top + 1).toBeLessThanOrEqual(7)
    // The modal owns focus: its frame is accent, the list panel behind it goes dim.
    const theme = themeFor("dark")
    const spanLines = view.captureSpans().lines
    const colorAt = (y: number, ch: string) => { const span = spanLines[y]!.spans.find((s) => s.text.includes(ch)); return span ? rgbToHex(span.fg).toLowerCase() : "" }
    expect(colorAt(top, "Confirm exit")).toBe(theme.accent)
    expect(colorAt(top, "╭")).toBe(theme.accent)
    const panel = lines.findIndex((l) => l.includes("Cooking ·"))
    expect(colorAt(panel, "╭")).toBe(theme.dim)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("hubQuitStep has two positions and no k or d shortcuts", () => {
  expect(hubQuitStep(1, { name: "k" })).toBeNull()
  expect(hubQuitStep(1, { name: "d" })).toBeNull()
  expect(hubQuitStep(1, { name: "right" })).toEqual({ kind: "move", selected: 1 })
  expect(hubQuitStep(0, { name: "tab" })).toEqual({ kind: "move", selected: 1 })
  expect(hubQuitStep(1, { name: "tab" })).toEqual({ kind: "move", selected: 0 })
  expect(hubQuitStep(0, { name: "enter" })).toEqual({ kind: "close" })
  expect(hubQuitStep(1, { name: "return" })).toEqual({ kind: "cancel" })
  expect(hubQuitStep(0, { name: "escape" })).toEqual({ kind: "cancel" })
})

test("clicks: New session opens, selected row opens, other row selects", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(3), history })
  const opened: string[] = []
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={(id) => opened.push(id)} />)
  try {
    const click = async (text: string) => {
      const lines = view.captureCharFrame().split("\n")
      const y = lines.findIndex((l) => l.includes(text) && !l.includes("(enter)") && !l.includes("Switch"))
      await act(async () => { await view.mockMouse.click(lines[y]!.indexOf(text) + 1, y) }); await settle()
    }
    await click("Active 1")
    expect(opened).toEqual([])
    expect(view.captureCharFrame()).toContain("› Active 1")
    await click("Active 1")
    expect(opened).toEqual(["live-1"])
    await click("+ New session")
    expect(opened).toHaveLength(2)
    expect(opened[1]).not.toBe("live-1")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("armed footer shows only Confirm and Cancel", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(2), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} onBack={() => {}} />)
  try {
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("Confirm (enter)")
    expect(frame).toContain("Cancel (esc)")
    expect(frame).not.toContain("Quit (q)")
    expect(frame).not.toContain("Back (esc)")
    expect(frame).not.toContain("ctrl+x)")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("hub exit dialog shows the key hint", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(8), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} overlay={<QuitScreen scope="hub" state={{ working: 0, total: 8, selected: 0 }} theme={themeFor("dark")} exiting={null} onPick={() => {}} />} />, 80, 18)
  try {
    await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("Move (←/→)")
    expect(frame).not.toContain("Switch (tab)")
    expect(frame).not.toContain("Tab switch")
    const lines = frame.split("\n")
    const top = lines.findIndex((l) => l.includes("Confirm exit")), bottom = lines.findIndex((l, i) => i > top && l.includes("╰"))
    expect(bottom - top + 1).toBeLessThanOrEqual(7)
    expect(lines.filter((l) => /(New session|Active \d)/.test(l) && !l.includes("(enter)")).length).toBeGreaterThanOrEqual(4)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("History footer does not offer Quit (q) because q types into the search", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(1), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} />)
  try {
    expect(view.captureCharFrame()).toContain("Quit (q)")
    await act(async () => { view.mockInput.pressTab() }); await settle()
    expect(view.captureCharFrame()).not.toContain("Quit (q)")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("hub footer never wraps at 60 columns and the exit dialog keeps list rows", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(9), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} onBack={() => {}} overlay={<QuitScreen scope="hub" state={{ working: 0, total: 9, selected: 0 }} theme={themeFor("dark")} exiting={null} onPick={() => {}} />} />, 60, 18)
  try {
    await settle()
    const lines = view.captureCharFrame().split("\n")
    expect(lines.filter((l) => /(New session|Active \d)/.test(l) && !l.includes("(enter)")).length).toBeGreaterThanOrEqual(4)
    const top = lines.findIndex((l) => l.includes("Confirm exit")), bottom = lines.findIndex((l, i) => i > top && l.includes("╰"))
    expect(bottom - top + 1).toBe(4)
    expect(lines.some((l) => /^\s*Quit \(q\)\s*$/.test(l))).toBe(false)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

const padded = (node: React.ReactNode) => <box flexGrow={1} flexDirection="column" paddingLeft={2} paddingRight={2}>{node}</box>

test("padded 80x18 with Back and Quit: footer is one row and the list keeps four rows", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(9), history })
  const { view, settle } = await mount(padded(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} onBack={() => {}} />), 80, 18)
  try {
    await settle()
    const lines = view.captureCharFrame().split("\n")
    const foot = lines.findIndex((l) => l.includes("Switch (tab)"))
    expect(foot).toBeGreaterThan(0)
    expect(lines[foot]).toContain("Back (esc)")
    expect(lines.filter((l) => l.includes("Quit (q)") || /^\s*Back \(esc\)\s*$/.test(l)).length).toBeLessThanOrEqual(1)
    expect(lines.filter((l) => /(New session|Active \d)/.test(l) && !l.includes("(enter)")).length).toBeGreaterThanOrEqual(4)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("padded 50 columns: footer drops segments instead of wrapping", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(3), history })
  const { view, settle } = await mount(padded(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} onBack={() => {}} />), 50, 18)
  try {
    await settle()
    const lines = view.captureCharFrame().split("\n")
    // The new-session row is selected (no Open); Switch drops first, so Back anchors the footer row.
    const foot = lines.findIndex((l) => l.includes("Back (esc)"))
    expect(foot).toBeGreaterThan(0)
    expect(lines[foot]).toContain("Back (esc)")
    for (const word of ["Quit (q)", "Stop (ctrl+x)", "Open (enter)", "New session"]) {
      const at = lines.findIndex((l) => l.includes(word) && !/^\s*[+›]/.test(l.trim()) )
      if (at >= 0 && word !== "New session") expect(at).toBe(foot)
    }
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("Ctrl+C while armed clears the arm", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(2), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onQuit={() => {}} />)
  try {
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    expect(view.captureCharFrame()).toContain("Stop Active 0")
    await act(async () => { view.mockInput.pressKey("c", { ctrl: true }) }); await settle()
    expect(view.captureCharFrame()).not.toContain("Stop Active")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("typing on Cooking does not filter and Esc goes back on the first press", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(3), history })
  let backs = 0
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} onBack={() => backs++} />)
  try {
    await act(async () => { await view.mockInput.typeText("zzz") }); await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("Active 0")
    expect(frame).toContain("Active 2")
    await act(async () => { view.mockInput.pressEscape(); await Bun.sleep(80) }); await settle()
    expect(backs).toBe(1)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("PageDown and End move the selection on Cooking and History", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(40), history })
  const opened: string[] = []
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={(id) => opened.push(id)} />, 100, 20)
  try {
    await act(async () => { view.mockInput.pressKey("END") }); await settle()
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(opened).toEqual(["live-39"])
    await act(async () => { view.mockInput.pressKey("HOME") }); await settle()
    await act(async () => { view.mockInput.pressKey("\u001b[6~") }); await settle()
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(opened[1]).toMatch(/^live-\d+$/)
    expect(opened[1]).not.toBe("live-0")
    await act(async () => { view.mockInput.pressTab() }); await settle()
    await act(async () => { view.mockInput.pressKey("END") }); await settle()
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(opened[2]).toBe("hist-b")
    expect(nativeMenuInput.current?.plainText ?? "").toBe("")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("a failed Stop keeps its error across the poll and clears on the next key", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(2), history })
  const kill = spyOn(paths, "killSession").mockRejectedValue(new Error("koma daemon kill failed: boom"))
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} />)
  try {
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    expect(view.captureCharFrame()).toContain("koma daemon kill failed: boom")
    await act(async () => { await new Promise((r) => setTimeout(r, 2300)) }); await settle()
    expect(list.mock.calls.length).toBeGreaterThan(1)
    expect(view.captureCharFrame()).toContain("koma daemon kill failed: boom")
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    expect(view.captureCharFrame()).not.toContain("kill failed")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore(); kill.mockRestore() }
})

test("the spinner interval runs only while a working row is on Cooking", async () => {
  const set = spyOn(globalThis, "setInterval")
  const intervals = () => set.mock.calls.filter((c) => c[1] === 80).length
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(2), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} />)
  try {
    expect(intervals()).toBe(0)
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
  const busy = spyOn(paths, "listSessions").mockResolvedValue({ live: [{ session_id: "w", name: "Busy", pwd: "/tmp", working: true }], history })
  const second = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} />)
  try {
    expect(intervals()).toBe(1)
    await act(async () => { second.view.mockInput.pressTab() }); await second.settle()
    expect(second.view.captureCharFrame()).toContain("Name, folder or id")
  } finally { await act(async () => { await second.view.dispose() }); busy.mockRestore(); set.mockRestore() }
  void settle
})

test("History shows its own placeholder and a no-match line", async () => {
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(1), history })
  const { view, settle } = await mount(<Hub theme={themeFor("dark")} onOpen={() => {}} />)
  try {
    await act(async () => { view.mockInput.pressTab() }); await settle()
    expect(view.captureCharFrame()).toContain("Name, folder or id")
    await act(async () => { await view.mockInput.typeText("qqqq") }); await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("No sessions match")
    expect(frame).not.toContain("Nothing here yet")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

test("ctrl+n opens a new session; the stop prompt shows the short id on the footer row", async () => {
  const opened: string[] = []
  const list = spyOn(paths, "listSessions").mockResolvedValue({ live: live(3), history })
  const { view, settle } = await mount(padded(<Hub theme={themeFor("dark")} onOpen={(id) => opened.push(id)} onQuit={() => {}} onBack={() => {}} />), 100, 20)
  try {
    await settle()
    let frame = view.captureCharFrame()
    expect(frame).toContain("New session (ctrl+n)")
    expect(frame).not.toContain("Stop (ctrl+x)")
    expect(frame).not.toContain("Open (enter)")
    expect(frame).toContain("Cooking · 3")
    await act(async () => { view.mockInput.pressKey("n", { ctrl: true }) }); await settle()
    expect(opened.length).toBe(1)
    await act(async () => { view.mockInput.pressArrow("down") }); await settle()
    expect(view.captureCharFrame()).toContain("Stop (ctrl+x)")
    await act(async () => { view.mockInput.pressKey("x", { ctrl: true }) }); await settle()
    frame = view.captureCharFrame()
    const line = frame.split("\n").find((l) => l.includes("Confirm (enter)"))!
    expect(line).toMatch(/Stop .*\([0-9a-z-]{1,8}\)\?/)
    expect(line).toContain("Cancel (esc)")
  } finally { await act(async () => { await view.dispose() }); list.mockRestore() }
})

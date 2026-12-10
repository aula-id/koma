import { expect, test, beforeEach, afterEach } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView, standingsFit } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import { themeFor } from "./theme.ts"
import { withTips } from "./tips-test-helper.ts"

// These tests look at the tips line, which is off unless /tips turned it on.
let restoreTips = () => {}
beforeEach(() => { restoreTips = withTips(true) })
afterEach(() => restoreTips())

const theme = themeFor("dark")
const table = Array.from({ length: 9 }, (_, i) => ({ avatar: `a${i}`, display: `Agent${i}`, alias: `A${i}`, role: "red", lane: "work", phase: "running", task: `task ${i}`, started_ms: 1000, last_event_ms: 97_000, steps: 3, last_tool: "grep", error: "" }))
const events = Array.from({ length: 30 }, (_, i) => ({ at_ms: 99_000 - i * 1000, avatar: "a1", marker: "o", label: `event-${i}` }))
const map = Array.from({ length: 20 }, (_, i) => `goal line ${i}`).join("\n")
const panes: any = { lanes: "", swim: "", shelf: "", map, table, events, nowMs: 100_000 }
const counts = { open: 12, verified: 34, returned: 5, reports: 2 }
const few = [say("you", "scan the staging api"), say("chief", "Scope check first.", "chat"), say("red", "Found a token.", "chat")]
const many: Line[] = Array.from({ length: 60 }, (_, i) => say(i % 2 ? "chief" : "you", `message number ${i}`, "chat"))

function Harness({ initial, lines, over }: { initial: string; lines: Line[]; over: Record<string, unknown> }) {
  const [draft, setDraft] = useState(initial)
  return (
    <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}>
      <RoomView theme={theme} lines={lines} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={() => {}} {...over} />
    </box>
  )
}

async function open(width: number, height: number, initial = "", lines: Line[] = few, over: Record<string, unknown> = {}) {
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Harness initial={initial} lines={lines} over={over} />, { width, height }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  await settle()
  /** The frame once `text` is on it. Markdown bodies paint a few frames late, later on a loaded run. */
  const shows = async (text: string) => {
    const end = Date.now() + 3000
    while (!view.captureCharFrame().includes(text) && Date.now() < end) await settle()
    return view.captureCharFrame()
  }
  return { view, settle, shows, frame: () => view.captureCharFrame(), close: () => act(async () => { await view.dispose() }) }
}

/**
 * The long transcript with its bodies painted. They paint in order as the highlighter
 * answers, so once the newest is on screen the rows above it are too.
 */
async function openLong(width: number, height: number, over: Record<string, unknown> = {}) {
  const r = await open(width, height, "", many, over)
  await r.shows("message number 59")
  return r
}

async function status(width: number, height: number) {
  const r = await open(width, height, "/status")
  await act(async () => { await r.view.mockInput.pressEnter() })
  await r.settle()
  return r
}

test("the lane table keeps its age column at 80 columns inside the app padding", async () => {
  for (const [w, h] of [[80, 18], [100, 40], [160, 45]] as const) {
    const r = await status(w, h)
    const text = r.frame()
    await r.close()
    expect(text).toContain("age")
    const row = text.split("\n").find((line) => line.includes("Agent0")) ?? ""
    expect(row).toMatch(/3\s+grep\s+3s|3\s+3s/)
  }
})

test("the header is one line at 50 columns and nothing runs together", async () => {
  const r = await open(50, 24)
  const text = r.frame()
  await r.close()
  const head = text.split("\n").find((line) => line.includes("secure room")) ?? ""
  expect(head).not.toContain("secure room1")
  expect(head).toMatch(/secure room\s+12 open/)
  const ram = text.split("\n").find((line) => line.includes("RAM")) ?? ""
  expect(ram).toMatch(/RAM\[\d+mb\]/)
})

test("a hint takes its own row and keeps the suggestion", async () => {
  const r = await open(50, 24, "/shelv")
  await act(async () => { await r.view.mockInput.pressEnter() })
  await r.settle()
  const text = r.frame()
  await r.close()
  expect(text).toContain("did you mean /shelf?")
  const head = text.split("\n").find((line) => line.includes("secure room")) ?? ""
  expect(head).not.toContain("no command")
})

test("minions that do not fit leave a +N before RAM", async () => {
  const r = await open(50, 24)
  const text = r.frame()
  await r.close()
  const footer = text.split("\n").find((line) => line.includes("RAM")) ?? ""
  expect(footer).toMatch(/\+\d+\s+RAM\[/)
})

test("standingsFit leaves room for the +N marker", () => {
  expect(standingsFit([4, 4, 4], 100)).toBe(3)
  expect(standingsFit([4, 4, 4], 11)).toBe(1)
  expect(standingsFit([4, 4, 4], 3)).toBe(0)
})

test("/status keeps three rows for Goals and Activity at 80x24 and shows tabs under 24 rows", async () => {
  const tall = await status(80, 24)
  const wide = tall.frame()
  await tall.close()
  expect(wide).toContain("goal line 0")
  expect(wide).toContain("event-0")
  expect(wide).toContain("tab panel")
  const bottom = wide.split("\n").filter((line) => line.includes("╰"))
  expect(bottom.length).toBeGreaterThanOrEqual(3)

  const short = await status(80, 18)
  const first = short.frame()
  expect(first).toContain("[Lanes]")
  expect(first).toContain("tab panel · ↑↓ space pgup/pgdn scroll · esc back")
  await act(async () => { short.view.mockInput.pressTab() })
  await short.settle()
  const goals = short.frame()
  expect(goals).toContain("[Goals and gates]")
  expect(goals).toContain("goal line 0")
  await act(async () => { short.view.mockInput.pressKeys(["\x1b[6~"]) })
  await short.settle()
  expect(short.frame()).not.toContain("goal line 0")
  await act(async () => { short.view.mockInput.pressTab() })
  await short.settle()
  expect(short.frame()).toContain("event-0")
  await short.close()
})

test("PgUp, PgDn, Ctrl+End and End move the transcript", async () => {
  const r = await openLong(100, 30)
  expect(r.frame()).toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[5~"]) })
  await r.settle()
  const up = r.frame()
  expect(up).not.toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[6~"]) })
  await r.settle()
  expect(await r.shows("message number 59")).toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[1;5H"]) })
  await r.settle()
  expect(r.frame()).not.toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[1;5F"]) })
  await r.settle()
  expect(await r.shows("message number 59")).toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[5~"]) })
  await r.settle()
  expect(r.frame()).not.toContain("message number 59")
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[F"]) })
  await r.settle()
  expect(await r.shows("message number 59")).toContain("message number 59")
  await r.close()
})

test("with the popup open at 80x18 there is no half transcript", async () => {
  const r = await open(80, 18, "/")
  const text = r.frame()
  await r.close()
  expect(text).not.toContain("scan the staging api")
  expect(text).toContain("/status")
  const open10 = await open(100, 40, "/")
  expect(open10.frame()).toContain("scan the staging api")
  await open10.close()
})

test("lane rows keep the age column when the rows scroll", async () => {
  for (const [w, h] of [[80, 24], [100, 24]] as const) {
    const r = await status(w, h)
    const text = r.frame()
    await r.close()
    const row = text.split("\n").find((line) => line.includes("Agent0")) ?? ""
    expect(row).toContain("3s")
  }
})

test("a scrolled-up transcript keeps its place while the popup opens and closes at 80x18", async () => {
  const r = await openLong(80, 18)
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[5~"]) })
  await r.settle()
  const before = r.frame().split("\n").slice(0, 4).join("\n")
  expect(r.frame()).not.toContain("message number 59")
  await act(async () => { await r.view.mockInput.typeText("/") })
  await r.settle()
  await act(async () => { r.view.mockInput.pressBackspace() })
  await r.settle()
  expect(r.frame().split("\n").slice(0, 4).join("\n")).toBe(before)
  await r.close()
})

test("a hint replaces the tips row and does not move the transcript", async () => {
  const quiet = await openLong(80, 24)
  const rowOf = (text: string) => text.split("\n").findIndex((line) => line.includes("message number 59"))
  const base = rowOf(quiet.frame())
  await quiet.close()
  const r = await open(80, 24, "/nope")
  await act(async () => { await r.view.mockInput.pressEnter() })
  await r.settle()
  expect(r.frame()).toContain("/nope")
  await r.close()
  const hinted = await openLong(80, 24, { flash: "screen: x" })
  expect(rowOf(hinted.frame())).toBe(base)
  await hinted.close()
})

test("paging keys with the popup open do not move the hidden transcript", async () => {
  const r = await openLong(80, 18)
  const before = r.frame().split("\n").slice(0, 6).join("\n")
  await act(async () => { await r.view.mockInput.typeText("/") })
  await r.settle()
  await act(async () => { r.view.mockInput.pressKeys(["\x1b[5~"]) })
  await r.settle()
  await act(async () => { r.view.mockInput.pressBackspace() })
  await r.settle()
  expect(r.frame().split("\n").slice(0, 6).join("\n")).toBe(before)
  await r.close()
})

test("the footer stays on the same row when the popup hides the transcript", async () => {
  const ramRow = (text: string) => text.split("\n").findIndex((line) => line.includes("RAM["))
  const shut = await open(80, 18, "")
  const rowShut = ramRow(shut.frame())
  await shut.close()
  const r = await open(80, 18, "/")
  const rowOpen = ramRow(r.frame())
  await r.close()
  expect(rowOpen).toBeGreaterThan(0)
  expect(rowOpen).toBe(rowShut)
})

test("the Ctrl+C tip no longer promises a confirmation", async () => {
  const { ROOM_TIPS } = await import("./room-composer.tsx")
  expect(ROOM_TIPS.join("\n")).not.toContain("asks before leaving")
  expect(ROOM_TIPS.filter((t) => t.includes("Esc stops") || t.includes("Esc or") || t.includes("or Esc stops"))).toHaveLength(1)
  expect(ROOM_TIPS.join("\n")).toContain("Ctrl+C or Esc stops what is being said")
  expect(ROOM_TIPS).toContain("Ctrl+C or Esc stops what is being said; /leave goes back to the chat")
  for (const tip of ROOM_TIPS.filter((t) => /stops|stop red|clears the draft/.test(t))) expect([...tip].length).toBeLessThanOrEqual(80 - 12)
  expect(ROOM_TIPS).toContain("Esc twice clears the draft; Up on the empty box brings it back")
})

test("a second Esc warns first, clears the draft, and Up on the empty box restores it once", async () => {
  const r = await open(100, 24, "keep this")
  await act(async () => { r.view.mockInput.pressEscape() })
  await act(async () => { await new Promise((res) => setTimeout(res, 120)) })
  await r.settle()
  expect(r.frame()).toContain("Esc again clears the draft")
  await act(async () => { r.view.mockInput.pressEscape() })
  await act(async () => { await new Promise((res) => setTimeout(res, 120)) })
  await r.settle()
  expect(r.frame()).not.toContain("keep this")
  await act(async () => { r.view.mockInput.pressArrow("up") })
  await r.settle()
  expect(r.frame()).toContain("keep this")
  // Erase the restored text by hand: the stash is spent, so Up on the empty box brings nothing back.
  for (let i = 0; i < 9; i++) await act(async () => { r.view.mockInput.pressBackspace() })
  await r.settle()
  expect(r.frame()).not.toContain("keep this")
  await act(async () => { r.view.mockInput.pressArrow("up") })
  await r.settle()
  expect(r.frame()).not.toContain("keep this")
  await r.close()
})

test("Esc on an empty draft shows no notice and Up brings nothing back", async () => {
  const r = await open(100, 24, "")
  await act(async () => { r.view.mockInput.pressEscape() })
  await r.settle()
  expect(r.frame()).not.toContain("Esc again clears the draft")
  await act(async () => { r.view.mockInput.pressArrow("up") })
  await r.settle()
  expect(r.frame()).not.toContain("keep this")
  await r.close()
})

test("/STATUS opens the status screen; /status foo keeps the draft and sends nothing", async () => {
  const sent: string[] = []
  const upper = await open(100, 24, "/STATUS", few, { onSend: (t: string) => sent.push(t) })
  await act(async () => { await upper.view.mockInput.pressEnter() })
  await upper.settle()
  expect(upper.frame()).toContain("Lanes")
  await upper.close()
  const extra = await open(100, 24, "/status foo", few, { onSend: (t: string) => sent.push(t) })
  await act(async () => { await extra.view.mockInput.pressEnter() })
  await extra.settle()
  const text = extra.frame()
  await extra.close()
  expect(text).toContain("/status takes no argument")
  expect(text).toContain("/status foo")
  expect(sent).toEqual([])
})

const pickerModels = {
  choices: [{ id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" }],
  lanes: [
    { avatar: "red", display: "Lab Red", lane: "work", model: "x" },
    { avatar: "blue", display: "Lab Blue", lane: "work", model: "y" },
  ],
}

async function picker(width: number, height: number, set: (a: string, l: string, m: string) => void = () => {}) {
  function H() {
    const [n, setN] = useState("")
    return <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}><RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="/model" onDraft={() => {}} onSend={() => {}} models={pickerModels} notice={n} onOpenModels={() => {}} onSetModel={(a, l, m) => { set(a, l, m); setN("refused: no key for Fast") }} /></box>
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width, height }) })
  const text = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }); return view.captureCharFrame() }
  const press = async (name: string) => { await act(async () => { view.mockInput.pressArrow(name as "up") }) }
  const enter = async () => { await act(async () => { await view.mockInput.pressEnter() }) }
  await enter()
  return { view, text, press, enter, close: () => act(async () => { await view.dispose() }) }
}

/** The row of the line that holds `needle`, or -1. */
const rowOf = (frame: string, needle: string) => frame.split("\n").findIndex((l) => l.includes(needle))
/** The row carrying the selection marker. */
const marked = (frame: string) => frame.split("\n").findIndex((l) => /^\s*[>▸❯]/.test(l.trimStart().padStart(l.length)) && (l.includes("Lab Red") || l.includes("Lab Blue")))

test("the model picker shows a refusal over the success line, returns to the edited minion and shows its keys", async () => {
  const picks: string[][] = []
  const p = await picker(100, 28, (a, l, m) => picks.push([a, l, m]))
  let t = await p.text()
  expect(t).toContain("↑↓ move · enter chooses · esc back")
  await p.press("down")
  await p.enter()
  t = await p.text()
  expect(t).toContain("Lab Blue · work model")
  expect(t).toContain("type to search")
  await p.press("down")
  await p.enter()
  expect(picks).toEqual([["blue", "work", "m1"]])
  t = await p.text()
  expect(t).toContain("refused: no key for Fast")
  expect(t).not.toContain("Lab Blue · work → Fast")
  // Back on the minion step the selection is the edited minion, not the first row.
  await p.enter()
  t = await p.text()
  expect(t).toContain("Lab Blue · work model")
  expect(t).not.toContain("Lab Red · work model")
  await p.close()
})

test("model picker list keys stop at both ends", async () => {
  const p = await picker(100, 28)
  const sel = async () => {
    await p.enter()
    const t = await p.text()
    await act(async () => { p.view.mockInput.pressEscape(); await new Promise((r) => setTimeout(r, 120)) })
    return t.includes("Lab Blue · work model") ? "blue" : t.includes("Lab Red · work model") ? "red" : "?"
  }
  // Up at the first row stays on it.
  await p.press("up")
  expect(await sel()).toBe("red")
  // Down three times from the top ends on the last row; the old modulo would be back on the first.
  await p.press("down"); await p.press("down"); await p.press("down")
  expect(await sel()).toBe("blue")
  await p.close()
})

test("q goes back on the minion and lane steps but is typed in the model search", async () => {
  const p = await picker(100, 28)
  await p.enter()
  let t = await p.text()
  expect(t).toContain("Lab Red · work model")
  await act(async () => { await p.view.mockInput.typeText("q") })
  t = await p.text()
  expect(t).toContain("Lab Red · work model")
  expect(t).toContain("q")
  await act(async () => { p.view.mockInput.pressEscape(); await new Promise((r) => setTimeout(r, 120)) })
  t = await p.text()
  expect(t).toContain("Which minion")
  await act(async () => { await p.view.mockInput.typeText("q") })
  t = await p.text()
  expect(t).not.toContain("Which minion")
  await p.close()
})

test("the model picker hint drops search first and never cuts esc back at 50 columns", async () => {
  const { pickerHint } = await import("./room-model.tsx")
  expect(pickerHint(true, 80)).toBe("↑↓ move · enter chooses · type to search · esc back")
  expect(pickerHint(true, 40)).toBe("↑↓ move · enter chooses · esc back")
  expect(pickerHint(true, 20)).toBe("↑↓ move · esc back")
  const p = await picker(50, 24)
  await p.enter()
  const t = await p.text()
  expect(t).toContain("esc back")
  expect(t).not.toContain("type to sear")
  await p.close()
})

test("the caret lands at the end of a CJK draft the screen sets", async () => {
  let set!: (text: string) => void
  function H() {
    const [draft, setDraft] = useState("")
    set = setDraft
    return <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}><RoomView theme={theme} lines={few} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={() => {}} /></box>
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 24 }) })
  await act(async () => { set("日本語") })
  await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce() })
  await act(async () => { await view.mockInput.typeText("x") })
  await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce() })
  expect(view.captureCharFrame()).toContain("日本語x")
  await act(async () => { await view.dispose() })
})

import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { Document, DraftContext, FieldList, Fullscreen, InputField, Lines, Note, Overlay, OVERLAY_HEIGHT, fitAside, fitAsideText, fitHint, nativeMenuInput } from "./bits.tsx"
import { themeFor } from "../theme.ts"

const theme = themeFor("dark")
const rows = (count: number) => Array.from({ length: count }, (_, index) => ({ label: `row-${index}` }))

async function render(node: React.ReactNode, width: number, height: number) {
  const view = await testRender(node, { width, height })
  for (let pass = 0; pass < 3; pass++) await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
  return view
}
const settle = async (view: { waitForVisualIdle(): Promise<void>; renderOnce(): Promise<void> }) => { for (let pass = 0; pass < 3; pass++) await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() }) }

test("wheel moves the window, not the selection, and never presses", async () => {
  let presses = 0
  const list = rows(40)
  const view = await render(<Fullscreen title="t" hint="h" theme={theme}><Lines rows={list} selected={0} theme={theme} onPress={() => { presses++ }} /></Fullscreen>, 80, 18)
  try {
    const first = (frame: string) => /row-(\d+)/.exec(frame)![1]
    expect(first(view.captureCharFrame())).toBe("0")
    for (let tick = 0; tick < 5; tick++) await act(async () => { await view.mockMouse.scroll(10, 8, "down") })
    await settle(view)
    expect(Number(first(view.captureCharFrame()))).toBeGreaterThan(0)
    expect(presses).toBe(0)
  } finally { await act(async () => { await view.dispose() }) }
})

test("selection change drops the wheel offset so the selection is visible", async () => {
  let setSel = (_: number) => {}
  function Harness() {
    const [sel, set] = (require("react") as typeof import("react")).useState(0)
    setSel = set
    return <Fullscreen title="t" hint="h" theme={theme}><Lines rows={rows(40)} selected={sel} theme={theme} onPress={() => {}} /></Fullscreen>
  }
  const view = await render(<Harness />, 80, 18)
  try {
    for (let tick = 0; tick < 5; tick++) await act(async () => { await view.mockMouse.scroll(10, 8, "down") })
    await act(async () => { setSel(1) })
    await settle(view)
    expect(view.captureCharFrame()).toContain("row-1")
  } finally { await act(async () => { await view.dispose() }) }
})

test("Lines in an Overlay show the rail without the rail prop", async () => {
  const view = await render(<Overlay title="t" hint="h" theme={theme}><Lines rows={rows(31)} selected={0} theme={theme} onPress={() => {}} /></Overlay>, 60, 14)
  try { expect(view.captureCharFrame()).toContain("█") } finally { await act(async () => { await view.dispose() }) }
})

test("Lines in a two-row Fullscreen box keep all rows and tag the position", async () => {
  const view = await render(<Fullscreen title="t" hint="h" theme={theme} contentHeight={2}><Lines rows={rows(20)} selected={0} theme={theme} onPress={() => {}} /></Fullscreen>, 80, 10)
  try { expect(view.captureCharFrame()).toContain("2/20 ↓") } finally { await act(async () => { await view.dispose() }) }
})

test("FieldList marks hidden fields on its borders", async () => {
  const fields = Array.from({ length: 6 }, (_, index) => ({ label: `f${index}`, detail: "v" }))
  for (const [selected, marker] of [[0, "↓ 3 more"], [5, "↑ 3 more"]] as const) {
    const view = await render(<box height={9} flexDirection="column"><FieldList rows={fields} selected={selected} theme={theme} onPress={() => {}} /></box>, 60, 9)
    try { expect(view.captureCharFrame()).toContain(marker) } finally { await act(async () => { await view.dispose() }) }
  }
})

test("overlay hint is cut at a separator and stays on one row", () => {
  const hint = "enter select · esc close · ctrl+x remove · ctrl+p pin item"
  expect(hint.length).toBeGreaterThan(50)
  const cut = fitHint(hint, 44)
  expect(cut.endsWith(" …")).toBe(true)
  expect([...cut].length).toBeLessThanOrEqual(44)
  expect(fitHint("short", 44)).toBe("short")
})

test("overlay with a long hint keeps its height and indents the hint one column", async () => {
  const hint = "x".repeat(10) + " · " + "y".repeat(45)
  const view = await render(<box paddingLeft={2} paddingRight={2}><Overlay title="t" hint={hint} theme={theme}><text>body</text></Overlay></box>, 50, 14)
  try {
    const lines = view.captureCharFrame().split("\n")
    const top = lines.findIndex((line) => line.includes("╭"))
    expect(lines[top + OVERLAY_HEIGHT - 1]).toContain("╰")
    const row = lines.findIndex((line) => line.includes("xxxxxxxxxx"))
    expect(row).toBe(top + OVERLAY_HEIGHT - 2)
    expect(lines[row]!.indexOf("x")).toBe(lines[top]!.indexOf("╭") + 2)
    expect(lines[row]).toContain("…")
  } finally { await act(async () => { await view.dispose() }) }
})

test("Note text sits one column inside the border", async () => {
  const view = await render(<box border width={30} height={3}><Note text="hello" theme={theme} /></box>, 30, 3)
  try { expect(view.captureCharFrame().split("\n")[1]!.indexOf("hello")).toBe(2) } finally { await act(async () => { await view.dispose() }) }
})

test("a long label keeps its minimum share next to a long aside", () => {
  const label = "L".repeat(40)
  const aside = "a".repeat(10) + " · " + "b".repeat(21)
  const shown = fitAside(label, aside, 46)
  expect([...shown.replace("…", "")].length).toBeGreaterThanOrEqual(8)
  const text = fitAsideText(aside, 46 - [...shown].length - 1)
  expect([...shown].length + 1 + [...text].length).toBeLessThanOrEqual(46)
  expect(fitAsideText("one · two", 5)).toBe("one")
})

test("secret bullets sit under the real text", async () => {
  const view = await render(<DraftContext.Provider value={() => {}}><InputField field="k" secret editing label="Key" value="" theme={theme} /></DraftContext.Provider>, 40, 4)
  try {
    await act(async () => { await view.mockInput.typeText("hunter2") })
    await settle(view)
    const lines = view.captureCharFrame().split("\n")
    const row = lines.find((line) => line.includes("•"))!
    expect(row.indexOf("•")).toBe(lines.find((line) => line.includes("╭"))!.indexOf("╭") + 2)
    expect(row).not.toContain("hunter2")
    expect(row.split("•").length - 1).toBe(7)
  } finally { await act(async () => { await view.dispose() }) }
})

test("digits fields drop non-digits before emitting", async () => {
  const seen: string[] = []
  const view = await render(<DraftContext.Provider value={(_, value) => { seen.push(value) }}><InputField field="Max turns" editing label="Max turns" value="" theme={theme} /></DraftContext.Provider>, 40, 4)
  try {
    for (const ch of "a1b2") { await act(async () => { await view.mockInput.typeText(ch) }) }
    await settle(view)
    expect(seen).toEqual(["1", "12"])
    expect(nativeMenuInput.current?.plainText).toBe("12")
  } finally { await act(async () => { await view.dispose() }) }
})

test("Document pages down while a single-line field is active", async () => {
  const view = await render(<box flexDirection="column" height={12}><DraftContext.Provider value={() => {}}><InputField field="query" editing label="Search" value="" theme={theme} /></DraftContext.Provider><Document>{Array.from({ length: 60 }, (_, index) => <text key={index}>{`line ${index}`}</text>)}</Document></box>, 40, 12)
  try {
    expect(nativeMenuInput.current).not.toBeNull()
    await act(async () => { view.mockInput.pressKey("\u001b[6~") })
    await settle(view)
    expect(view.captureCharFrame()).not.toContain("line 0")
  } finally { await act(async () => { await view.dispose() }) }
})

test("a field seeded with wide characters starts with the caret at the end", async () => {
  const view = await render(<DraftContext.Provider value={() => {}}><InputField field="query" editing label="Q" value="日本" theme={theme} /></DraftContext.Provider>, 40, 4)
  try {
    const node = nativeMenuInput.current!
    expect(node.plainText).toBe("日本")
    expect(node.cursorOffset).toBe(4)
  } finally { await act(async () => { await view.dispose() }) }
})

test("radio rows draw (●) / ( ) and overlay cursor rows get a selection bar with a chevron", async () => {
  const dark = themeFor("dark")
  const view = await testRender(<Lines rows={[{ label: "dark", radio: true }, { label: "light", radio: false }]} selected={1} theme={dark} visible={2} onPress={() => {}} />, { width: 40, height: 4 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const frame = view.captureCharFrame()
    expect(frame).toContain("(●)")
    expect(frame).toContain("( )")
    expect(frame).not.toContain("[─●]")
    expect(frame).toContain("› light")
  } finally { await act(async () => { await view.dispose() }) }
})

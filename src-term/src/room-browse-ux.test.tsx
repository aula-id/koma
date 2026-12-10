import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useMemo, useState, type ComponentProps, type ReactNode } from "react"
import { useRenderer } from "@opentui/react"
import { SyntaxStyle } from "@opentui/core"
import { BrowseScreen, fitHints, hintSegments, selectedGoal, tableFor, type BrowseData, type BrowseView, type OpenItem } from "./room-browse.tsx"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
const node = (id: string, label: string, rank: number, row: number, resource_key = "") => ({ id, label, kind: "fact", status: "", severity: "", note: "", resource_key, rank, row })
const goal = (key: string, ids: string[]) => ({ goal_key: key, open: 0, verified: 0, returned: 0, edges: [], nodes: ids.map((id, i) => node(id, `step ${id}`, i, 0)) })
const data: BrowseData = {
  shelf: [
    { key: "claims/a", revision: 1, updated: 0, kind: "claim", title: "Claim A", status: "" },
    { key: "claims/b", revision: 1, updated: 0, kind: "claim", title: "Claim B", status: "" },
  ],
  goals: [goal("alpha", ["a1", "a2"]), goal("beta", ["b1", "b2"]), goal("gamma", ["g1"])],
  reports: [],
}
const itemA: OpenItem = { key: "claims/a", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", summary: "first body", evidence_keys: ["claims/b"] }) }
const itemB: OpenItem = { key: "claims/b", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", summary: "second body" }) }

type View = Awaited<ReturnType<typeof testRender>>

function Host(props: Omit<ComponentProps<typeof BrowseScreen>, "syntaxStyle">) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  return <BrowseScreen {...props} syntaxStyle={style} />
}

/** A parent that, like the room, pads the screen and serves one item at a time on request. */
function Room({ view, d, items, log, delay = 0 }: { view: BrowseView; d: BrowseData; items: Record<string, OpenItem>; log: string[]; delay?: number }) {
  const [item, setItem] = useState<OpenItem | null>(null)
  return (
    <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}>
      <Host view={view} theme={theme} data={d} item={item} onOpenItem={(k) => { log.push(k); if (delay) setTimeout(() => setItem(items[k] ?? null), delay); else setItem(items[k] ?? null) }} onRefresh={() => {}} onBack={() => log.push("back")} />
    </box>
  )
}

async function mount(view: BrowseView, w: number, h: number, d = data, log: string[] = [], items: Record<string, OpenItem> = { [itemA.key]: itemA, [itemB.key]: itemB }, delay = 0) {
  let screen!: View
  await act(async () => { screen = await testRender(<Room view={view} d={d} items={items} log={log} delay={delay} />, { width: w, height: h }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await screen.renderOnce() }) }
  const press = async (run: () => unknown) => { await act(async () => { await run() }); await settle() }
  await settle()
  return { screen, log, settle, press, text: () => screen.captureCharFrame(), arrow: (d: "up" | "down") => press(() => screen.mockInput.pressArrow(d)), key: (k: string) => press(() => screen.mockInput.pressKey(k)), done: () => act(async () => { await screen.dispose() }) }
}

test("room-01: back from a followed link shows the previous item again", async () => {
  const t = await mount("shelf", 100, 30)
  await t.arrow("down")
  await t.press(() => t.screen.mockInput.pressEnter())
  expect(t.text()).toContain("first body")
  await t.press(() => t.screen.mockInput.pressEnter())
  expect(t.text()).toContain("second body")
  await act(async () => { t.screen.mockInput.pressEscape(); await new Promise((r) => setTimeout(r, 60)) })
  await t.settle()
  expect(t.text()).toContain("first body")
  expect(t.text()).not.toContain("Loading")
  await t.done()
})

test("room-02: g opens the graph of the goal that is selected in the tree", async () => {
  const t = await mount("trajectory", 100, 30)
  // alpha, a1, a2, beta, b1: step down to a node of beta.
  for (let i = 0; i < 4; i++) await t.arrow("down")
  await t.key("g")
  expect(t.text()).toContain("beta 2/3")
  expect(selectedGoal(data.goals, "node:beta:b2")).toEqual({ index: 1, node: "b2" })
  expect(selectedGoal(data.goals, "goal:gamma")).toEqual({ index: 2, node: null })
  await t.done()
})

test("room-03: ] at the last goal and [ at the first keep the selection; tab starts at the first box", async () => {
  const t = await mount("trajectory", 100, 30)
  await t.key("g")
  expect(t.text()).toContain("alpha 1/3")
  await t.key("[")
  expect(t.text()).toContain("alpha 1/3")
  expect(t.text()).toMatch(/alpha 1\/3 · \S+ step/)
  await t.key("]")
  await t.key("]")
  expect(t.text()).toContain("gamma 3/3")
  await t.key("]")
  expect(t.text()).toContain("gamma 3/3")
  expect(t.text()).toMatch(/gamma 3\/3 · \S+ step g1/)
  await t.done()
})

test("room-01: back through an asynchronous host ends on the previous item, not Loading", async () => {
  const ssrf: OpenItem = { key: "claims/web/ssrf", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", summary: "ssrf body", evidence_keys: ["evidence/ssrf-1"] }) }
  const ev: OpenItem = { key: "evidence/ssrf-1", revision: 1, updated: 0, content: JSON.stringify({ kind: "evidence", summary: "evidence body" }) }
  const d: BrowseData = { shelf: [{ key: "claims/web/ssrf", revision: 1, updated: 0, kind: "claim", title: "SSRF", status: "" }], goals: [], reports: [] }
  const t = await mount("shelf", 100, 30, d, [], { [ssrf.key]: ssrf, [ev.key]: ev }, 10)
  await t.arrow("down")
  await t.press(() => t.screen.mockInput.pressArrow("right"))
  await t.arrow("down")
  await t.press(() => t.screen.mockInput.pressEnter())
  await t.settle()
  expect(t.text()).toContain("ssrf body")
  await t.press(() => t.screen.mockInput.pressEnter())
  await t.settle()
  expect(t.text()).toContain("evidence body")
  await t.press(() => t.screen.mockInput.pressEscape())
  await t.settle()
  const text = t.text()
  expect(text).toContain("ssrf body")
  expect(text).toContain("links (1)")
  expect(text).not.toContain("Loading")
  await t.done()
})

test("room-03: tab after a real goal switch reaches the second node; tab reaches the second node", async () => {
  const t = await mount("trajectory", 100, 30)
  await t.key("g")
  await t.key("]")
  expect(t.text()).toMatch(/beta 2\/3 · \S+ step b1/)
  await t.key("\t")
  expect(t.text()).toMatch(/beta 2\/3 · \S+ step b2/)
  await t.done()
})


const place = (node: ReactNode, w: number, h: number) => testRender(<box paddingLeft={2} paddingRight={2} flexGrow={1}>{node}</box>, { width: w, height: h })

async function detailOf(item: OpenItem, w: number, h: number, d: BrowseData = data) {
  let screen!: View
  await act(async () => { screen = await place(<Host view="shelf" theme={theme} data={d} item={item} onOpenItem={() => {}} onRefresh={() => {}} onBack={() => {}} />, w, h) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await screen.renderOnce() }) }
  await settle()
  await act(async () => { screen.mockInput.pressArrow("down"); await new Promise((r) => setTimeout(r, 40)) })
  await settle()
  await act(async () => { await screen.mockInput.pressEnter() })
  await settle()
  return { screen, settle, text: () => screen.captureCharFrame(), done: () => act(async () => { await screen.dispose() }) }
}

const longTitle = "A fairly long title whose last word is verified"
const manyItems = (n: number) => Array.from({ length: n }, (_, i) => ({ key: `notes/n${String(i).padStart(2, "0")}`, revision: 1, updated: 0, kind: "note", status: "", title: i === 0 ? longTitle : "" }))

test("room-04, room-17: no second layer of padding, the list fills to the border and a long title ends whole", async () => {
  for (const [w, h] of [[80, 18], [100, 40]] as const) {
    const t = await mount("shelf", w, h, { shelf: manyItems(90), goals: [], reports: [] })
    const lines = t.text().split("\n")
    expect(lines[1]).toMatch(/^ {2}Koma/)
    // The shelf also has a Search box above the list (three rows and the gap above).
    const border = lines.findLastIndex((l) => l.includes("╰"))
    const top = lines.findIndex((l) => l.includes("╭─ shelf"))
    expect(border - top - 1).toBe(h - 7 - 4)
    expect(lines[border - 1].trim().replace(/[│]/g, "").trim().length).toBeGreaterThan(0)
    expect(lines.findIndex((l) => l.includes("esc clears or closes")) - border).toBe(1)
    expect(lines.join("\n")).toMatch(/verified\b/)
    await t.done()
  }
})

test("room-06: the footer ends on a whole segment on shelf, trajectory and graph at 50, 80 and 100 columns", async () => {
  for (const [w, h] of [[50, 24], [80, 18], [100, 40]] as const) {
    for (const view of ["shelf", "trajectory", "graph"] as const) {
      const t = await mount(view === "graph" ? "trajectory" : view, w, h)
      if (view === "graph") await t.key("g")
      const lines = t.text().split("\n")
      const at = lines.findIndex((l) => /esc (clears or closes|closes|tree)/.test(l))
      expect(at).toBeGreaterThan(0)
      const hint = lines[at].trim()
      const segs = hintSegments(false, false, view === "graph", view === "graph" ? "trajectory" : view)
      const ends = segs.map((_, n) => segs.slice(0, n + 1).join(" · "))
      expect(ends).toContain(hint)
      await t.done()
    }
  }
  const segs = hintSegments(false, false, false, "trajectory")
  expect(fitHints(segs, 30)).toContain("esc closes")
  expect(fitHints(segs, 30)).toContain("g graph")
  expect(fitHints(segs, 30)).not.toContain("click")
  expect(fitHints(segs, 200)).toBe(segs.join(" · "))
  expect(hintSegments(false, false, true, "trajectory")).toContain("t tree")
})

const linky = (n: number): OpenItem => ({ key: "claims/a", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", summary: "s", evidence_keys: Array.from({ length: n }, (_, i) => `evidence/e${i}`) }) })

test("room-14: a long link list is windowed, says so, and leaves the body five rows", async () => {
  const t = await detailOf(linky(10), 80, 18)
  const text = t.text()
  expect(text).toMatch(/links 1–\d of 10/)
  const lines = text.split("\n")
  const top = lines.findIndex((l) => l.includes("╭"))
  const bottom = lines.findIndex((l) => l.includes("╰"))
  expect(bottom - top - 1).toBeGreaterThanOrEqual(5)
  expect(text).toContain("kind")
  await t.done()
})

const richGoal = { ...goal("alpha", ["a1"]), nodes: [{ ...node("a1", "step a1", 0, 0), severity: "high", status: "open" }] }
const report = { key: "reports/r1", revision: 3, updated: 0, title: "Report one", audience: "team", severity_summary: "one high", go_no_go: "no-go", finding_keys: [], markdown: "body" }
const rich: BrowseData = { shelf: [], goals: [richGoal], reports: [report] }

async function openRow(view: BrowseView, w: number, h: number, downs: number) {
  const t = await mount(view, w, h, rich)
  for (let i = 0; i < downs; i++) await t.arrow("down")
  await t.press(() => t.screen.mockInput.pressEnter())
  return t
}

test("room-15: field names stay whole and the header keeps Back at 50 columns, in item, node and report details", async () => {
  const wide: OpenItem = { key: "claims/a", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", evidence_keys: "none", reproduction: "steps" }) }
  const t = await detailOf(wide, 50, 24)
  expect(t.text()).toContain("evidence_keys")
  expect(t.text()).toContain("reproduction")
  expect(t.text()).toContain("Back (esc)")
  await t.done()

  const n = await openRow("trajectory", 50, 24, 1)
  expect(n.text()).toContain("severity")
  expect(n.text()).toContain("(esc)")
  await n.done()

  const r = await openRow("report", 50, 24, 0)
  expect(r.text()).toContain("severity")
  expect(r.text()).toContain("revision")
  expect(r.text()).toContain("(esc)")
  await r.done()

  expect(tableFor(["a", "evidence_keys"], 100)).toMatchObject({ name: 14, stack: false })
  expect(tableFor(["a"], 100).name).toBe(10)
  expect(tableFor(["x".repeat(30)], 100).name).toBe(16)
  expect(tableFor(["a"], 55).stack).toBe(true)
  expect(tableFor(["a"], 56).stack).toBe(false)
})

test("room-16: arrows scroll the body when there is no link to move to", async () => {
  const long: OpenItem = { key: "claims/a", revision: 1, updated: 0, content: JSON.stringify({ kind: "claim", summary: Array.from({ length: 40 }, (_, i) => `line-${i}`).join("\n\n") }) }
  const t = await detailOf(long, 100, 20)
  const before = t.text()
  expect(before).toContain("space/pgup/pgdn/home/end")
  for (let i = 0; i < 6; i++) { await act(async () => { t.screen.mockInput.pressArrow("down") }); await t.settle() }
  expect(t.text()).not.toBe(before)
  await t.done()
})

test("room-03: with the selected box gone, tab picks the first box and shift+tab the last", async () => {
  const shrunk: BrowseData = { ...data, goals: [data.goals[0]!, goal("beta", ["b1", "b3"]), data.goals[2]!] }
  for (const [k, want] of [["tab", "step b1"], ["shift-tab", "step b3"]] as const) {
    let swap: (d: BrowseData) => void = () => {}
    function Swap() {
      const [d, setD] = useState(data)
      swap = setD
      return <Room view="trajectory" d={d} items={{}} log={[]} />
    }
    let screen!: View
    await act(async () => { screen = await testRender(<Swap />, { width: 100, height: 30 }) })
    const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await screen.renderOnce() }) }
    const send = async (run: () => unknown) => { await act(async () => { await run() }); await settle() }
    await settle()
    for (let i = 0; i < 4; i++) await send(() => screen.mockInput.pressArrow("down"))
    await send(() => screen.mockInput.pressKey("g"))
    await send(() => screen.mockInput.pressKey("\t"))
    expect(screen.captureCharFrame()).toMatch(/beta 2\/3 · \S+ step b2/)
    await send(() => swap(shrunk))
    expect(screen.captureCharFrame()).not.toMatch(/step b2/)
    await send(() => (k === "tab" ? screen.mockInput.pressTab() : screen.mockInput.pressTab({ shift: true })))
    expect(screen.captureCharFrame()).toMatch(new RegExp(`beta 2/3 · \\S+ ${want}`))
    await act(async () => { await screen.dispose() })
  }
})

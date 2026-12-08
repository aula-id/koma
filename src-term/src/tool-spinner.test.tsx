import { afterEach, expect, test } from "bun:test"
import { act, Profiler, useMemo, useState, type ReactNode } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { ToolCard } from "./chat.tsx"
import { themeFor } from "./theme.ts"

function Styled({ children }: { children: (style: SyntaxStyle) => ReactNode }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  return children(style)
}
const call = { id: "c1", type: "function", function: { name: "bash", arguments: "{}" } }
const result = { role: "tool", content: "ok", tool_call_id: "c1" } as any
const theme = themeFor("dark")
const tree = (live: boolean) => (
  <Styled>{(syntaxStyle) => <ToolCard call={call} theme={theme} syntaxStyle={syntaxStyle} live={live} />}</Styled>
)

const realSet = globalThis.setInterval
const realClear = globalThis.clearInterval
let created: unknown[] = []
let cleared: unknown[] = []
function spy() {
  created = []; cleared = []
  ;(globalThis as any).setInterval = (fn: any, ms?: number, ...rest: any[]) => {
    const id = (realSet as any)(fn, ms, ...rest)
    if (ms === 80) created.push(id)
    return id
  }
  ;(globalThis as any).clearInterval = (id: any) => { cleared.push(id); return (realClear as any)(id) }
}
afterEach(() => { globalThis.setInterval = realSet; globalThis.clearInterval = realClear })

test("a result-less call outside a live turn has no interval and is marked interrupted", async () => {
  spy()
  const view = await testRender(tree(false), { width: 60, height: 6 })
  await view.renderOnce()
  expect(created.length).toBe(0)
  const frame = view.captureCharFrame()
  expect(frame).toContain("\u2013 bash")
  expect(frame).toContain("interrupted")
  // Still static a while later: no spinner glyph appears.
  await new Promise((resolve) => setTimeout(resolve, 200))
  await view.renderOnce()
  expect(view.captureCharFrame()).toBe(frame)
  expect(created.length).toBe(0)
  view.renderer.destroy()
})

let setProps: (value: { live: boolean; res?: any }) => void = () => {}
function Harness() {
  const [props, set] = useState<{ live: boolean; res?: any }>({ live: true })
  setProps = set
  return <Styled>{(syntaxStyle) => <ToolCard call={call} result={props.res} theme={theme} syntaxStyle={syntaxStyle} live={props.live} />}</Styled>
}

test("a live call spins and the interval is cleared when the result arrives", async () => {
  spy()
  const view = await testRender(<Harness />, { width: 60, height: 6 })
  await view.renderOnce()
  expect(created.length).toBe(1)
  expect(cleared).not.toContain(created[0])
  await act(async () => { setProps({ live: true, res: result }) })
  expect(cleared).toContain(created[0])
  expect(created.length).toBe(1)
  view.renderer.destroy()
})

test("the interval is cleared when live flips to false", async () => {
  spy()
  const view = await testRender(<Harness />, { width: 60, height: 6 })
  await view.renderOnce()
  expect(created.length).toBe(1)
  await act(async () => { setProps({ live: false }) })
  expect(cleared).toContain(created[0])
  await view.renderOnce()
  expect(view.captureCharFrame()).toContain("interrupted")
  view.renderer.destroy()
})

test("a running call spins and never says interrupted", async () => {
  spy()
  const view = await testRender(tree(true), { width: 60, height: 6 })
  await view.renderOnce()
  expect(created.length).toBe(1)
  expect(view.captureCharFrame()).not.toContain("interrupted")
  view.renderer.destroy()
})

test("layout correcting the card width does not render a card again when its hint still fits", async () => {
  let commits = 0
  const short = { id: "c2", type: "function", function: { name: "bash", arguments: JSON.stringify({ command: "cargo build" }) } }
  const view = await testRender(
    <Styled>{(syntaxStyle) => (
      <Profiler id="card" onRender={() => { commits += 1 }}>
        <ToolCard call={short} result={{ role: "tool", content: "ok", tool_call_id: "c2" } as any} theme={theme} syntaxStyle={syntaxStyle} live={false} />
      </Profiler>
    )}</Styled>,
    { width: 60, height: 6 },
  )
  await act(async () => { await view.renderOnce() })
  await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
  expect(view.captureCharFrame()).toContain("bash  cargo build")
  expect(commits).toBe(1)
  await act(async () => { await view.dispose() })
})

test("a hint cut for the seeded width is refitted once layout gives the card more room", async () => {
  const path = "src/" + "deep/".repeat(10) + "file.rs"
  const read = { id: "c3", type: "function", function: { name: "read_file", arguments: JSON.stringify({ path }) } }
  // Standalone the card spans the whole terminal, wider than the transcript seed.
  const view = await testRender(
    <Styled>{(syntaxStyle) => <ToolCard call={read} result={{ role: "tool", content: "ok", tool_call_id: "c3" } as any} theme={theme} syntaxStyle={syntaxStyle} live={false} />}</Styled>,
    { width: path.length + 22, height: 6 },
  )
  await act(async () => { await view.renderOnce() })
  await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
  expect(view.captureCharFrame()).toContain(path)
  await act(async () => { await view.dispose() })
})

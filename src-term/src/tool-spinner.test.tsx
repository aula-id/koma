import { afterEach, expect, test } from "bun:test"
import { act, useMemo, useState, type ReactNode } from "react"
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

test("a result-less call outside a live turn has no interval and shows a static mark", async () => {
  spy()
  const view = await testRender(tree(false), { width: 60, height: 6 })
  await view.renderOnce()
  expect(created.length).toBe(0)
  expect(view.captureCharFrame()).toContain("○")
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
  expect(view.captureCharFrame()).toContain("○")
  view.renderer.destroy()
})

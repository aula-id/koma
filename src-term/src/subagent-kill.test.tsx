import { expect, test } from "bun:test"
import { act, useEffect, useMemo } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { SessionScreen } from "./session.tsx"
import { decodeFrames, encodeFrame } from "./protocol.ts"
import type { DaemonTransport } from "./transport.ts"

class Transport implements DaemonTransport {
  readonly remote = true
  requests: any[] = []
  receive: (bytes: Uint8Array) => void = () => {}
  agents: any[] = []
  async open(_id: string, receive: (bytes: Uint8Array) => void) {
    this.receive = receive
    this.emit({ Hello: { version: "fixture" } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  snapshot() {
    this.emit({ Snapshot: { foreground_id: "s", sessions: [{ id: "s", messages: [], subagents: this.agents, pending_subagents: [{ agent_name: "later" }] }], global: { mode: "Chat", subagents_open: true, subagent_sel: 0 } } })
  }
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      this.requests.push(request)
      if (request.Attach) this.snapshot()
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
    }
    return bytes.length
  }
  end() {}
  close() {}
  keys() { return this.requests.filter((r) => r.SendKey).map((r) => r.SendKey) }
}

const wait = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms))

async function open(agents: any[]) {
  const transport = new Transport()
  transport.agents = agents
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    useEffect(() => () => style.destroy(), [style])
    return <SessionScreen id="s" transport={transport} syntaxStyle={style} onExit={() => {}} onHome={() => {}} onOpen={() => {}} onRemote={() => {}} onPalette={() => {}} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Harness />, { width: 80, height: 24, exitOnCtrlC: false }); await wait(80) })
  return { transport, view }
}
const press = async (fn: () => void) => { await act(async () => { fn(); await wait(150) }) }
const shot = async (view: any) => { await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() }); return view.captureCharFrame() as string }
const ctrlX = { code: { Char: "x" }, mods: 2 }

test("ctrl+x arms, enter confirms with exactly one kill", async () => {
  const { transport, view } = await open([{ id: 1, name: "a", label: "Fixer", status: "running" }])
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    expect(transport.keys()).toEqual([])
    expect((await shot(view))).toContain("Kill Fixer? Confirm (enter) · Cancel (esc)")
    await press(() => view.mockInput.pressKey("RETURN"))
    expect(transport.keys()).toEqual([ctrlX])
    expect((await shot(view))).not.toContain("Confirm (enter)")
  } finally { await act(async () => { await view.dispose() }) }
})

test("esc cancels the arm, sends nothing and keeps the panel", async () => {
  const { transport, view } = await open([{ id: 1, name: "a", label: "Fixer", status: "running" }])
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    await press(() => view.mockInput.pressKey("ESCAPE"))
    expect(transport.keys()).toEqual([])
    const text = (await shot(view))
    expect(text).toContain("sub-agents")
    expect(text).not.toContain("Confirm (enter)")
  } finally { await act(async () => { await view.dispose() }) }
})

test("ctrl+x on a finished row does nothing; queued rows are not list rows", async () => {
  const { transport, view } = await open([{ id: 1, name: "a", label: "Fixer", status: "done" }])
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    await press(() => view.mockInput.pressKey("RETURN"))
    expect(transport.keys().filter((k) => JSON.stringify(k) === JSON.stringify(ctrlX))).toEqual([])
    const text = (await shot(view))
    expect(text).toContain("+1 queued")
    expect(text).not.toContain("Kill Fixer?")
  } finally { await act(async () => { await view.dispose() }) }
})

const two = [{ id: 1, name: "a", label: "Fixer", status: "running" }, { id: 2, name: "b", label: "Writer", status: "running" }]
const where = (text: string, needle: string) => {
  const rows = text.split("\n")
  const y = rows.findIndex((r) => r.includes(needle))
  return { x: rows[y]!.indexOf(needle), y }
}

test("down while armed clears the arm and still moves the selection", async () => {
  const { transport, view } = await open(two)
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    expect(await shot(view)).toContain("Kill Fixer?")
    await press(() => view.mockInput.pressArrow("down"))
    expect(transport.keys()).toEqual([{ code: "Down", mods: 0 }])
    expect(await shot(view)).not.toContain("Confirm (enter)")
  } finally { await act(async () => { await view.dispose() }) }
})

test("ctrl+x while armed clears the arm without sending", async () => {
  const { transport, view } = await open(two)
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    expect(transport.keys()).toEqual([])
    expect(await shot(view)).not.toContain("Confirm (enter)")
  } finally { await act(async () => { await view.dispose() }) }
})

test("clicking a real row moves once; the queued line is not a click target", async () => {
  const { transport, view } = await open(two)
  try {
    const text = await shot(view)
    const queued = where(text, "+1 queued")
    await press(() => { void view.mockMouse.click(queued.x + 1, queued.y) })
    expect(transport.keys()).toEqual([])
    const row = where(text, "Writer")
    await press(() => { void view.mockMouse.click(row.x + 1, row.y) })
    expect(transport.keys()).toEqual([{ code: "Down", mods: 0 }])
  } finally { await act(async () => { await view.dispose() }) }
})

test("arm is dropped when the armed agent finishes; enter sends no kill", async () => {
  const { transport, view } = await open([{ id: 1, name: "a", label: "Fixer", status: "running" }])
  try {
    await press(() => view.mockInput.pressKey("x", { ctrl: true }))
    expect((await shot(view))).toContain("Confirm (enter)")
    transport.agents = [{ id: 1, name: "a", label: "Fixer", status: "done" }]
    await act(async () => { transport.snapshot(); await wait(100) })
    expect((await shot(view))).not.toContain("Confirm (enter)")
    await press(() => view.mockInput.pressKey("RETURN"))
    expect(transport.keys().filter((k) => JSON.stringify(k) === JSON.stringify(ctrlX))).toEqual([])
  } finally { await act(async () => { await view.dispose() }) }
})

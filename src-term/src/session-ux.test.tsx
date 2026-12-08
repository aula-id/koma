import { expect, test } from "bun:test"
import { act, useEffect, useMemo } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { SessionScreen } from "./session.tsx"
import { decodeFrames, encodeFrame } from "./protocol.ts"
import type { DaemonTransport } from "./transport.ts"
import { nativeMenuInput } from "./modes/bits.tsx"

class Transport implements DaemonTransport {
  readonly remote = true
  requests: any[] = []
  receive: (bytes: Uint8Array) => void = () => {}
  mode: unknown = "Chat"
  async open(_id: string, receive: (bytes: Uint8Array) => void) {
    this.receive = receive
    this.emit({ Hello: { version: "fixture" } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  snapshot(mode: unknown) { this.mode = mode; this.emit({ Snapshot: { foreground_id: "s", sessions: [{ id: "s", messages: [] }], global: { mode } } }) }
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      this.requests.push(request)
      if (request.Attach) this.snapshot(this.mode)
      if (request.Menu) this.emit({ MenuResult: { request_id: request.Menu.request_id, error: null, exit: false } })
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
    }
    return bytes.length
  }
  end() {}
  close() {}
  keys() { return this.requests.filter((r) => r.SendKey || r.Menu?.action?.Key).map((r) => r.SendKey ?? r.Menu.action.Key) }
}

const wait = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms))

async function open(mode: unknown) {
  const transport = new Transport()
  transport.mode = mode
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

const press = async (view: any, fn: () => void) => { await act(async () => { fn(); await wait() }) }

test("rewind Home and End step through every entry, capped at 200", async () => {
  const entries = Array.from({ length: 5 }, (_, i) => ({ content: `entry ${i}` }))
  const { transport, view } = await open({ MessageRewind: { entries, selected: 2 } })
  try {
    await press(view, () => view.mockInput.pressKey("HOME"))
    expect(transport.keys()).toEqual(Array(5).fill({ code: "Up", mods: 0 }))
    transport.requests.length = 0
    await press(view, () => view.mockInput.pressKey("END"))
    expect(transport.keys()).toEqual(Array(5).fill({ code: "Down", mods: 0 }))
  } finally { await act(async () => { await view.dispose() }) }
})

test("Model PageDown and PageUp forward four steps when the list is navigable", async () => {
  const { transport, view } = await open({ Model: { sub: "choose", options: ["A", "B"], cursor: 0 } })
  const before = nativeMenuInput.listNavigation
  nativeMenuInput.listNavigation = true
  try {
    await press(view, () => view.renderer.stdin.emit("data", Buffer.from("\x1b[6~")))
    expect(transport.keys()).toEqual(Array(4).fill({ code: "Down", mods: 0 }))
    transport.requests.length = 0
    await press(view, () => view.renderer.stdin.emit("data", Buffer.from("\x1b[5~")))
    expect(transport.keys()).toEqual(Array(4).fill({ code: "Up", mods: 0 }))
  } finally { nativeMenuInput.listNavigation = before; await act(async () => { await view.dispose() }) }
})

test("clicking the highlighted Effort row sends Enter", async () => {
  const { transport, view } = await open({ Effort: { options: ["default", "xhigh", "high", "medium", "low"], selected: 1, note: "" } })
  try {
    await act(async () => { await wait(100) })
    const rows = view.captureCharFrame().split("\n")
    const y = rows.findIndex((row) => row.includes("xhigh"))
    expect(y).toBeGreaterThanOrEqual(0)
    const x = rows[y]!.indexOf("xhigh")
    transport.requests.length = 0
    await act(async () => { await view.mockMouse.click(x, y); await wait() })
    expect(transport.keys()).toEqual([{ code: "Enter", mods: 0 }])
  } finally { await act(async () => { await view.dispose() }) }
})

test("h and l do nothing in the quit dialog while Left and Right move", async () => {
  const { transport, view } = await open({ QuitConfirm: { working: 0, total: 1, selected: 2 } })
  try {
    transport.requests.length = 0
    await act(async () => { await view.mockInput.typeText("h"); await view.mockInput.typeText("l"); await wait() })
    expect(transport.keys()).toEqual([])
    await press(view, () => view.mockInput.pressArrow("left"))
    expect(transport.keys()).toEqual([{ code: "Left", mods: 0 }])
  } finally { await act(async () => { await view.dispose() }) }
})

test("Ctrl+C over the unsaved-changes prompt sends keys only to the quit dialog", async () => {
  const agents = (value: string) => ({ Agents: { mode: "edit", list_sel: 0, draft_name: value } })
  const { transport, view } = await open(agents("a"))
  try {
    await act(async () => { transport.snapshot(agents("b")); await wait() })
    await press(view, () => view.mockInput.pressKey("ESCAPE"))
    await act(async () => { await wait(200) })
    expect(view.captureCharFrame()).toContain("Unsaved changes")
    await press(view, () => view.mockInput.pressCtrlC())
    await act(async () => { transport.snapshot({ QuitConfirm: { working: 0, total: 1, selected: 2 } }); await wait(100) })
    for (let n = 0; n < 3; n++) await act(async () => { await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).not.toContain("Unsaved changes")
    transport.requests.length = 0
    await act(async () => { await view.mockInput.typeText("s"); await wait() })
    expect(transport.requests.filter((r) => r.Menu)).toEqual([])
  } finally { await act(async () => { await view.dispose() }) }
})

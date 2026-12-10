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
  global: Record<string, unknown> = { mode: "Chat" }
  menuError: string | null = null
  hold = false
  held: string[] = []
  async open(_id: string, receive: (bytes: Uint8Array) => void) {
    this.receive = receive
    this.emit({ Hello: { version: "fixture" } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  snapshot(global: Record<string, unknown>) {
    this.global = global
    this.emit({ Snapshot: { foreground_id: "s", sessions: [{ id: "s", messages: [] }], global } })
  }
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      this.requests.push(request)
      if (request.Attach) this.snapshot(this.global)
      if (request.Menu && this.hold) this.held.push(request.Menu.request_id)
      else if (request.Menu) this.emit({ MenuResult: { request_id: request.Menu.request_id, error: this.menuError, exit: false } })
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
    }
    return bytes.length
  }
  end() {}
  close() {}
}

const wait = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms))
const HELP = { Help: { selected: 0 } }

async function open(global: Record<string, unknown>, height = 24) {
  const transport = new Transport()
  transport.global = global
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    useEffect(() => () => style.destroy(), [style])
    return <SessionScreen id="s" transport={transport} syntaxStyle={style} onExit={() => {}} onHome={() => {}} onOpen={() => {}} onRemote={() => {}} onPalette={() => {}} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Harness />, { width: 80, height, exitOnCtrlC: false }); await wait(80) })
  const frame = () => view.captureCharFrame()
  await act(async () => { await view.waitForVisualIdle() })
  const settle = async (fn: () => void) => { await act(async () => { fn(); await wait(80); await view.waitForVisualIdle() }); await act(async () => { await wait(30); await view.waitForVisualIdle() }) }
  return { transport, view, frame, settle }
}

const rowOf = (frame: string, needle: string) => frame.split("\n").findIndex((line) => line.includes(needle))

test("an error toast does not move the rows of a full-screen menu", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP })
  try {
    const before = frame()
    const anchor = before.split("\n").find((line, i) => i > 5 && line.trim().length > 0)!.trim()
    const row = rowOf(before, anchor)
    await settle(() => transport.snapshot({ mode: HELP, toast: ["error", "Something failed while saving the configuration file"], toast_event_id: "e1" }))
    const after = frame()
    expect(after).toContain("Something failed while saving")
    expect(rowOf(after, anchor)).toBe(row)
  } finally { await act(async () => { view.dispose() }) }
})

test("a daemon toast shows on the sub-agent viewer", async () => {
  const { transport, view, frame, settle } = await open({ mode: "Chat", agent_viewer: 0 })
  try {
    await settle(() => transport.snapshot({ mode: "Chat", agent_viewer: 0, toast: ["info", "viewer toast text"], toast_event_id: "v1" }))
    expect(frame()).toContain("viewer toast text")
  } finally { await act(async () => { view.dispose() }) }
})

test("a validation status the menu raises is drawn in the reserved row and the content stays put", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP, status: "" })
  try {
    const before = frame()
    const anchor = before.split("\n").find((line, i) => i > 2 && line.trim().length > 0)!.trim()
    const row = rowOf(before, anchor)
    expect(before).not.toContain("api key required")
    await settle(() => transport.snapshot({ mode: HELP, status: "api key required" }))
    const after = frame()
    expect(after).toContain("api key required")
    expect(rowOf(after, anchor)).toBe(row)
  } finally { await act(async () => { view.dispose() }) }
})

test("the status slot costs no row: a full-screen menu keeps its title on row 1 with or without a status", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP, status: "" })
  try {
    const titleRow = (f: string) => f.split("\n").findIndex((line) => line.includes("Koma / Help"))
    expect(titleRow(frame())).toBe(1)
    await settle(() => transport.snapshot({ mode: HELP, status: "api key required" }))
    expect(frame().split("\n")[0]).toContain("api key required")
    expect(titleRow(frame())).toBe(1)
  } finally { await act(async () => { view.dispose() }) }
})

test("a status that was already set when the menu opened is not shown as news", async () => {
  const { view, frame } = await open({ mode: HELP, status: "stale status from before" })
  try {
    expect(frame()).not.toContain("stale status from before")
  } finally { await act(async () => { view.dispose() }) }
})

test("Waiting for daemon does not shift the menu", async () => {
  const SAVE = { Agents: { mode: "edit", list_sel: 0, draft_name: "x" } }
  const { transport, view, frame, settle } = await open({ mode: SAVE  })
  try {
    const before = frame().split("\n")
    const y = before.findIndex((line) => line.includes("Save (s)"))
    expect(y).toBeGreaterThan(0)
    transport.hold = true
    await settle(() => { void view.mockMouse.click(before[y]!.indexOf("Save (s)") + 3, y) })
    const during = frame().split("\n")
    expect(transport.held.length).toBe(1)
    expect(during.join("\n")).toContain("Waiting for daemon")
    expect(during.findIndex((line) => line.includes("Save (s)"))).toBe(y)
  } finally { await act(async () => { await view.dispose() }) }
})

test("turn-progress statuses never reach the validation row", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP, status: "" })
  try {
    await settle(() => transport.snapshot({ mode: HELP, status: "running read_file" }))
    expect(frame()).not.toContain("running read_file")
    await settle(() => transport.snapshot({ mode: HELP, status: "ready" }))
    expect(frame().split("\n")[0]).not.toContain("ready")
  } finally { await act(async () => { view.dispose() }) }
})

test("a long status ends in an ellipsis on one row", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP, status: "" })
  try {
    await settle(() => transport.snapshot({ mode: HELP, status: "save failed: " + "/very/long/path/".repeat(10) }))
    const row = frame().split("\n")[0]!
    expect(row).toContain("save failed:")
    expect(row.trimEnd().endsWith("…")).toBe(true)
  } finally { await act(async () => { view.dispose() }) }
})

test("a toast does not cover the validation row", async () => {
  const { transport, view, frame, settle } = await open({ mode: HELP, status: "" })
  try {
    await settle(() => transport.snapshot({ mode: HELP, status: "api key required", toast: ["error", "toast body here"], toast_event_id: "t9" }))
    const out = frame()
    expect(out).toContain("api key required")
    expect(out).toContain("toast body here")
  } finally { await act(async () => { view.dispose() }) }
})

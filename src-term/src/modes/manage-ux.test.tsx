import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { themeFor } from "../theme.ts"

const theme = themeFor("dark")

async function show(mode: unknown, width = 80, height = 28) {
  const requests: any[] = []
  const moves: number[] = []
  const view = await testRender(
    <box paddingLeft={2} paddingRight={2} width={width} height={height}><ModeSurface mode={mode} theme={theme} columns={width - 4} onMove={(i: number) => moves.push(i)} send={(r: unknown) => requests.push(r)} /></box>,
    { width, height },
  )
  const frame = async () => { await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() }); return view.captureCharFrame() }
  const click = async (text: string) => {
    const lines = (await frame()).split("\n")
    const y = lines.findIndex((l) => l.includes(text))
    expect(y).toBeGreaterThanOrEqual(0)
    await act(async () => { await view.mockMouse.click(lines[y]!.indexOf(text) + 1, y) })
  }
  return { requests, moves, frame, click, done: () => act(async () => { await view.dispose() }) }
}

const servers = [{ uuid: "u1", name: "alpha", transport: "stdio", enabled: true }, { uuid: "u2", name: "beta", transport: "http", enabled: false }]
const longError = "spawn failed: ENOENT while launching the server process because the binary was not found on PATH and no fallback exists"

test("clicking the enabled row in the mcp form selects it then sends Space", async () => {
  const h = await show({ Mcp: { mode: "edit", servers, list_sel: 0, draft_transport: "stdio", draft_enabled: true, field: "name", errors: {}, status: {} } })
  try {
    await h.click("enabled")
    expect(h.requests).toEqual([{ MenuSelect: { group: "active", index: 1, id: undefined } }, { SendKey: { code: { Char: " " }, mods: 0 } }])
  } finally { await h.done() }
})

test("mcp browse shows an error badge and the full error for the selected server", async () => {
  const h = await show({ Mcp: { mode: "browse", servers, list_sel: 0, errors: { u1: longError }, status: {} } })
  try {
    const frame = await h.frame()
    expect(frame).toContain("error")
    expect(frame).toContain("alpha error")
    expect(frame).toContain("no fallback exists")
    expect(frame).not.toContain("◉")
  } finally { await h.done() }
})

test("mcp browse hides the error note when the selection has none", async () => {
  const h = await show({ Mcp: { mode: "browse", servers, list_sel: 1, errors: { u1: longError }, status: {} } })
  try { expect(await h.frame()).not.toContain("no fallback exists") } finally { await h.done() }
})

test("mcp edit form shows the error above the fields", async () => {
  const h = await show({ Mcp: { mode: "edit", servers, list_sel: 0, draft_transport: "stdio", draft_enabled: true, field: "name", errors: { u1: longError }, status: {} } })
  try { expect(await h.frame()).toContain("no fallback exists") } finally { await h.done() }
})

test("agent edit title names the agent and its source", async () => {
  const h = await show({ Agents: { mode: "edit", agents: [{ name: "one", source: "user" }, { name: "reviewer", source: "project" }], list_sel: 1, field: "description" } })
  try { expect(await h.frame()).toContain("agents · edit · reviewer · project") } finally { await h.done() }
})

test("store shows loading text and a panel; extensions are paneled", async () => {
  const s = await show({ ExtStore: { mode: "browse", rows: [], loading: true, list_sel: 0 } })
  try {
    const frame = await s.frame()
    expect(frame).toContain("Loading catalogue…")
    expect(frame).not.toContain("Nothing here yet")
    expect(frame).toContain("╭")
  } finally { await s.done() }
  const e = await show({ Extensions: { mode: "browse", rows: [], list_sel: 0 } })
  try { expect(await e.frame()).toContain("Extensions") } finally { await e.done() }
})

test("tool picker labels the filter", async () => {
  const h = await show({ Agents: { tool_picker: { options: ["tool_1", "bash"], checked: [false, false], filter: "tool", cursor: 0 } } })
  try { expect(await h.frame()).toContain("Filter: tool▮") } finally { await h.done() }
})

test("agent edit title stays on one row for a long name at 50 columns", async () => {
  const h = await show({ Agents: { mode: "edit", agents: [{ name: "a-very-long-agent-name-for-the-review-of-titles", source: "project" }], list_sel: 0, field: "description" } }, 50, 24)
  try {
    const lines = (await h.frame()).split("\n")
    const i = lines.findIndex((l) => l.includes("agents · edit · a-very"))
    expect(i).toBeGreaterThanOrEqual(0)
    expect(lines[i]).toContain("…")
    expect(lines[i + 1]).not.toContain("titles")
  } finally { await h.done() }
})

test("a clipped mcp error ends with an ellipsis", async () => {
  const huge = "word ".repeat(200)
  const h = await show({ Mcp: { mode: "browse", servers, list_sel: 0, errors: { u1: huge }, status: {} } }, 50, 24)
  try { expect(await h.frame()).toContain("…") } finally { await h.done() }
})

test("mcp edit form keeps every field visible with an error at 80x34", async () => {
  const h = await show({ Mcp: { mode: "edit", servers, list_sel: 0, draft_transport: "stdio", draft_enabled: true, field: "name", errors: { u1: "spawn failed: ENOENT" }, status: {} } }, 80, 34)
  try {
    await h.frame()
    await h.frame()
    const frame = await h.frame()
    expect(frame).toContain("ENOENT")
    for (const label of ["name", "enabled", "transport", "command", "args", "env"]) expect(frame).toContain(label)
    expect(frame).toContain("ENOENT")
  } finally { await h.done() }
})

test("mcp browse list does not resize as the selection moves", async () => {
  const frames: string[] = []
  for (const sel of [0, 1]) {
    const h = await show({ Mcp: { mode: "browse", servers, list_sel: sel, errors: { u1: longError }, status: {} } }, 80, 20)
    try { frames.push(await h.frame()) } finally { await h.done() }
  }
  const bottom = (f: string) => f.split("\n").findIndex((l) => l.includes("╰"))
  expect(bottom(frames[0]!)).toBe(bottom(frames[1]!))
})

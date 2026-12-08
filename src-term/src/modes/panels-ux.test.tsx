import { padLabel } from "../palette.ts"
import { expect, test } from "bun:test"
import { act, useState } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { relativeTime, usageHintText } from "./panels.tsx"
import { menuControls } from "./actions.ts"
import { themeFor } from "../theme.ts"

const SIZES: [number, number][] = [[50, 24], [80, 18]]

async function frameOf(mode: unknown, width: number, height: number, after?: (view: Awaited<ReturnType<typeof testRender>>) => Promise<void>) {
  const view = await testRender(
    <box paddingLeft={2} paddingRight={2} width={width} height={height}>
      <ModeSurface mode={mode} theme={themeFor("dark")} columns={width - 4} onMove={() => {}} send={() => {}} />
    </box>,
    { width, height },
  )
  try {
    for (let n = 0; n < 3; n++) await act(async () => { await view.waitForVisualIdle() })
    if (after) { await after(view); for (let n = 0; n < 3; n++) await act(async () => { await view.waitForVisualIdle() }) }
    return view.captureCharFrame()
  } finally { await act(async () => { await view.dispose() }) }
}

for (const [width, height] of SIZES) {
  test(`skill search row, one chip row and short hint at ${width}x${height}`, async () => {
    const all = [{ name: "alpha", description: "first", is_active: true }, { name: "beta", description: "second", is_active: false }]
    const frame = await frameOf({ Skill: { all, filtered_idx: [0, 1], selected: 0, query: "al", chip: "active" } }, width, height)
    expect(frame).toContain("Search: al▮")
    expect(frame.split("\n").some((l) => l.includes("all") && l.includes("[active]"))).toBe(true)
    expect(frame).toContain("type search · ←→ filter · enter · esc")
    expect(frame).toContain("alpha")
  })

  test(`attachments hint stays on one row at ${width}x${height}`, async () => {
    const frame = await frameOf({ Attachments: { items: [{ kind: "pasted_text", marker_n: 1, rel_path: "a.txt" }], selected: 0 } }, width, height)
    expect(frame).toContain("↑↓ · enter open · d remove · esc")
  })

  test(`model search with no match says so at ${width}x${height}`, async () => {
    const frame = await frameOf({ Model: { sub: "role_pick", role: "main", query: "zzz", options: [["a", "A"]], filtered_indices: [], cursor: 0 } }, width, height)
    expect(frame).toContain("No models match \"zzz\"")
    expect(frame).not.toContain("enter set")
    expect(frame).not.toContain("Nothing here yet")
  })

  test(`todo rows show status badges for every row at ${width}x${height}`, async () => {
    const items = [{ content: "write code", status: "in_progress", priority: "high" }, { content: "ship it", status: "pending", priority: "low" }]
    const frame = await frameOf({ Todo: { items, selected: 0 } }, width, height)
    expect(frame).toContain("pending")
    expect(frame).toContain("in_progress")
  })

  test(`notification rows are split, with source in the detail title at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: Date.now() - 4 * 60000, severity: "error", source: "srcname", read: false, message: "Disk full\nsecond line" }]
    const rows = await frameOf({ Notifications: { cursor: 0, entries } }, width, height)
    expect(rows).toContain("4m")
    expect(rows).toContain("unread · error")
    expect(rows).not.toContain("srcname")
    const open = await frameOf({ Notifications: { cursor: 0, entries, expanded: "a" } }, width, height)
    expect(open).toContain("srcname")
    expect(open).toContain("Disk full")
  })

  test(`notification empty and refreshing text at ${width}x${height}`, async () => {
    expect(await frameOf({ Notifications: { cursor: 0, entries: [] } }, width, height)).toContain(" No notifications yet")
    expect(await frameOf({ Notifications: { cursor: 0, entries: [], query: "x" } }, width, height)).toContain(" No notifications match")
    const polling = await frameOf({ Notifications: { cursor: 0, entries: [], loading: true } }, width, height)
    expect(polling).toContain("Refreshing…")
    expect(polling).toContain("Loading …")
    const entries = [{ id: "a", timestamp: Date.now(), severity: "info", source: "s", read: false, message: "kept" }]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, loading: true } }, width, height)
    expect(frame).not.toContain("Refreshing…")
    expect(frame).toContain("kept")
    expect(await frameOf({ Notifications: { cursor: 0, entries: [], query: "x" } }, width, height)).toContain("No notifications match")
  })

  test(`unread count follows the filter at ${width}x${height}`, async () => {
    const entries = [
      { id: "a", timestamp: 1, severity: "error", source: "s", read: false, message: "one" },
      { id: "b", timestamp: 1, severity: "info", source: "s", read: false, message: "two" },
    ]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, severity: "error" } }, width, height)
    expect(frame).toContain("1 unread")
  })

  test(`clear confirmation keeps the list in place at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: Date.now(), severity: "info", source: "s", read: false, message: "stable row" }]
    const normal = (await frameOf({ Notifications: { cursor: 0, entries } }, width, height)).split("\n")
    const confirm = (await frameOf({ Notifications: { cursor: 0, entries, confirm_clear: true } }, width, height)).split("\n")
    expect(confirm.some((l) => l.includes("Clear this scope"))).toBe(true)
    expect(confirm.findIndex((l) => l.includes("stable row"))).toBe(normal.findIndex((l) => l.includes("stable row")))
  })

  test(`expanded notification hides scope row only below 22 rows at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: Date.now(), severity: "info", source: "s", read: false, message: "body\n".repeat(40) }]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, expanded: "a" } }, width, height)
    expect(frame.includes("Severity:")).toBe(height >= 22)
  })

  test(`clear confirmation is not cut mid-word at ${width}x${height}`, async () => {
    const frame = await frameOf({ Notifications: { cursor: 0, entries: [], confirm_clear: true } }, width, height)
    expect(frame).toContain("Clear this scope permanently?")
  })

  test(`skill and attachments overlays keep a one-row hint at ${width}x${height}`, async () => {
    const all = Array.from({ length: 20 }, (_, n) => ({ name: `skill${n}`, description: "d", is_active: false }))
    const skills = (await frameOf({ Skill: { all, filtered_idx: all.map((_, n) => n), selected: 0, query: "", chip: "all" } }, width, height)).split("\n")
    expect(skills.filter((l) => l.includes("type search")).length).toBe(1)
    expect(skills.some((l) => l.includes("esc"))).toBe(true)
    const items = Array.from({ length: 9 }, (_, n) => ({ kind: "pasted_text", marker_n: n, rel_path: `f${n}.txt` }))
    const att = (await frameOf({ Attachments: { items, selected: 0 } }, width, height)).split("\n")
    expect(att.filter((l) => l.includes("enter open")).length).toBe(1)
  })

  test(`todo rows sharing a prefix keep distinct badges at ${width}x${height}`, async () => {
    const prefix = "x".repeat(24)
    const items = Array.from({ length: 12 }, (_, n) => ({ content: `${prefix}${n}`, status: n % 2 ? "pending" : "completed", priority: "low" }))
    const frame = await frameOf({ Todo: { items, selected: 0 } }, width, height)
    expect(frame).toContain("completed")
    expect(frame).toContain("pending")
  })

  test(`notification badges keep full words with long messages at ${width}x${height}`, async () => {
    const entries = [
      { id: "a", timestamp: Date.now(), severity: "error", source: "s", read: false, message: "m".repeat(120) },
      { id: "b", timestamp: Date.now(), severity: "warn", source: "s", read: true, message: "n".repeat(120) },
    ]
    const frame = await frameOf({ Notifications: { cursor: 0, entries } }, width, height)
    expect(frame).toContain("unread · error")
    expect(frame).toContain("read · warn")
  })

  test(`filter with no matches reports zero, not stale unread at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: 1, severity: "error", source: "s", read: false, message: "one" }, { id: "b", timestamp: 1, severity: "info", source: "s", read: false, message: "two" }]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, severity: "error", query: "rate" } }, width, height)
    expect(frame).toContain("· 0")
    expect(frame).toContain("0 unread")
    expect(frame).not.toMatch(/[12] unread/)
  })

  test(`usage hint stays on one row, keeps Scroll, and repeats no on-screen action at ${width}x${height}`, async () => {
    for (const view of ["session", "global"]) {
      const frame = (await frameOf({ Usage: { view, range: "today" } }, width, height)).split("\n")
      const hint = frame.filter((l) => l.includes("Scroll (pgup/pgdn)"))
      expect(hint.length).toBe(1)
      for (const gone of ["tab scope", "1–3 range", "m metric", "r refresh", "esc back"]) expect(hint[0]).not.toContain(gone)
    }
  })
}

test("usage hint lists only keys with no on-screen action and drops First/last before Select before Scroll", () => {
  expect(usageHintText(200)).toBe("Select (←→) · Scroll (pgup/pgdn) · First/last (home/end)")
  expect(usageHintText(40)).toBe("Select (←→) · Scroll (pgup/pgdn)")
  expect(usageHintText(20)).toBe("Scroll (pgup/pgdn)")
})

test("todo list is a bounded share of a wide panel and the detail is dropped when narrow", async () => {
  const items = [{ content: "write code", status: "in_progress", priority: "high" }]
  const wide = await frameOf({ Todo: { items, selected: 0 } }, 100, 24)
  expect(wide.split("\n").filter((l) => l.includes("high")).length).toBeGreaterThanOrEqual(1)
  const narrow = await frameOf({ Todo: { items, selected: 0 } }, 50, 24)
  expect(narrow.split("\n").filter((l) => l.includes("write code")).length).toBe(1)
})

test("relativeTime is short", () => {
  const now = 10_000_000_000
  expect(relativeTime(now - 5000, now)).toBe("now")
  expect(relativeTime(now - 4 * 60000, now)).toBe("4m")
  expect(relativeTime(now - 3 * 3600000, now)).toBe("3h")
  expect(relativeTime(now - 2 * 86400000, now)).toBe("2d")
})

test("todo list column stays bounded on a wide terminal", async () => {
  const items = [{ content: "write code", status: "in_progress", priority: "high" }]
  const frame = await frameOf({ Todo: { items, selected: 0 } }, 160, 45)
  const row = frame.split("\n").find((l) => l.includes("write code") && l.includes("in_progress")) ?? ""
  expect(row.indexOf("in_progress") + "in_progress".length).toBeLessThan(80)
})

test("PgUp and PgDn scroll the expanded notification detail at 80x18", async () => {
  const entries = [{ id: "a", timestamp: Date.now(), severity: "info", source: "s", read: false, message: Array.from({ length: 60 }, (_, n) => `detail-line-${n}`).join("\n") }]
  // The first match is the list row; the next one is the top of the detail pane.
  const first = (frame: string) => Number([...frame.matchAll(/detail-line-(\d+)/g)][1]?.[1] ?? -1)
  const start = await frameOf({ Notifications: { cursor: 0, entries, expanded: "a" } }, 80, 18)
  const down = await frameOf({ Notifications: { cursor: 0, entries, expanded: "a" } }, 80, 18, async (view) => {
    await act(async () => { view.mockInput.pressKey("\u001b[6~") })
  })
  expect(first(start)).toBe(0)
  expect(first(down)).toBeGreaterThan(0)
})

for (const [width, height] of SIZES) {
  test(`bash badge is short and status roles hold at ${width}x${height}`, async () => {
    const jobs = [
      { command: "npm run build", status: "error: spawn failed: No such file or directory (os error 2)", running: false },
      { command: "cargo test", status: "exit 1", running: false },
      { command: "ls", status: "exit 0", running: false },
    ]
    const frame = await frameOf({ Bash: { jobs, selected: 0 } }, width, height)
    const row = frame.split("\n").find((l) => l.includes("npm run build")) ?? ""
    expect(row).not.toContain("spawn failed")
    expect(row).toContain("error")
    expect(frame).toContain("exit 1")
    expect(frame).toContain("exit 0")
    expect(frame).toContain("npm run build")
  })

  test(`background poll keeps notification rows and shows no Refreshing at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: Date.now() - 60000, severity: "info", source: "s", read: false, message: "Stable row" }]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, loading: true } }, width, height)
    expect(frame).toContain("Stable row")
    expect(frame).not.toContain("Refreshing…")
  })

  test(`todo badges are status only at ${width}x${height}`, async () => {
    const items = [{ content: "a", status: "in_progress", priority: "high" }, { content: "b", status: "pending", priority: "high" }]
    const frame = await frameOf({ Todo: { items, selected: 0 } }, width, height)
    expect(frame).not.toContain("pending · high")
  })
}

for (const [width, height] of SIZES) {
  test(`expanded notification keeps time and a realistic source at ${width}x${height}`, async () => {
    const entries = [{ id: "a", timestamp: Date.now() - 5 * 60000, severity: "info", source: "extension:example", read: false, message: "Body text" }]
    const frame = await frameOf({ Notifications: { cursor: 0, entries, expanded: "a" } }, width, height)
    expect(frame).toContain("extension:example")
    expect(frame).toContain("Body text")
    const long = [{ ...entries[0], source: "extension:" + "very-long-name-".repeat(4) }]
    const clipped = await frameOf({ Notifications: { cursor: 0, entries: long, expanded: "a" } }, width, height)
    expect(clipped).toContain("extension:")
    expect(clipped).toContain("…")
  })
}

test("background polls with no entries stay silent after the first result", async () => {
  let set = (_loading: boolean) => {}
  function Harness() {
    const [loading, setLoading] = useState(true)
    set = setLoading
    return <ModeSurface mode={{ Notifications: { cursor: 0, entries: [], loading } }} theme={themeFor("dark")} columns={76} onMove={() => {}} send={() => {}} />
  }
  const view = await testRender(<box paddingLeft={2} paddingRight={2} width={80} height={24}><Harness /></box>, { width: 80, height: 24 })
  const frame = async (loading: boolean) => {
    await act(async () => { set(loading) })
    for (let n = 0; n < 3; n++) await act(async () => { await view.waitForVisualIdle() })
    return view.captureCharFrame()
  }
  try {
    const first = await frame(true)
    expect(first).toContain("Refreshing…")
    expect(first).toContain("Loading …")
    expect(first).not.toContain("No notifications yet")
    expect(await frame(false)).toContain(" No notifications yet")
    const third = await frame(true)
    expect(third).not.toContain("Refreshing…")
    expect(third).toContain(" No notifications yet")
  } finally { await act(async () => { await view.dispose() }) }
})

const HELP_ALL = [{ kind: "command", key: "/new", desc: "Spawn a new session" }, { kind: "keybinding", key: "Ctrl+E", desc: "Toggle internet mode (simple / full)" }]

test("help is titled like the other screens and Enter says what it does on the highlighted row", async () => {
  const frame = await frameOf({ Help: { all: HELP_ALL, filtered_idx: [0, 1], selected: 0, query: "" } }, 80, 24)
  expect(frame).toContain("Help")
  expect(frame).not.toMatch(/\/ help\b/)
  expect(frame).toContain("Run command (enter)")
  const onKey = await frameOf({ Help: { all: HELP_ALL, filtered_idx: [0, 1], selected: 1, query: "" } }, 80, 24)
  expect(onKey).toContain("Close (enter)")
  expect(onKey).not.toContain("Run command (enter)")
  expect(menuControls("Help", { all: HELP_ALL, filtered_idx: [1], selected: 0 })[0]).toMatchObject({ label: "Close (enter)" })
  expect(menuControls("Help", { all: HELP_ALL, filtered_idx: [], selected: 0 })[0]).toMatchObject({ label: "Run command (enter)", disabled: true })
  expect(menuControls("Help", { all: HELP_ALL, selected: 0 })[0]).toMatchObject({ label: "Run command (enter)" })
  expect(menuControls("Help", { all: HELP_ALL, selected: 0 })[0]?.disabled).toBeFalsy()
})

test("help aligns descriptions into one column and cuts long ones with an ellipsis", async () => {
  const all = [
    { kind: "command", key: "/new", desc: "Spawn a new session" },
    { kind: "command", key: "/resume remote", desc: "Resume a remote session" },
    { kind: "keybinding", key: "Esc", desc: "Interrupt while busy (kills still-blocking FG bash) and then keep going for a very long while here" },
  ]
  const frame = await frameOf({ Help: { all, filtered_idx: [0, 1, 2], selected: 0, query: "" } }, 80, 24, async (view) => { for (let n = 0; n < 4; n++) await act(async () => { await view.renderOnce() }) })
  const col = (needle: string) => frame.split("\n").map((l) => l.indexOf(needle)).find((i) => i >= 0)
  expect(col("Spawn")).toBe(col("Resume a"))
  expect(col("Spawn")).toBe(col("Interrupt"))
  // The row cut uses padLabel, which always ends a cut with an ellipsis.
  expect(padLabel("Interrupt while busy (kills still-blocking FG bash)", 20).trimEnd()).toMatch(/…$/)
})

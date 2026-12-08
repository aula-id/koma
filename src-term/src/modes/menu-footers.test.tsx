import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { themeFor } from "../theme.ts"

const theme = themeFor("dark")

async function show(mode: unknown, width = 80, height = 28) {
  const requests: any[] = []
  const view = await testRender(
    <box paddingLeft={2} paddingRight={2} width={width} height={height}><ModeSurface mode={mode} theme={theme} columns={width - 4} onMove={() => {}} send={(r) => requests.push(r)} /></box>,
    { width, height },
  )
  const frame = async () => { await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() }); return view.captureCharFrame() }
  const click = async (text: string) => {
    const lines = (await frame()).split("\n")
    const y = lines.findIndex((l) => l.includes(text))
    expect(y).toBeGreaterThanOrEqual(0)
    await act(async () => { await view.mockMouse.click(lines[y]!.indexOf(text) + 1, y) })
  }
  return { view, requests, frame, click, done: () => act(async () => { await view.dispose() }) }
}

const prov = (field: number, extra: object = {}, modal: object = {}) => ({ Settings: { page: "provider_form", ...extra, prov_modal: { name: "Ex", endpoint: "https://x", api_key: "", field, ...modal } } })
const fields = ["name", "provider", "model", "role", "save", "cancel"]
const model = (field: number, extra: object = {}) => ({ Settings: { page: "model_form", model_fields: fields, model_modal: { name: "Test", field, model_id: "m", roles: [] }, ...extra } })

for (const [width, height] of [[50, 24], [80, 28]] as const) {
  test(`provider form draws Save and Cancel and the footer follows the stop / ${width}x${height}`, async () => {
    const cases: [object, string[], string[]][] = [
      [prov(0), ["Edit (enter)", "Field (tab)", "Discard (esc)"], ["Save (enter)"]],
      [prov(0, { providers: [{ name: "Ex", endpoint: "https://x" }], prov_replace: 0 }), ["Edit (enter)", "Back (esc)"], ["Discard (esc)"]],
      [prov(0, { provider_editing: true }), ["Confirm field (enter)", "Stop editing (esc)"], ["Save (enter)"]],
      [prov(3), ["Save (enter)", "Field (tab)"], ["Cancel (enter)"]],
      [prov(4), ["Cancel (enter)", "Back (esc)"], ["Save (enter)", "Discard"]],
      [prov(0, {}, { name: "", endpoint: "" }), ["Back (esc)"], ["Discard (esc)"]],
    ]
    for (const [mode, has, hasNot] of cases) {
      const h = await show(mode, width, height)
      try {
        const frame = await h.frame()
        expect(frame).toContain("Save")
        expect(frame).toContain("Cancel")
        for (const t of has) expect(frame).toContain(t)
        for (const t of hasNot) expect(frame).not.toContain(t)
      } finally { await h.done() }
    }
  })
}

test("save and cancel stops render differently", async () => {
  const spans = async (m: object) => { const h = await show(m, 80, 28); try { await h.frame(); return JSON.stringify(h.view.captureSpans()) } finally { await h.done() } }
  expect(await spans(prov(3))).not.toBe(await spans(prov(4)))
  expect(await spans(model(4))).not.toBe(await spans(model(5)))
})

test("clicking the drawn Save and Cancel sends select then Enter", async () => {
  const h = await show(prov(0), 80, 28)
  try {
    await h.click("Save")
    expect(h.requests).toEqual([{ MenuSelect: { group: "active", index: 3, id: undefined } }, { SendKey: { code: "Enter", mods: 0 } }])
  } finally { await h.done() }
  const m = await show(model(0), 80, 28)
  try {
    await m.click("Cancel")
    expect(m.requests).toEqual([{ MenuSelect: { group: "active", index: 5, id: undefined } }, { SendKey: { code: "Enter", mods: 0 } }])
  } finally { await m.done() }
})

test("model form footer follows the stop", async () => {
  const cases: [object, string[]][] = [
    [model(0), ["Edit (enter)", "Discard (esc)"]],
    [model(1), ["Choose (enter)"]],
    [model(0, { model_editing: true }), ["Confirm field (enter)", "Stop editing (esc)"]],
    [model(4), ["Save (enter)"]],
    [model(5), ["Cancel (enter)", "Back (esc)"]],
  ]
  for (const [mode, has] of cases) {
    const h = await show(mode)
    try { const frame = await h.frame(); for (const t of has) expect(frame).toContain(t) } finally { await h.done() }
  }
})

test("armed hub footer says confirm and cancel", async () => {
  const hub = (extra: object) => ({ SessionHub: { focus_cooking: true, cooking: [{ kind: "session", name: "a", working: true }], cooking_selected: 0, history: [], ...extra } })
  const a = await show(hub({}), 100, 30)
  const b = await show(hub({ pending_kill: "id" }), 100, 30)
  const c = await show(hub({ pending_delete: "id" }), 100, 30)
  try {
    expect(await a.frame()).toContain("Open (enter)")
    for (const h of [b, c]) {
      const frame = await h.frame()
      expect(frame).toContain("Confirm (enter)")
      expect(frame).toContain("Cancel (esc)")
      expect(frame).not.toContain("Open (enter)")
    }
  } finally { await a.done(); await b.done(); await c.done() }
})

test("editing footers drop the Save shortcut for agents, mcp and remote", async () => {
  const modes = [
    { Agents: { mode: "create", field: "name", editing: true } },
    { Mcp: { mode: "create", field: "name", draft_transport: "stdio", editing: true } },
    { Remote: { sub: "manage:edit", editing_field: true, editor: { focused: "name" } } },
  ]
  for (const mode of modes) {
    const h = await show(mode, 100, 28)
    try {
      const frame = await h.frame()
      expect(frame).toContain("Done editing (enter)")
      expect(frame).toContain("Stop editing (esc)")
      expect(frame).not.toContain("Save (s)")
      expect(frame).not.toContain("Back (esc)")
    } finally { await h.done() }
  }
  const h = await show({ Agents: { mode: "create", field: "name" } }, 100, 28)
  try { expect(await h.frame()).toContain("Save (s)") } finally { await h.done() }
})

test("general: empty session name edits from an empty value", async () => {
  const h = await show({ Settings: { page: "general", field: 0, editing: true, name: "" } }, 80, 28)
  try {
    const frame = await h.frame()
    expect(frame).toContain("Session name")
    const lines = frame.split("\n")
    const box = lines.findIndex((l) => l.includes("Session name ─"))
    expect(box).toBeGreaterThan(0)
    expect(lines[box + 1]).toContain("Not set")
    expect(lines[box + 1]).not.toContain("—")
    expect(lines.find((l) => l.includes("› Session name"))).toContain("—")
  } finally { await h.done() }
})

test("general: toggle click toggles, text row opens only when highlighted", async () => {
  const general = (field: number) => ({ Settings: { page: "general", field, name: "n", awareness_enabled: false } })
  const h = await show(general(0), 80, 28)
  try {
    await h.click("Awareness")
    expect(h.requests).toEqual([{ MenuSelect: { group: "general", index: 2, id: undefined } }, { SendKey: { code: "Enter", mods: 0 } }])
    h.requests.length = 0
    await h.click("Workdir")
    expect(h.requests).toEqual([{ MenuSelect: { group: "general", index: 1, id: undefined } }])
    h.requests.length = 0
    await h.click("Session name")
    expect(h.requests).toEqual([{ MenuSelect: { group: "general", index: 0, id: undefined } }, { SendKey: { code: "Enter", mods: 0 } }])
  } finally { await h.done() }
})

test("model form hides Save and Cancel while a sub-chooser is open", async () => {
  const picker = { checked: [], cursor: 0 }
  const open = [
    model(3, { model_modal: { name: "Test", field: 3, model_id: "m", roles: [], role_picker: picker } }),
    model(1, { model_provider_cursor: 0, model_provider_choices: [{ id: "a", label: "Alpha", index: 0 }] }),
  ]
  for (const mode of open) {
    const h = await show(mode, 80, 28)
    try {
      const text = await h.frame()
      expect(text).not.toContain("Cancel\n")
      expect(text.split("\n").some((l) => /\bSave\b/.test(l) && !l.includes("("))).toBe(false)
      expect(h.requests).toEqual([])
    } finally { await h.done() }
  }
})

const sizes = [[80, 18], [50, 24]] as const

for (const [width, height] of sizes) {
  test(`first-run footers say Quit, not Back / ${width}x${height}`, async () => {
    const cases: [object, string[], string[]][] = [
      [{ Onboard: { cursor: 0 } }, ["Continue (enter)", "Quit (esc)"], ["Back (esc)"]],
      [{ KeyInput: { step: 0, first_run: true, field: 0 } }, ["Quit (esc)"], ["Back (esc)"]],
      [{ KeyInput: { step: 0, first_run: false, field: 0 } }, ["Back (esc)"], ["Quit (esc)"]],
      [{ KeyInput: { step: 0, first_run: true, field: 0, editing: true } }, ["Continue (enter)", "Stop editing (esc)"], ["Quit (esc)", "Back (esc)"]],
    ]
    for (const [mode, has, hasNot] of cases) {
      const h = await show(mode, width, height)
      try {
        const frame = await h.frame()
        for (const t of has) expect(frame).toContain(t)
        for (const t of hasNot) expect(frame).not.toContain(t)
      } finally { await h.done() }
    }
  })

  test(`directory picker footer is the single control row / ${width}x${height}`, async () => {
    const h = await show({ Settings: { page: "general", picker: { query: "", matches: ["/a", "/b"], sel: 0 } } }, width, height)
    try {
      const frame = await h.frame()
      expect(frame).toContain("Enter directory (tab)")
      expect(frame).toContain("Use directory (enter)")
      expect(frame).toContain("Cancel (esc)")
      expect(frame.match(/Use directory/g)!.length).toBe(1)
      expect(frame).not.toContain("Back (esc)")
    } finally { await h.done() }
  })

  test(`model form shows only the active field while a list is open / ${width}x${height}`, async () => {
    const results = Array.from({ length: 20 }, (_, i) => `gpt-${i}`)
    const h = await show(model(2, { model_results: results, model_modal: { name: "Test", field: 2, model_id: "m", query: "gpt", roles: [], result_sel: 0 } }), width, height)
    const r = await show(model(3, { model_modal: { name: "Test", field: 3, model_id: "m", roles: [], role_picker: { checked: [], cursor: 0 } } }), width, height)
    try {
      const frame = await h.frame()
      expect(frame).toContain("Models · 20")
      expect(frame).toContain("gpt-0")
      expect(frame).toContain("gpt-1")
      if (height < 20) expect(frame).not.toMatch(/\bSave\b/)
      expect(frame).toContain("Model")
      expect(frame).not.toContain("Available in all sessions")
      expect(frame).not.toMatch(/\bName\b/)
      const roles = await r.frame()
      expect(roles).toContain("Roles")
      expect(roles).toContain("main")
      expect(roles).not.toContain("Available in all sessions")
    } finally { await h.done(); await r.done() }
  })

  test(`directory list editor is titled by the list and handles empty / ${width}x${height}`, async () => {
    const edit = (field: number, list: string[]) => ({ Settings: { page: "quick", list_editing: true, field, workdir: field === 1 ? list : ["/w"], allowed_folders: field === 4 ? list : [], list_sel: 0 } })
    const a = await show(edit(1, ["/x", "/y"]), width, height)
    const b = await show(edit(4, []), width, height)
    try {
      const fa = await a.frame()
      expect(fa).toContain("Workdir · 2")
      expect(fa).toContain("Edit (enter)")
      expect(fa).toContain("Remove (d)")
      const fb = await b.frame()
      expect(fb).toContain("Allowed dirs · 0")
      expect(fb).toContain("No directories. Press a to add one.")
      expect(fb).toContain("Add (a)")
      expect(fb).not.toContain("Edit (enter)")
      expect(fb).not.toContain("Remove (d)")
    } finally { await a.done(); await b.done() }
  })

  test(`web search editor has one control row / ${width}x${height}`, async () => {
    const ed = (confirmed: boolean) => ({ Settings: { page: "quick", web_search: "built_in", search_editor: { provider: "built_in", confirmed } } })
    const a = await show(ed(false), width, height)
    const b = await show(ed(true), width, height)
    try {
      const fa = await a.frame()
      expect(fa).toContain("Choose provider (enter)")
      expect(fa).toContain("Cancel (esc)")
      expect(fa).not.toContain("Return to providers")
      expect(fa).not.toContain("Save search provider")
      const fb = await b.frame()
      expect(fb).toContain("Save (enter)")
      expect(fb).toContain("Return to providers (esc)")
      expect(fb.match(/Return to providers/g)!.length).toBe(1)
    } finally { await a.done(); await b.done() }
  })
}

test("general row shows the search provider label", async () => {
  const h = await show({ Settings: { page: "general", field: 0, web_search: "firecrawl" } }, 80, 28)
  try {
    const frame = await h.frame()
    expect(frame).toContain("Firecrawl")
    expect(frame).not.toContain("firecrawl")
  } finally { await h.done() }
})

test("tool picker footer says Toggle (space) and type to filter, which does nothing on click", async () => {
  const h = await show({ Agents: { mode: "edit", tool_picker: true } }, 100, 28)
  try {
    const frame = await h.frame()
    expect(frame).toContain("Toggle (space)")
    expect(frame).toContain("type to filter")
    await h.click("type to filter")
    expect(h.requests).toEqual([])
    await h.click("Toggle (space)")
    expect(h.requests).toEqual([{ SendKey: { code: { Char: " " }, mods: 0 } }])
  } finally { await h.done() }
})

test("empty lists disable Edit, Delete and Connect", async () => {
  for (const [mode, labels] of [
    [{ Agents: { mode: "browse", agents: [] } }, ["Edit (enter)", "Delete (d)"]],
    [{ Mcp: { mode: "browse", servers: [] } }, ["Edit (enter)", "Delete (d)"]],
    [{ Remote: { sub: "manage:browse", hosts: [], filtered: [] } }, ["Connect (enter)", "Edit (e)", "Delete (d)"]],
  ] as [object, string[]][]) {
    const h = await show(mode, 100, 28)
    try {
      for (const label of labels) { await h.click(label) }
      expect(h.requests).toEqual([])
    } finally { await h.done() }
  }
  const h = await show({ Agents: { mode: "browse", agents: [{ name: "a" }] } }, 100, 28)
  try { await h.click("Delete (d)"); expect(h.requests).toEqual([{ SendKey: { code: { Char: "d" }, mods: 0 } }]) } finally { await h.done() }
})

test("notifications footer drops scope and severity and confirms with Cancel", async () => {
  const h = await show({ Notifications: { items: [] } }, 100, 28)
  const c = await show({ Notifications: { items: [], confirm_clear: true } }, 100, 28)
  try {
    const frame = await h.frame()
    expect(frame).not.toContain("Scope (tab)")
    expect(frame).not.toContain("Severity (ctrl+f)")
    expect(frame).toContain("Read all (ctrl+r)")
    const confirm = await c.frame()
    expect(confirm).toContain("Clear permanently (y)")
    expect(confirm).toContain("Cancel (esc)")
    expect(confirm).not.toContain("Back (esc)")
  } finally { await h.done(); await c.done() }
})

for (const [width, height] of sizes) {
  test(`quick dashboard fits on its first frame / ${width}x${height}`, async () => {
    const view = await testRender(
      <box paddingLeft={2} paddingRight={2} width={width} height={height}><ModeSurface mode={{ Settings: { page: "quick", palette: "dark", palette_sel: 0 } }} theme={theme} columns={width - 4} onMove={() => {}} send={() => {}} /></box>,
      { width, height },
    )
    try {
      await act(async () => { await view.renderOnce() })
      const first = view.captureCharFrame()
      expect(first).toContain("Apply (enter)")
      expect(first).toContain("Appearance")
      expect(first).toContain("General")
      // Both panels close their borders on frame one, so nothing overflows the body.
      expect((first.match(/╰/g) ?? []).length).toBeGreaterThanOrEqual(2)
    } finally { await act(async () => { await view.dispose() }) }
  })
}

const quickFrames = async (body: object, width: number, height: number) => {
  const view = await testRender(
    <box paddingLeft={2} paddingRight={2} width={width} height={height}><ModeSurface mode={{ Settings: { page: "quick", palette: "dark", palette_sel: 0, ...body } }} theme={theme} columns={width - 4} onMove={() => {}} send={() => {}} /></box>,
    { width, height },
  )
  try {
    await act(async () => { await view.renderOnce() })
    const first = view.captureCharFrame()
    await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
    return { first, settled: view.captureCharFrame() }
  } finally { await act(async () => { await view.dispose() }) }
}

for (const [width, height] of [...sizes, [120, 30]] as const) {
  test(`quick dashboard first frame equals the settled frame with deep selections / ${width}x${height}`, async () => {
    const dirs = Array.from({ length: 15 }, (_, i) => `/dir${i}`)
    const cases: [object, string][] = [
      [{ palette_sel: 9, palette: "dark" }, ""],
      [{ quick_focus: "general", field: 12 }, "Max out tokens"],
      [{ quick_focus: "general", field: 12, palette_sel: 7 }, "Max out tokens"],
      [{ quick_focus: "general", field: 12, editing: true }, "Max out tokens"],
      [{ list_editing: true, field: 1, workdir: dirs, allowed_folders: [], list_sel: 14 }, "/dir14"],
    ]
    for (const [body, expected] of cases) {
      const { first, settled } = await quickFrames(body, width, height)
      if (expected) expect(first).toContain(expected)
      expect(first).toBe(settled)
    }
  })
}

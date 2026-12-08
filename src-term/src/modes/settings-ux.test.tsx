import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { listParts } from "./settings.tsx"
import { themeFor } from "../theme.ts"

const theme = themeFor("dark")

async function frameOf(mode: unknown, width = 100, height = 40) {
  const view = await testRender(
    <box paddingLeft={2} paddingRight={2} width={width} height={height}><ModeSurface mode={mode} theme={theme} columns={width - 4} onMove={() => {}} send={() => {}} /></box>,
    { width, height },
  )
  try {
    for (let i = 0; i < 3; i++) await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
    return view.captureCharFrame()
  } finally { await act(async () => { await view.dispose() }) }
}

const labels = (parts: { key: string; action: string }[]) => parts.map((p) => `${p.action} (${p.key})`)

test("list footers follow the selection", () => {
  const providers = [{ name: "p" }]
  expect(labels(listParts({ providers, prov_sel: 0 }, "providers"))).toEqual(["Edit (enter)", "Delete (ctrl+x)", "Back (esc)"])
  expect(labels(listParts({ providers, prov_sel: 1 }, "providers"))).toEqual(["Add (enter)", "Back (esc)"])
  expect(labels(listParts({ providers, prov_sel: 0, prov_delete_armed: true }, "providers"))).toEqual(["Confirm (ctrl+x)", "Cancel (esc)"])
  expect(labels(listParts({ oauth_drafts: [], oauth_sel: 0 }, "oauth"))).toEqual(["Connect (enter)", "Back (esc)"])
  expect(labels(listParts({ oauth_drafts: [{ label: "a" }], oauth_sel: 0 }, "oauth"))).toEqual(["Connect (enter)", "Delete (ctrl+x)", "Back (esc)"])
  expect(labels(listParts({ model_sel: 0 }, "models"))).toEqual(["Move (↑↓)", "Add (enter)", "Back (esc)"])
  expect(labels(listParts({ model_sel: 3 }, "models"))).toEqual(["Move (↑↓)", "Show (enter)", "Back (esc)"])
  expect(labels(listParts({ model_sel: 5 }, "models"))).toEqual(["Move (↑↓)", "Edit (enter)", "Delete (ctrl+x)", "Back (esc)"])
})

test("empty lists say how to add one and hide delete", async () => {
  const frame = await frameOf({ Settings: { page: "oauth", oauth_drafts: [], oauth_sel: 0 } })
  expect(frame).toContain("No connections yet. Connect one (a)")
  expect(frame).not.toContain("Delete (ctrl+x)")
  expect(frame).not.toContain("Nothing here yet")
})

test("models tab: one focus cue, the active filter is a radio", async () => {
  const body = { page: "models", models: [{ name: "M", roles: ["main"] }], model_sel: 0, model_filter: "all" }
  const frame = await frameOf({ Settings: body })
  expect(frame).toContain("● All")
  expect(frame).toContain("○ Local")
  expect(frame).not.toContain("› M")
  const onRow = await frameOf({ Settings: { ...body, model_sel: 5 } })
  expect(onRow).toContain("› M")
  expect(onRow).toContain("Edit (enter)")
})

test("provider form keeps the active tab highlighted and text aligned with actions", async () => {
  const frame = await frameOf({ Settings: { page: "provider_form", prov_replace: 0, prov_modal: { name: "x", endpoint: "https://x", api_key: "", field: 0, api_type: "openai" } } })
  const lines = frame.split("\n")
  const at = (text: string) => { const l = lines.find((line) => line.includes(text)); expect(l).toBeDefined(); return l!.indexOf(text) }
  expect(at("Kind  openai")).toBe(at("Edit this provider"))
  expect(at("[ Save ]")).toBe(at("Edit this provider"))
  expect(frame).toContain("Edit (enter)")
})

test("general toggles sit in the value column next to text values", async () => {
  const frame = await frameOf({ Settings: { page: "general", field: 0 } }, 120, 45)
  const lines = frame.split("\n")
  const switches = lines.filter((line) => /\[(━●|●─)\]/.test(line))
  expect(switches.length).toBeGreaterThan(0)
  for (const line of switches) expect(line.search(/\[(━●|●─)\]/)).toBeLessThan(70)
})

test("quick tab lists all roles in a tall body and a one-line summary in a short one", async () => {
  const roles = ["main", "awareness", "safeguard", "compactor", "planner"]
  const models = roles.map((role) => ({ name: `m-${role}`, roles: [role], provider_idx: 0 }))
  const body = { page: "quick", models, providers: [{ name: "prov" }], oauth_drafts: [] }
  const tall = await frameOf({ Settings: body }, 120, 45)
  expect(tall).toContain("planner")
  expect(tall).toContain("No connections · Connect (3)")
  const short = await frameOf({ Settings: body }, 80, 24)
  expect(short).toContain("Providers 1 (2) · Connections 0 (3) · Models 5 (4)")
})

test("quick dashboard: details share one column, summaries list endpoints and the Enter hint follows the row", async () => {
  const body = { page: "quick", quick_focus: "general", field: 11, subagent_max_turns: 500, providers: [{ name: "prov", endpoint: "https://api.example/v1" }], oauth_drafts: [{ label: "codex", status: "connected" }], models: [{ name: "m-main", roles: ["main"], provider_idx: 0 }] }
  const frame = await frameOf({ Settings: body }, 120, 45)
  const lines = frame.split("\n")
  const at = (label: string, value: string) => { const l = lines.find((line) => line.includes(label) && line.includes(value)); expect(l).toBeDefined(); return l!.indexOf(value) }
  expect(at("Max turns", "500")).toBe(at("Session name", "—"))
  expect(at("Workdir", "Edit directories")).toBe(at("Session name", "—"))
  expect(frame).toContain("prov  https://api.example/v1")
  expect(frame).toContain("codex  connected")
  expect(frame).toContain("m-main  main")
  expect(frame).toContain("Edit (enter)")
  const toggle = await frameOf({ Settings: { ...body, field: 2 } }, 120, 45)
  expect(toggle).toContain("Toggle (enter)")
  const cycle = await frameOf({ Settings: { ...body, field: 8 } }, 120, 45)
  expect(cycle).toContain("Change (enter)")
  const paths = await frameOf({ Settings: { ...body, field: 1 } }, 120, 45)
  expect(paths).toContain("Open (enter)")
})

test("form buttons draw both stops and mark only the focused one", async () => {
  const modal = { name: "x", endpoint: "https://x", api_key: "", api_type: "openai" }
  const save = await frameOf({ Settings: { page: "provider_form", prov_replace: 0, providers: [{ name: "x", endpoint: "https://x" }], prov_modal: { ...modal, field: 3 } } })
  expect(save).toContain("› [ Save ]")
  expect(save).toContain("[ Cancel ]")
  expect(save).not.toContain("› [ Cancel ]")
  const cancel = await frameOf({ Settings: { page: "provider_form", prov_replace: 0, providers: [{ name: "x", endpoint: "https://x" }], prov_modal: { ...modal, field: 4 } } })
  expect(cancel).toContain("› [ Cancel ]")
  expect(cancel).not.toContain("› [ Save ]")
  expect(cancel).toContain("Cancel (enter)")
  expect(cancel).toContain("Back (esc)")
  expect(cancel).not.toContain("Discard")
})

test("a saved api key alone does not make the existing-provider form dirty, a changed one does", async () => {
  const providers = [{ name: "x", endpoint: "https://x", api_key: "sk-saved" }]
  const body = (field: number, key = "sk-saved") => ({ Settings: { page: "provider_form", prov_replace: 0, providers, prov_modal: { name: "x", endpoint: "https://x", api_key: key, field } } })
  for (const field of [0, 3]) {
    const frame = await frameOf(body(field))
    expect(frame).toContain("Back (esc)")
    expect(frame).not.toContain("Discard (esc)")
  }
  expect(await frameOf(body(0, "sk-new"))).toContain("Discard (esc)")
})

test("unedited model form says Back, an edited one says Discard", async () => {
  const models = [{ uuid: "u1", name: "M", model_id: "m-1", provider_idx: 0, roles: ["main"] }]
  const modal = { uuid: "u1", editing_idx: 0, name: "M", model_id: "m-1", provider_idx: 0, roles: ["main"], field: 0 }
  const clean = await frameOf({ Settings: { page: "model_form", models, model_modal: modal } })
  expect(clean).toContain("Back (esc)")
  expect(clean).not.toContain("Discard (esc)")
  const edited = await frameOf({ Settings: { page: "model_form", models, model_modal: { ...modal, name: "M2" } } })
  expect(edited).toContain("Discard (esc)")
})

test("summary entries stay on one line", async () => {
  const body = { page: "quick", providers: [{ name: "QA provider", endpoint: "http://127.0.0.1:47911/v1" }], models: [{ name: "QA model", roles: ["main", "awareness", "planner", "compactor", "safeguard"], provider_idx: 0 }] }
  const frame = await frameOf({ Settings: body }, 120, 45)
  const lines = frame.split("\n")
  expect(lines.filter((l) => l.includes("safeguard") && !l.includes("QA model")).length).toBe(0)
  expect(lines.filter((l) => l.trim().startsWith("47911")).length).toBe(0)
  expect(lines.some((l) => l.includes("QA provider") && l.includes("…"))).toBe(true)
})

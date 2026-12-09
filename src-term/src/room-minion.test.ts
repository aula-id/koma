import { expect, test } from "bun:test"
import { ALWAYS_TOOL, PAGE, addedLine, draftOf, editForm, errorsFor, filterTools, lockGlyph, modelOptions, newForm, nextStep, pageStart, prevStep, rowLine, toggleTool, toolWindow } from "./room-minion.ts"
import type { MinionKind, MinionRow } from "./room-link.ts"

const coder: MinionKind = { kind: "coder", prefix: "coder-", used: 1, tools: ["read", "write", "bash", ALWAYS_TOOL], shelf: ["get"] }
const red: MinionKind = { kind: "red", prefix: "red-", used: 0, tools: ["read"], shelf: [] }
const row = (over: Partial<MinionRow> = {}): MinionRow => ({ id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 312, chat: "default", work: "Sonnet", ...over })

test("a preset with one kind starts at the name; with several it asks the kind first", () => {
  expect(newForm([coder]).step).toBe("name")
  expect(newForm([coder]).kind).toBe("coder")
  expect(newForm([coder, red]).step).toBe("kind")
})

test("an edit starts at the brief, keeps its name and kind, and never goes back past it", () => {
  const form = editForm(row(), [coder])
  expect(form).toMatchObject({ editing: true, step: "brief", kind: "coder", suffix: "dana", chat: null, work: null })
  expect(prevStep(form, [coder])).toBeNull()
  expect(nextStep(form, [coder])).toBe("tools")
})

test("steps run kind, name, brief, tools, models", () => {
  const form = newForm([coder, red])
  const seen: string[] = [form.step]
  let f = form
  for (let n = nextStep(f, [coder, red]); n; n = nextStep(f, [coder, red])) { f = { ...f, step: n }; seen.push(n) }
  expect(seen).toEqual(["kind", "name", "brief", "tools", "models"])
  expect(prevStep({ ...f, step: "name" }, [coder, red])).toBe("kind")
  expect(prevStep({ ...newForm([coder]), step: "name" }, [coder])).toBeNull()
})

test("the draft sends the brief only when asked, so a name keystroke never carries it", () => {
  const form = { ...newForm([coder]), suffix: "mia", brief: "SQL only.", chat: "m1", work: "" }
  expect(draftOf(form, [coder], false)).toEqual({ id: "coder-mia", kind: "coder", chat_model: "m1" })
  expect(draftOf(form, [coder], true)).toEqual({ id: "coder-mia", kind: "coder", brief: "SQL only.", chat_model: "m1" })
  expect(draftOf({ ...form, brief: "   " }, [coder], true).brief).toBeUndefined()
})

test("tools can only be turned off; the work protocol tool stays and all-on means no narrowing", () => {
  const all = coder.tools
  let tools = toggleTool(all, null, "bash")
  expect(tools).toEqual(["read", "write", ALWAYS_TOOL])
  expect(toggleTool(all, tools, ALWAYS_TOOL)).toEqual(tools)
  expect(toggleTool(all, tools, "nope")).toEqual(tools)
  tools = toggleTool(all, tools, "bash")
  expect(tools).toBeNull()
})

test("each error shows at the step that caused it", () => {
  const errors = [{ field: "name", text: "Name must be coder-<name>." }, { field: "brief", text: "Briefs can't contain {{." }, { field: "models", text: "m" }]
  expect(errorsFor("name", errors).map((e) => e.field)).toEqual(["name"])
  expect(errorsFor("brief", errors).map((e) => e.field)).toEqual(["brief"])
  expect(errorsFor("tools", errors)).toEqual([])
})

test("paging and the count line have no limit in them", () => {
  expect(pageStart(0)).toBe(0)
  expect(pageStart(PAGE - 1)).toBe(0)
  expect(pageStart(PAGE)).toBe(PAGE)
  expect(pageStart(199)).toBe(192)
  expect(addedLine([{ ...coder, used: 200 }])).toBe("Added coders: 200 (no limit)")
  expect(addedLine([coder, red])).toBe("Added coders: 1 (no limit) · Added reds: 0 (no limit)")
})

test("a row names its lock, its owner and both models", () => {
  expect(rowLine(row({ origin: "preset", id: "chief", kind: "chief", chat: "Opus", work: "-" }), "🔒", 80)).toMatch(/^🔒 chief +DA +chief +Opus +-$/)
  expect(rowLine(row(), "🔒", 80)).toContain("coder  (yours)")
  expect(rowLine(row(), "[L]", 20).length).toBeLessThanOrEqual(20)
  expect(lockGlyph({ KOMA_NO_EMOJI: "1" })).toBe("[L]")
  expect(lockGlyph({})).toBe("🔒")
})

test("a model step offers the usable choices and never Plan", () => {
  const choices = [{ id: "m1", name: "Fast", model_id: "f", provider: "a" }, { id: "m9", name: "PlanM", model_id: "p", provider: "c", available: false, reason: "no" }]
  expect(modelOptions(choices, false)).toEqual([{ id: "", label: "session default" }, { id: "m1", label: "Fast" }])
  expect(modelOptions(choices, true).map((o) => o.id)).toEqual([null, "", "m1"])
})

test("tool filter is a case-insensitive substring and the window never exceeds 5 rows", () => {
  const names = ["read", "Task_list", "group_task_complete", "a", "b", "c", "d"]
  expect(filterTools(names, "TASK")).toEqual(["Task_list", "group_task_complete"])
  expect(filterTools(names, "")).toEqual(names)
  expect(toolWindow(7, 0)).toEqual({ first: 0, count: 5, above: 0, below: 2 })
  expect(toolWindow(7, 6)).toEqual({ first: 2, count: 5, above: 2, below: 0 })
  expect(toolWindow(0, 0).count).toBe(0)
})

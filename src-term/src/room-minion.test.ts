import { expect, test } from "bun:test"
import { ALWAYS_TOOL, MAX_ID_LEN, PAGE, addedLine, blockers, briefError, displayError, discardTitle, draftOf, editForm, errorsFor, fieldsOf, focusError, formFromDraft, filterTools, freshCheck, isDirty, lockGlyph, modelOptions, moveField, nameError, newForm, pageStart, rebase, rowLine, toggleTool, toolWindow } from "./room-minion.ts"
import type { MinionKind, MinionRow } from "./room-link.ts"

const coder: MinionKind = { kind: "coder", prefix: "coder-", used: 1, tools: ["read", "write", "bash", ALWAYS_TOOL], shelf: ["get"] }
const red: MinionKind = { kind: "red", prefix: "red-", used: 0, tools: ["read"], shelf: [] }
const row = (over: Partial<MinionRow> = {}): MinionRow => ({ id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 312, focus: "", chat: "default", work: "Sonnet", ...over })

test("a preset with one kind starts typing the name; with several it asks the kind first", () => {
  expect(newForm([coder])).toMatchObject({ mode: "name", field: "name", kind: "coder" })
  expect(newForm([coder, red]).mode).toBe("kind")
})

test("an edit starts on the brief in the field list, keeps its name and kind, and the name row is skipped", () => {
  const form = editForm(row(), [coder])
  expect(form).toMatchObject({ editing: true, mode: "list", field: "brief", kind: "coder", suffix: "dana", chat: null, work: null })
  expect(fieldsOf(true)).toEqual(["focus", "brief", "tools", "chat", "work", "save"])
  expect(fieldsOf(false).slice(0, 3)).toEqual(["name", "focus", "brief"])
  expect(moveField(true, "brief", -1)).toBe("focus")
  expect(moveField(true, "focus", -1)).toBe("focus")
  expect(moveField(true, "work", 1)).toBe("save")
  expect(moveField(true, "save", 1)).toBe("save")
  expect(moveField(false, "brief", -1)).toBe("focus")
  expect(moveField(false, "focus", -1)).toBe("name")
})

test("a form is dirty once something differs from what it opened with, and the loaded brief rebases it", () => {
  const form = newForm([coder])
  expect(isDirty(form)).toBe(false)
  expect(isDirty({ ...form, suffix: "m" })).toBe(true)
  const edit = editForm(row(), [coder])
  const loaded = rebase({ ...edit, brief: "Saved brief" })
  expect(isDirty(loaded)).toBe(false)
  expect(isDirty({ ...loaded, brief: "Changed" })).toBe(true)
  expect(discardTitle({ ...form, suffix: "mia" }, [coder])).toBe("Discard the new coder-mia?")
  expect(discardTitle(form, [coder])).toBe("Discard the new coder?")
  expect(discardTitle(edit, [coder])).toBe("Discard the changes to coder-dana?")
})

test("a name is checked locally in the daemon's words", () => {
  expect(nameError("coder-", "")).toBe("")
  expect(nameError("coder-", "mia_2")).toBe("")
  for (const bad of ["Mia", "9a", "a-b", "a b", "_a", "é"]) expect(nameError("coder-", bad)).toBe("Name must be coder-<name>.")
  expect(nameError("coder-", "a".repeat(MAX_ID_LEN - 6))).toBe("")
  expect(nameError("coder-", "a".repeat(MAX_ID_LEN - 5))).toBe("Name must be coder-<name>.")
})

test("a brief is checked locally for {{ and control bytes", () => {
  expect(briefError("plain\nmultiline")).toBe("")
  expect(briefError("use {{x")).toBe("Briefs can't contain {{.")
  expect(briefError("a\x1bb")).toBe("Briefs can't contain control bytes.")
  expect(briefError("a\0b")).toBe("Briefs can't contain control bytes.")
  for (const c of ["\r", "\x07", "\x9b", "\u202e", "\u2066", "\u200b", "\ufeff"]) expect(briefError(`a${c}b`)).toBe("Briefs can't contain control bytes.")
  expect(briefError("tab\tand\nnewline")).toBe("")
  for (const c of ["\u202e", "\u2069", "\u200c", "\ufeff", "\u0890", "\u{110bd}", "\u{1d173}", "\x07", "\x9b"]) expect(displayError(`a${c}b`)).not.toBe("")
  expect(displayError("Zoë K-9, v2.0!")).toBe("")
  // The zero-width joiner is allowed in both, so emoji sequences work.
  expect(displayError("\u{1F468}\u200d\u{1F4BB} Dev")).toBe("")
  expect(briefError("\u{1F468}\u200d\u{1F4BB}")).toBe("")
})

test("an answer for another draft is dropped; one without an id (an older daemon) is kept", () => {
  const c = { ok: true, errors: [], alias: "MI", id: "coder-mia" }
  expect(freshCheck(c, "coder-mia")).toBe(c)
  expect(freshCheck(c, "coder-mi")).toBeNull()
  expect(freshCheck({ ok: true, errors: [] }, "coder-mi")).not.toBeNull()
  expect(freshCheck(null, "x")).toBeNull()
})

test("Save is blocked by an empty name, a local error, and a daemon error for this draft only", () => {
  const named = { ...newForm([coder]), suffix: "mia" }
  expect(blockers(named, [coder], null)).toEqual([])
  expect(blockers(newForm([coder]), [coder], null)).toEqual(["Give it a name first."])
  expect(blockers({ ...named, suffix: "Mia" }, [coder], null)).toEqual(["Name must be coder-<name>."])
  expect(blockers({ ...named, brief: "{{" }, [coder], null)).toEqual(["Briefs can't contain {{."])
  const err = { ok: false, errors: [{ field: "tools", text: "nope isn't a coder tool." }], id: "coder-mia" }
  expect(blockers(named, [coder], err)).toEqual(["nope isn't a coder tool."])
  expect(blockers(named, [coder], { ...err, id: "coder-old" })).toEqual([])
  // An edit has no name to check.
  expect(blockers(editForm(row(), [coder]), [coder], null)).toEqual([])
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

test("each error shows on the row that caused it", () => {
  const errors = [{ field: "name", text: "Name must be coder-<name>." }, { field: "brief", text: "Briefs can't contain {{." }, { field: "models", text: "m" }]
  expect(errorsFor("chat", errors).map((e) => e.field)).toEqual(["models"])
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

test("only the proposal the form itself asked for closes the form when it is saved", async () => {
  const { OwnProposal } = await import("./room-minion.ts")
  const own = new OwnProposal()
  own.seen({ id: "chief1", what: "minion" }) // the chief's proposal, before the form asked
  expect(own.closed("chief1")).toBe(false)
  own.ask()
  own.seen({ id: "model1", what: "model" }) // another kind never counts
  own.seen({ id: "form1", what: "minion" })
  expect(own.closed("chief2")).toBe(false)
  expect(own.closed("form1")).toBe(true)
  expect(own.closed("form1")).toBe(false)
})

test("formFromDraft maps a drafted minion to the form: suffix, brief, narrowed tools, models by id, model id or name", () => {
  const kinds = [{ kind: "coder", prefix: "coder-", used: 0, tools: ["read", "write", "bash", "group_task_complete"], shelf: [] }]
  const choices = [{ id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" }, { id: "m2", name: "Strong", model_id: "strong-1", provider: "acme" }]
  const form = formFromDraft({ id: "coder-mia", kind: "coder", brief: "SQL only.", tools: ["read"], chat_model: "FAST", work_model: "strong-1" }, kinds, choices)
  expect(form).toMatchObject({ editing: false, kind: "coder", suffix: "mia", brief: "SQL only.", tools: ["read", "group_task_complete"], chat: "m1", work: "m2" })
  expect(isDirty(form)).toBe(true)
  const plain = formFromDraft({ id: "coder-x", kind: "coder", chat_model: "unknown" }, kinds, choices)
  expect(plain).toMatchObject({ tools: null, chat: "", work: "", brief: "" })
})

test("a focus is one line of at most 120 characters, in the daemon's words, and blocks Save", () => {
  expect(focusError("")).toBe("")
  expect(focusError("frontend: React/TS, UI")).toBe("")
  expect(focusError("x".repeat(120))).toBe("")
  const msg = "A focus is one line of at most 120 characters."
  expect(focusError("x".repeat(121))).toBe(msg)
  expect(focusError("a\nb")).toBe(msg)
  expect(focusError("a {{ b")).toBe(msg)
  expect(focusError("a\u202eb")).toBe(msg)
  const form = { ...newForm([coder]), suffix: "mia", focus: "a\nb" }
  expect(blockers(form, [coder], null)).toContain(msg)
  expect(blockers({ ...form, focus: "ok" }, [coder], null)).not.toContain(msg)
})

test("the focus rides in the draft, trimmed, and round-trips through the form from a chief's draft", () => {
  const form = { ...newForm([coder]), suffix: "mia", focus: "  frontend: React/TS  " }
  expect(draftOf(form, [coder], false)).toMatchObject({ id: "coder-mia", focus: "frontend: React/TS" })
  expect(draftOf({ ...form, focus: "  " }, [coder], false).focus).toBeUndefined()
  const back = formFromDraft({ id: "coder-mia", kind: "coder", focus: "frontend: React/TS" }, [coder], [])
  expect(back.focus).toBe("frontend: React/TS")
  expect(draftOf(back, [coder], false).focus).toBe("frontend: React/TS")
  expect(isDirty(back)).toBe(true)
  const edit = editForm(row(), [coder])
  expect(isDirty({ ...edit, focus: "x" })).toBe(true)
  expect(isDirty(rebase({ ...edit, focus: "x" }))).toBe(false)
})

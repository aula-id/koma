import { expect, test } from "bun:test"
import { filterModels, minions } from "./room-model.ts"
import { parseRoomFrame } from "./room-link.ts"

const choices = [
  { id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" },
  { id: "m2", name: "Strong", model_id: "strong-1", provider: "other" },
]

test("search matches name, id and provider, every word", () => {
  expect(filterModels(choices, "").length).toBe(2)
  expect(filterModels(choices, "stro").map((c) => c.id)).toEqual(["m2"])
  expect(filterModels(choices, "acme fast").map((c) => c.id)).toEqual(["m1"])
  expect(filterModels(choices, "acme strong")).toEqual([])
})

test("lanes group under their minion", () => {
  const rows = [
    { avatar: "red", display: "Lab Red", lane: "chat", model: "a" },
    { avatar: "red", display: "Lab Red", lane: "work", model: "b" },
    { avatar: "clerk", display: "Clerk", lane: "work", model: "c" },
  ]
  expect(minions(rows).map((m) => [m.avatar, m.lanes.length])).toEqual([["red", 2], ["clerk", 1]])
})

test("model and notice frames parse", () => {
  expect(parseRoomFrame({ models: { choices: [{ id: "m1", name: "Fast", model_id: "f", provider: "acme" }], lanes: [] } })).toEqual({ type: "models", choices: [{ id: "m1", name: "Fast", model_id: "f", provider: "acme" }], lanes: [] })
  expect(parseRoomFrame({ notice: { text: "no" } })).toEqual({ type: "notice", text: "no" })
})

import { disabledNote, saveKey, usable } from "./room-model.ts"

test("the save prompt defaults to No: Enter discards, y or Tab then Enter saves, Esc discards", () => {
  // Enter on the default is No.
  expect(saveKey("no", { name: "return" })).toEqual({ selected: "no", answer: "no" })
  expect(saveKey("no", { name: "enter" })).toEqual({ selected: "no", answer: "no" })
  // y is Yes at once, whatever is highlighted.
  expect(saveKey("no", { name: "y" })).toEqual({ selected: "yes", answer: "yes" })
  expect(saveKey("yes", { name: "y" })).toEqual({ selected: "yes", answer: "yes" })
  // Tab moves to Yes without answering; Enter then confirms it; Tab again goes back to No.
  const tabbed = saveKey("no", { name: "tab" })
  expect(tabbed).toEqual({ selected: "yes" })
  expect(saveKey(tabbed.selected, { name: "return" })).toEqual({ selected: "yes", answer: "yes" })
  expect(saveKey("yes", { name: "tab" })).toEqual({ selected: "no" })
  // Esc and n are No from either side.
  expect(saveKey("yes", { name: "escape" })).toEqual({ selected: "no", answer: "no" })
  expect(saveKey("yes", { name: "n" })).toEqual({ selected: "no", answer: "no" })
  // The arrows move the highlight; other keys and ctrl/meta chords do nothing.
  expect(saveKey("no", { name: "right" })).toEqual({ selected: "yes" })
  expect(saveKey("yes", { name: "left" })).toEqual({ selected: "no" })
  expect(saveKey("no", { name: "x" })).toEqual({ selected: "no" })
  expect(saveKey("no", { name: "y", ctrl: true })).toEqual({ selected: "no" })
})

test("rows of an older daemon are usable and a disabled row names its reason", () => {
  const fast = { id: "m1", name: "Fast", model_id: "f", provider: "acme" }
  const plan = { id: "m9", name: "PlanM", model_id: "p", provider: "c", available: false, reason: "ClaudeAI (Plan) isn't available in /ultra" }
  expect([usable(fast), usable(plan)]).toEqual([true, false])
  expect(disabledNote([fast])).toBe("")
  expect(disabledNote([fast, plan])).toBe("ClaudeAI (Plan) isn't available in /ultra")
})

test("the chooser lists the lead rows only before a search, and dims a Plan row", async () => {
  const { chooserRows } = await import("./room-model.tsx")
  const lead = [{ id: "", label: "session default", detail: "d" }]
  const all = [...choices, { id: "m9", name: "PlanM", model_id: "p", provider: "c", available: false, reason: "no" }]
  const rows = chooserRows(all, "", lead)
  expect(rows.map((r) => r.id)).toEqual(["", "m1", "m2", "m9"])
  expect(rows.find((r) => r.id === "m9")).toMatchObject({ off: true, detail: "not available" })
  expect(chooserRows(all, "stro", lead).map((r) => r.id)).toEqual(["m2"])
})

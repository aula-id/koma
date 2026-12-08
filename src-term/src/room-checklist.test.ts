import { expect, test } from "bun:test"
import { NO_TARGET_HEADER, NO_TARGET_ROW, NO_TARGET_STRIP, checklistRows, headerTarget, targetCard, targetEmpty, targetStrip } from "./room-checklist.ts"
import type { ChecklistSlot, TargetAsk } from "./room-link.ts"

const empty: ChecklistSlot[] = [{ slot: "target_branch", hard: true }]
const set: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]
const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main"], repo: true }

test("the canonical strings are exactly the doc's", () => {
  expect(NO_TARGET_HEADER).toBe("✗ no target · /target")
  expect(NO_TARGET_STRIP).toBe("✗ target branch not set · code work waits · /target")
  expect(NO_TARGET_ROW).toBe("✗ Target branch   not set        required · code work waits")
})

test("an empty hard slot shows the red header, the strip and the row; a set one shows the green header", () => {
  expect(targetEmpty(empty)).toBe(true)
  expect(headerTarget(empty)).toEqual({ text: "✗ no target · /target", tone: "error" })
  expect(targetStrip(empty)).toBe(NO_TARGET_STRIP)
  expect(checklistRows(empty)).toEqual([NO_TARGET_ROW])
  expect(targetEmpty(set)).toBe(false)
  expect(headerTarget(set)).toEqual({ text: "✓ target feat/login", tone: "success" })
  expect(targetStrip(set)).toBeNull()
  expect(checklistRows(set)).toEqual(["✓ Target branch   feat/login     set by user"])
})

test("a preset without a target slot shows no target header or strip", () => {
  expect(headerTarget([])).toBeNull()
  expect(targetStrip([])).toBeNull()
  expect(targetEmpty([])).toBe(false)
})

test("a goal that holds code work locks the row, and a workspace or new branch reads plainly", () => {
  expect(checklistRows([{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, locked_by: "w1" }])).toEqual(["✓ Target branch   feat/login     locked for this goal"])
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "workspace" } }])?.text).toBe("✓ target workspace")
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "new", name: "feat/x", from: "abc" } }])?.text).toBe("✓ target feat/x (new)")
})

test("the casual card defaults to the checked-out branch with one Yes", () => {
  const card = targetCard(ask)
  expect(card.title).toBe("Code changes go on feat/login?")
  expect(card.yes).toBe("Yes, use feat/login")
  expect(card.target).toEqual({ kind: "branch", name: "feat/login" })
  expect(card.confirmDefault).toBe(false)
  expect(card.lines.join("\n")).toContain("To use another branch, switch to it in the chat first, then /target.")
})

test("the card on the default branch warns and asks for the daemon's explicit confirm", () => {
  const card = targetCard({ ...ask, current: "main" })
  expect(card.confirmDefault).toBe(true)
  expect(card.lines.some((l) => l.startsWith("⚠ main is your default branch"))).toBe(true)
})

test("outside a repo the card offers to edit in place, and a detached HEAD has no Yes", () => {
  const folder = targetCard({ ...ask, repo: false, current: "" })
  expect(folder.lines[0]).toBe("This folder is not a git repository. Coders will edit files in place.")
  expect(folder.yes).toBe("Yes, edit in place")
  expect(folder.target).toEqual({ kind: "workspace" })
  const detached = targetCard({ ...ask, current: "", detached: "3f2a91c" })
  expect(detached.lines[0]).toBe("You're not on a branch (detached at 3f2a91c). Switch to a branch in the chat first.")
  expect(detached.yes).toBeNull()
  expect(detached.target).toBeNull()
})

test("a branch switched after the slot was set reopens the card with the daemon's sentence", () => {
  const card = targetCard({ ...ask, current: "fix/typo", reason: "You switched to fix/typo. Code changes go on fix/typo?" })
  expect(card.title).toBe("You switched to fix/typo. Code changes go on fix/typo?")
})

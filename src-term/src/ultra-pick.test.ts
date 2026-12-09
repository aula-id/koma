import { expect, test } from "bun:test"
import { FALLBACK_CARDS, firstRow, pickKey, clearCopy, wipeFailure, wipeSplash } from "./ultra-pick.ts"
import { roomMarkLabel } from "./chat.tsx"
import { parseRoomFrame, type WipeInfo } from "./room-link.ts"

const info = (over: Partial<WipeInfo> = {}): WipeInfo => ({ token: "t", lanes_running: 0, tasks_unmerged: 0, files_changed: 0, integration_ahead: 0, shelf_items: 14, lanes: 3, worktrees: [], empty: false, ...over })

test("the picker starts on the remembered preset, else the default, and skips what cannot be picked", () => {
  expect(firstRow(FALLBACK_CARDS, null)).toBe(0)
  expect(firstRow(FALLBACK_CARDS, "security")).toBe(2)
  // Ultracode opens anywhere, so the fallback card can be picked.
  expect(firstRow(FALLBACK_CARDS, "ultracode")).toBe(1)
  expect(FALLBACK_CARDS[1]).toMatchObject({ requires_git: false, available: true })
  expect(pickKey(FALLBACK_CARDS, 0, { name: "down" }).selected).toBe(1)
  expect(pickKey(FALLBACK_CARDS, 2, { name: "return" })).toEqual({ selected: 2, pick: "security" })
  expect(pickKey(FALLBACK_CARDS, 0, { name: "escape" }).cancel).toBe(true)
})

test("the clear confirm lists what is deleted and what stays, with worktrees and branches only for ultracode", () => {
  const casual = clearCopy("casual", info())
  expect(casual.title).toBe("Clear this /ultra room?")
  expect([casual.no, casual.yes]).toEqual(["No, keep it", "Yes, clear"])
  const text = casual.lines.join("\n")
  expect(text).toContain("the chat with the team")
  expect(text).toContain("the tasks")
  expect(text).toContain("the shelf: 14 items")
  expect(text).toContain("Work already landed is not touched")
  expect(text).toContain("saved minions and models stay")
  expect(casual.lines).toContain("This cannot be undone.")
  expect(text).not.toContain("worktrees")
  const code = clearCopy("ultracode", info({ worktrees: [{ lane: "coder-alice", branch: "ultra/3f2a/t2", adds: 120, dels: 4, files: 5 }] })).lines.join("\n")
  expect(code).toContain("its worktrees and the ultra/<id>/* branches")
  expect(code).toContain("coder-alice  ultra/3f2a/t2  +120 −4  (5 files)")
  expect(wipeSplash(FALLBACK_CARDS, "casual")).toBe("Clearing Casual…")
  expect(wipeFailure(FALLBACK_CARDS, "casual", "a lane is stuck")).toBe("Could not wipe Casual: a lane is stuck. Nothing was cleared.")
})

test("the wipe frames parse and the chat mark names the preset", () => {
  const frame = parseRoomFrame({ wipe_summary: { token: "t", shelf_items: 2, lanes: 1, empty: false, worktrees: [{ lane: "a", branch: "b", adds: 1, dels: 2, files: 3 }] } })
  expect(frame).toMatchObject({ type: "wipe_summary", summary: { token: "t", shelf_items: 2, worktrees: [{ lane: "a", files: 3 }] } })
  expect(parseRoomFrame({ wipe_done: { token: "t" } })).toEqual({ type: "wipe_done", token: "t" })
  expect(roomMarkLabel("casual")).toBe("◉ ultra · casual")
  expect(roomMarkLabel(true)).toBe("◉ secure room")
})

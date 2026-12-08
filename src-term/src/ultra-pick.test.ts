import { expect, test } from "bun:test"
import { FALLBACK_CARDS, firstRow, pickKey, switchTarget, wipeCopy, wipeFailure, wipeSplash } from "./ultra-pick.ts"
import { roomMarkLabel } from "./chat.tsx"
import { parseRoomFrame, type WipeInfo } from "./room-link.ts"

const info = (over: Partial<WipeInfo> = {}): WipeInfo => ({ token: "t", lanes_running: 0, tasks_unmerged: 0, files_changed: 0, integration_ahead: 0, shelf_items: 14, lanes: 3, worktrees: [], empty: false, ...over })

test("the picker starts on the remembered preset, else the default, and skips what cannot be picked", () => {
  expect(firstRow(FALLBACK_CARDS, null)).toBe(0)
  expect(firstRow(FALLBACK_CARDS, "security")).toBe(2)
  expect(firstRow(FALLBACK_CARDS, "ultracode")).toBe(0)
  expect(pickKey(FALLBACK_CARDS, 0, { name: "down" }).selected).toBe(2)
  expect(pickKey(FALLBACK_CARDS, 2, { name: "return" })).toEqual({ selected: 2, pick: "security" })
  expect(pickKey(FALLBACK_CARDS, 0, { name: "escape" }).cancel).toBe(true)
})

test("picking the current preset says so and picking another goes to the wipe", () => {
  expect(switchTarget(FALLBACK_CARDS, "casual", "casual")).toEqual({ same: true, text: "Already on Casual." })
  expect(switchTarget(FALLBACK_CARDS, "casual", "security")).toEqual({ same: false })
})

test("the wipe confirm copy is the design's, with the worktree block only when work is unmerged", () => {
  const plain = wipeCopy(FALLBACK_CARDS, "casual", "security", info())
  expect(plain.title).toBe("Switch to Security?")
  expect(plain.no).toBe("No, keep Casual")
  expect(plain.yes).toBe("Yes, wipe and switch")
  expect(plain.lines).toContain("This cannot be undone.")
  expect(plain.lines.join("\n")).not.toContain("worktree")
  const loss = wipeCopy(FALLBACK_CARDS, "casual", "security", info({ worktrees: [{ lane: "coder-alice", branch: "ultra/3f2a/t2", adds: 120, dels: 4, files: 5 }] }))
  expect(loss.lines.join("\n")).toContain("1 worktree with changes not landed:")
  expect(loss.lines.join("\n")).toContain("coder-alice  ultra/3f2a/t2  +120 −4  (5 files)")
  const empty = wipeCopy(FALLBACK_CARDS, "casual", "security", info({ empty: true }))
  expect(empty.lines).toEqual(["The Casual room for this chat is empty; nothing is lost."])
  expect(wipeSplash(FALLBACK_CARDS, "casual", "ultracode")).toBe("Wiping Casual… opening Ultracode")
  expect(wipeFailure(FALLBACK_CARDS, "casual", "a lane is stuck")).toBe("Could not wipe Casual: a lane is stuck. Nothing was switched.")
})

test("the wipe frames parse and the chat mark names the preset", () => {
  const frame = parseRoomFrame({ wipe_summary: { token: "t", shelf_items: 2, lanes: 1, empty: false, worktrees: [{ lane: "a", branch: "b", adds: 1, dels: 2, files: 3 }] } })
  expect(frame).toMatchObject({ type: "wipe_summary", summary: { token: "t", shelf_items: 2, worktrees: [{ lane: "a", files: 3 }] } })
  expect(parseRoomFrame({ wipe_done: { token: "t" } })).toEqual({ type: "wipe_done", token: "t" })
  expect(roomMarkLabel("casual")).toBe("◉ ultra · casual")
  expect(roomMarkLabel(true)).toBe("◉ secure room")
})

import { expect, test } from "bun:test"
import { stickyPreview, userPieces } from "./chat.tsx"

test("a sticky message is one line", () => {
  expect(stickyPreview("one line")).toBe("one line")
  expect(stickyPreview("first\n")).toBe("first")
  expect(stickyPreview("\n\n  first\n")).toBe("  first")
})

test("a longer sticky message keeps its first line and marks the rest with an ellipsis", () => {
  const message = "you are correctly using triple backtick right?\nlike\n```rust\n// content\n```"
  expect(stickyPreview(message)).toBe("you are correctly using triple backtick right? …")
  expect(stickyPreview(message)).not.toContain("...")
})

test("a message that holds only a paste is named after it", () => {
  expect(stickyPreview("", [{ kind: "pasted_text", marker_n: 1, rel_path: "pastes/1.txt" }])).toBe("Pasted Text #1")
  expect(stickyPreview("", [{ kind: "image", marker_n: 2, rel_path: "a.png" }, { kind: "pasted_text", marker_n: 3, rel_path: "p", label: "notes.md" }])).toBe("Image #2 · notes.md")
  expect(stickyPreview('<<<pasted_text n=4 path="pastes/04.txt">>>\nbody\n<<<end_pasted_text n=4>>>')).toBe("[Pasted Text #4]")
})

test("a paste fence stays in the message as a reference and hides the body", () => {
  const fence = 'can you see the text?\n\n<<<pasted_text n=2 path="pastes/02-paste.txt">>>\nfirst line\nsecond line\nthird line\n<<<end_pasted_text n=2>>>'
  expect(userPieces(fence)).toEqual([
    { kind: "text", text: "can you see the text?\n\n" },
    { kind: "mark", text: "[Pasted Text #2]" },
  ])
  expect(userPieces("[Image #4]\nok now can you see this?")).toEqual([
    { kind: "mark", text: "[Image #4]" },
    { kind: "text", text: "\nok now can you see this?" },
  ])
})

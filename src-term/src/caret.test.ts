import { expect, test } from "bun:test"
import { charIndexAt, charIndexOf, composerIsAhead, offsetOfChar, setCaretChar, utf16Offset, type CaretArea } from "./caret.ts"

test("a picked path parks the caret after the trailing space", () => {
  const text = "@src/main.rs "
  const end = [...text].length
  expect(utf16Offset(text, end)).toBe(text.length)
  expect(charIndexAt(text, text.length)).toBe(end)
})

test("the caret stays after a folder so the palette can keep browsing", () => {
  const text = "@src/"
  expect(utf16Offset(text, 5)).toBe(5)
  expect(charIndexAt(text, 5)).toBe(5)
})

test("a menu input stays ahead of a short echo", () => {
  expect(composerIsAhead("done", "do")).toBe(true)
  expect(composerIsAhead("done", "don")).toBe(true)
  expect(composerIsAhead("done", "done")).toBe(false)
  expect(composerIsAhead("done", "")).toBe(false)
  expect(composerIsAhead("@foo", "@src/foo.ts ")).toBe(false)
})

test("an astral character counts as one daemon cursor step", () => {
  const text = "@a🙂b "
  expect([...text].length).toBe(5)
  expect(text.length).toBe(6)
  expect(utf16Offset(text, 5)).toBe(text.length)
  expect(charIndexAt(text, text.length)).toBe(5)
  expect(charIndexAt(text, utf16Offset(text, 3))).toBe(3)
})

test("daemon paste rebases newer insertion and deletion with Unicode", async () => {
  const { mergeComposerChange } = await import("./caret.ts")
  expect(mergeComposerChange("hi 🐈", "hi 🐈 newer", "hi 🐈[Image #1]")).toBe("hi 🐈[Image #1] newer")
  expect(mergeComposerChange("hello world", "hello world!", "hello [Pasted Text #1]world")).toBe("hello [Pasted Text #1]world!")
  expect(mergeComposerChange("abc tail", "bc tail", "abc [Image #1]tail")).toBe("bc [Image #1]tail")
})

// A stand-in for the OpenTUI textarea: offsets are display cells, CJK and emoji
// are two cells, a line break is one.
function fakeArea(text: string, cursorOffset = 0): CaretArea {
  const cells = (part: string) => [...part].reduce((sum, char) => sum + (char.codePointAt(0)! >= 0x2e80 ? 2 : 1), 0)
  return {
    cursorOffset,
    plainText: text,
    editBuffer: { measureText: cells },
    getTextRange(start: number, end: number) {
      let out = ""
      let at = 0
      for (const char of text) {
        if (at >= end) break
        if (at >= start) out += char
        at += cells(char)
      }
      return out
    },
  }
}

test("the textarea caret converts to daemon scalars across CJK, emoji and lines", () => {
  const text = "修正 🐈\nok"
  const area = fakeArea(text)
  // 修 正 ␠ 🐈 ⏎ o k
  const offsets = [0, 2, 4, 5, 7, 8, 9, 10]
  offsets.forEach((offset, chars) => {
    area.cursorOffset = offset
    expect(charIndexOf(area)).toBe(chars)
    expect(offsetOfChar(area, chars)).toBe(offset)
  })
})

test("the end of the draft is its measured width, never its UTF-16 length", () => {
  const text = "修正 @src/main.rs "
  const area = fakeArea(text)
  expect(offsetOfChar(area, Infinity)).toBe(18)
  expect(offsetOfChar(area, [...text].length)).toBe(18)
  expect(offsetOfChar(area, 999)).toBe(18)
  expect(offsetOfChar(area, -1)).toBe(0)
  expect(offsetOfChar(fakeArea(""), Infinity)).toBe(0)
  setCaretChar(area, 16)
  expect(area.cursorOffset).toBe(18)
  expect(charIndexOf(area)).toBe(16)
})

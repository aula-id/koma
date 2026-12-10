import { expect, test } from "bun:test"
import { atEnd, briefRows, maxOffset, scrollOffset, sizeLabel, wrapBrief } from "./room-brief.ts"

test("a brief wraps at word breaks, keeps its own line breaks and never loses text", () => {
  const rows = wrapBrief("You only write SQL migrations under migrations/.\nKeep each one reversible.", 24)
  expect(rows.every((r) => r.length <= 24)).toBe(true)
  expect(rows.join(" ").replace(/\s+/g, " ")).toBe("You only write SQL migrations under migrations/. Keep each one reversible.")
  expect(wrapBrief("a\n\nb", 20)).toEqual(["a", "", "b"])
  expect(wrapBrief("x".repeat(50), 20).join("")).toBe("x".repeat(50))
})

test("a 1 MiB brief wraps once and is read in pages", () => {
  const rows = wrapBrief("word ".repeat(210_000), 80)
  expect(rows.length).toBeGreaterThan(10_000)
  expect(briefRows(rows, 0, 10)).toHaveLength(10)
  expect(atEnd(0, rows.length, 10)).toBe(false)
  expect(atEnd(maxOffset(rows.length, 10), rows.length, 10)).toBe(true)
})

test("a brief that fits the card counts as read at once; a taller one only at its end", () => {
  expect(atEnd(0, 5, 10)).toBe(true)
  expect(atEnd(0, 10, 10)).toBe(true)
  expect(atEnd(0, 11, 10)).toBe(false)
  expect(atEnd(1, 11, 10)).toBe(true)
})

test("paging keys move by a page less one row, and stop at both ends", () => {
  expect(scrollOffset(0, { name: "pagedown" }, 100, 10)).toBe(9)
  expect(scrollOffset(85, { name: "pagedown" }, 100, 10)).toBe(90)
  expect(scrollOffset(3, { name: "pageup" }, 100, 10)).toBe(0)
  expect(scrollOffset(0, { name: "end" }, 100, 10)).toBe(90)
  expect(scrollOffset(5, { name: "home" }, 100, 10)).toBe(0)
  expect(scrollOffset(0, { name: "space" }, 100, 10)).toBe(9)
  expect(scrollOffset(95, { name: "space" }, 100, 10)).toBe(90)
  expect(scrollOffset(20, { name: "space", shift: true }, 100, 10)).toBe(11)
  expect(scrollOffset(3, { name: "space", shift: true }, 100, 10)).toBe(0)
  expect(scrollOffset(0, { name: "x" }, 100, 10)).toBeNull()
  expect(scrollOffset(0, { name: "pagedown", ctrl: true }, 100, 10)).toBeNull()
})

test("sizes read as the panel names them", () => {
  expect(sizeLabel(1)).toBe("1 byte")
  expect(sizeLabel(312)).toBe("312 bytes")
  expect(sizeLabel(2048)).toBe("2.0 KiB")
  expect(sizeLabel(1 << 20)).toBe("1.0 MiB")
})

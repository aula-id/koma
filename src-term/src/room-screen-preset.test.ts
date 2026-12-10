import { afterEach, beforeEach, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { saveScreen, savedScreen, screenFile } from "./room-screen.ts"

let dir = ""
let before: string | undefined
beforeEach(() => { before = process.env.KOMA_TEST_DATA_DIR; dir = mkdtempSync(join(tmpdir(), "koma-screen-")); process.env.KOMA_TEST_DATA_DIR = dir })
afterEach(() => { if (before === undefined) delete process.env.KOMA_TEST_DATA_DIR; else process.env.KOMA_TEST_DATA_DIR = before; rmSync(dir, { recursive: true, force: true }) })

test("the security room keeps today's one screen file; other presets get their own", () => {
  expect(screenFile()).toBe(join(dir, "room-screen"))
  expect(screenFile("security")).toBe(join(dir, "room-screen"))
  expect(screenFile("casual")).toBe(join(dir, "ultra", "presets", "casual", "screen"))
  // An id that is not a plain preset name never builds a path.
  expect(screenFile("../x")).toBe(join(dir, "room-screen"))
})

test("each preset remembers its own screen", () => {
  saveScreen("split")
  saveScreen("team", "casual")
  expect(savedScreen()).toBe("split")
  expect(savedScreen("security")).toBe("split")
  expect(savedScreen("casual")).toBe("team")
  expect(savedScreen("ultracode")).toBe("user")
  expect(readFileSync(join(dir, "ultra", "presets", "casual", "screen"), "utf8")).toBe("team\n")
})

test("with no saved choice every preset shows the chief only", () => {
  for (const preset of [undefined, "security", "casual", "ultracode"]) expect(savedScreen(preset)).toBe("user")
})

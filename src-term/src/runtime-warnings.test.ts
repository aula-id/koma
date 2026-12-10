import { afterEach, expect, test } from "bun:test"
import { EventEmitter } from "node:events"
import { MAX_WARNINGS, installRuntimeWarnings, recordWarning, resetRuntimeWarnings, runtimeWarnings, subscribeWarnings, warningText } from "./runtime-warnings.ts"

let undo = () => {}
afterEach(() => { undo(); resetRuntimeWarnings() })

test("emitWarning is recorded and never written to stderr", async () => {
  const written: string[] = []
  const write = process.stderr.write.bind(process.stderr)
  process.stderr.write = ((chunk: unknown) => { written.push(String(chunk)); return true }) as typeof process.stderr.write
  try {
    undo = installRuntimeWarnings()
    const e = new EventEmitter()
    for (let i = 0; i < 11; i++) e.on("x", () => {})
    process.emitWarning("old api", "DeprecationWarning")
    await new Promise((r) => setTimeout(r, 20))
  } finally {
    process.stderr.write = write
  }
  expect(written).toEqual([])
  const kinds = runtimeWarnings().map((w) => w.type)
  expect(kinds).toContain("MaxListenersExceededWarning")
  expect(kinds).toContain("DeprecationWarning")
})

test("the same warning bumps its count and is only new once", () => {
  const seen: boolean[] = []
  subscribeWarnings((_w, first) => seen.push(first))
  recordWarning("W", "same")
  recordWarning("W", "same")
  recordWarning("W", "other")
  expect(seen).toEqual([true, false, true])
  expect(runtimeWarnings().find((w) => w.message === "same")!.count).toBe(2)
})

test("the list is bounded and the oldest warning is dropped", () => {
  for (let i = 0; i < MAX_WARNINGS + 5; i++) recordWarning("W", `m${i}`)
  expect(runtimeWarnings().length).toBe(MAX_WARNINGS)
  expect(runtimeWarnings()[0]!.message).toBe("m5")
  // A dropped warning is new again.
  const seen: boolean[] = []
  subscribeWarnings((_w, first) => seen.push(first))
  recordWarning("W", "m0")
  expect(seen).toEqual([true])
})

test("an unsubscribed listener hears nothing, and the toast text is one short line", () => {
  let n = 0
  const off = subscribeWarnings(() => { n++ })
  off()
  recordWarning("W", "a")
  expect(n).toBe(0)
  const text = warningText({ type: "W", message: `long\n${"x".repeat(300)}`, where: "", count: 1 })
  expect(text.startsWith("Runtime warning: long x")).toBe(true)
  expect(text.includes("\n")).toBe(false)
  expect(text.length).toBeLessThan(150)
})

test("index installs the interceptor first and lifts the renderer's listener limit", async () => {
  const source = await Bun.file(new URL("./index.tsx", import.meta.url)).text()
  const imports = [...source.matchAll(/^import .*$/gm)].map((m) => m[0])
  expect(imports[0]).toContain("perf-guard-install")
  expect(imports[1]).toContain("runtime-warnings-install")
  expect(source).toContain("renderer.setMaxListeners(128)")
})

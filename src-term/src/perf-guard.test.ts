import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { clearPerfEntries, installPerfGuard } from "./perf-guard.ts"

test("default env neutralises measure and mark", () => {
  const perf: { measure?: unknown; mark?: unknown } = { measure: () => 1, mark: () => 2 }
  expect(installPerfGuard({}, perf)).toBe(true)
  expect(perf.measure).toBeUndefined()
  expect(typeof perf.mark).toBe("function")
  expect((perf.mark as () => unknown)()).toBeUndefined()
})

test("KOMA_TERM_PROFILE=1 leaves perf untouched", () => {
  const measure = () => 1
  const mark = () => 2
  const perf = { measure, mark }
  expect(installPerfGuard({ KOMA_TERM_PROFILE: "1" }, perf)).toBe(false)
  expect(perf.measure).toBe(measure)
  expect(perf.mark).toBe(mark)
})

test("clearPerfEntries calls both and survives a throw", () => {
  const calls: string[] = []
  clearPerfEntries({ clearMeasures: () => { calls.push("measures"); throw new Error("x") }, clearMarks: () => { calls.push("marks") } })
  expect(calls).toEqual(["measures", "marks"])
  clearPerfEntries({})
})

test("importing perf-guard.ts leaves the real performance alone", () => {
  expect(typeof performance.measure).toBe("function")
})

test("the install module neutralises measure in a fresh process", async () => {
  const dir = mkdtempSync(join(tmpdir(), "perf-guard-"))
  const script = join(dir, "check.ts")
  const install = join(import.meta.dir, "perf-guard-install.ts")
  writeFileSync(script, `import ${JSON.stringify(install)}\nconsole.log(typeof performance.measure)\n`)
  const run = async (extra: Record<string, string>) => {
    const env: Record<string, string> = { ...(process.env as Record<string, string>) }
    delete env.KOMA_TERM_PROFILE
    const proc = Bun.spawn([process.execPath, script], { env: { ...env, ...extra }, stdout: "pipe", stderr: "pipe" })
    const out = await new Response(proc.stdout).text()
    await proc.exited
    return out.trim()
  }
  expect(await run({})).toBe("undefined")
  expect(await run({ KOMA_TERM_PROFILE: "1" })).toBe("function")
})

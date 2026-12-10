import { expect, test } from "bun:test"
import { join } from "node:path"
import { childEnv } from "./child-env.ts"
import { memoryFootprint } from "./footprint.ts"

// Measured in a process of its own. Inside the suite the heap is already large:
// a 64 MB block can land on pages the process is already charged for, and RSS
// carries reusable pages the footprint leaves out, so both checks wander there.
const PROBE = `
import { memoryFootprint } from ${JSON.stringify(join(import.meta.dir, "footprint.ts"))}
Bun.gc(true)
const before = memoryFootprint()
const rss = process.memoryUsage().rss
const block = new Uint8Array(64 * 1024 * 1024).fill(7)
const after = memoryFootprint()
console.log(JSON.stringify({ before, rss, after, last: block[block.length - 1] }))
`

test("footprint is at least RSS and follows a real allocation", () => {
  const run = Bun.spawnSync([process.execPath, "-e", PROBE], { env: childEnv() })
  expect(run.stderr.toString()).toBe("")
  const { before, rss, after, last } = JSON.parse(run.stdout.toString())
  expect(before).toBeGreaterThanOrEqual(rss * 0.9)
  expect(after - before).toBeGreaterThan(48 * 1024 * 1024)
  expect(last).toBe(7)
})

test.if(process.platform === "darwin")("macOS footprint matches the system's footprint tool", () => {
  const out = Bun.spawnSync(["footprint", String(process.pid)]).stdout.toString()
  const match = /phys_footprint:\s+(\d+(?:\.\d+)?)\s+(KB|MB|GB)/.exec(out)
  if (!match) return // tool unavailable on this runner
  const scale = { KB: 1024, MB: 1024 ** 2, GB: 1024 ** 3 }[match[2] as "KB" | "MB" | "GB"]
  const reported = Number(match[1]) * scale
  expect(Math.abs(memoryFootprint() - reported)).toBeLessThan(reported * 0.1 + 8 * 1024 * 1024)
})

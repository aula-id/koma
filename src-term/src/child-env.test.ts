import { describe, expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { childEnv } from "./child-env"

const launcher = { NODE_ENV: "production", KOMA_PARENT_NODE_ENV: "", PATH: "/bin" }

describe("childEnv", () => {
  test("drops NODE_ENV and the marker when the user had none", () => {
    const env = childEnv(undefined, launcher)
    expect("NODE_ENV" in env).toBe(false)
    expect("KOMA_PARENT_NODE_ENV" in env).toBe(false)
    expect(env.PATH).toBe("/bin")
  })
  test("restores the parent's NODE_ENV", () => {
    const env = childEnv(undefined, { ...launcher, KOMA_PARENT_NODE_ENV: "test" })
    expect(env.NODE_ENV).toBe("test")
    expect("KOMA_PARENT_NODE_ENV" in env).toBe(false)
  })
  test("passes NODE_ENV through without the marker", () => {
    expect(childEnv(undefined, { NODE_ENV: "production" }).NODE_ENV).toBe("production")
  })
  test("extra wins and undefined values are dropped", () => {
    const env = childEnv({ NODE_ENV: "x", A: "1" }, { ...launcher, B: undefined })
    expect(env.NODE_ENV).toBe("x")
    expect(env.A).toBe("1")
    expect("B" in env).toBe(false)
  })
  test("drops the launcher's listed names and the marker", () => {
    const env = childEnv(undefined, {
      ...launcher,
      KOMA_CLIENT_ONLY_ENV: "BUN_JSC_useFTLJIT,BUN_JSC_useOMGJIT,BUN_JSC_notThere",
      BUN_JSC_useFTLJIT: "0",
      BUN_JSC_useOMGJIT: "0",
    })
    expect("BUN_JSC_useFTLJIT" in env).toBe(false)
    expect("BUN_JSC_useOMGJIT" in env).toBe(false)
    expect("KOMA_CLIENT_ONLY_ENV" in env).toBe(false)
    expect(env.PATH).toBe("/bin")
  })
  test("an unlisted BUN_JSC_* the user set passes through", () => {
    const env = childEnv(undefined, {
      ...launcher,
      KOMA_CLIENT_ONLY_ENV: "BUN_JSC_useOMGJIT",
      BUN_JSC_useFTLJIT: "1",
      BUN_JSC_useOMGJIT: "0",
    })
    expect(env.BUN_JSC_useFTLJIT).toBe("1")
    expect("BUN_JSC_useOMGJIT" in env).toBe(false)
  })
  test("an empty or missing marker changes nothing", () => {
    const base = { ...launcher, BUN_JSC_useFTLJIT: "1" }
    const empty = childEnv(undefined, { ...base, KOMA_CLIENT_ONLY_ENV: "" })
    expect("KOMA_CLIENT_ONLY_ENV" in empty).toBe(false)
    expect(empty.BUN_JSC_useFTLJIT).toBe("1")
    expect(childEnv(undefined, base).BUN_JSC_useFTLJIT).toBe("1")
  })
  test("extra wins over a listed name", () => {
    const env = childEnv({ BUN_JSC_useFTLJIT: "1" }, { KOMA_CLIENT_ONLY_ENV: "BUN_JSC_useFTLJIT", BUN_JSC_useFTLJIT: "0" })
    expect(env.BUN_JSC_useFTLJIT).toBe("1")
  })
  test("does not mutate its input or process.env", () => {
    const input = { ...launcher }
    const before = JSON.stringify(process.env)
    childEnv({ A: "1" }, input)
    childEnv({ A: "1" })
    expect(input).toEqual(launcher)
    expect(JSON.stringify(process.env)).toBe(before)
  })
  test.skipIf(process.platform === "win32")("a real child sees no NODE_ENV", async () => {
    const proc = Bun.spawn(["sh", "-c", "echo [$NODE_ENV]"], {
      env: childEnv(undefined, { ...process.env, NODE_ENV: "production", KOMA_PARENT_NODE_ENV: "" }),
      stdout: "pipe",
    })
    expect((await new Response(proc.stdout).text()).trim()).toBe("[]")
  })
})

function sources(dir: string): string[] {
  const out: string[] = []
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name)
    if (entry.isDirectory()) out.push(...sources(path))
    else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) out.push(path)
  }
  return out
}

describe("spawn sites", () => {
  test("every spawn passes childEnv()", () => {
    const missing: string[] = []
    for (const file of sources(import.meta.dir)) {
      const lines = readFileSync(file, "utf8").split("\n")
      lines.forEach((line, i) => {
        if (/^\s*(\/\/|\*)/.test(line)) return
        if (!/(Bun\.spawn(Sync)?\(|(^|[^.\w])spawn(Sync)?\(|\bexec(File)?(Sync)?\(|Bun\.\$)/.test(line)) return
        if (/\.exec\(/.test(line) && !/child_process/.test(line)) return
        if (!lines.slice(i, i + 9).join("\n").includes("childEnv(")) missing.push(`${file}:${i + 1}`)
      })
    }
    expect(missing).toEqual([])
  })
})

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

// The release workflow drives the built terminal through scripts/verify-terminal-release.py,
// which waits for the quit dialogs' words and presses their keys. That script only runs on a
// release, so a renamed prompt or key would first fail there. Keep the two in step here.
const script = readFileSync(join(import.meta.dir, "..", "..", "scripts", "verify-terminal-release.py"), "utf8")
const quit = readFileSync(join(import.meta.dir, "quit.tsx"), "utf8")

test("the release check waits for quit prompts the terminal still shows, and presses their keys", () => {
  const table = script.match(/prompts = \{([^}]*)\}/)
  expect(table).not.toBeNull()
  const pairs = [...table![1]!.matchAll(/'([^']+)': '([^']+)'/g)].map((m) => [m[1]!, m[2]!] as const)
  expect(pairs.length).toBe(2)
  for (const [prompt, key] of pairs) {
    expect(quit).toContain(prompt)
    expect(quit).toMatch(new RegExp(`\\(${key}\\)`))
  }
})

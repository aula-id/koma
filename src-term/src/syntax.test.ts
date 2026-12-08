import { afterAll, beforeAll, expect, test } from "bun:test"
import {
  holdSyntax,
  markdownHighlighter,
  releaseSyntaxClient,
  setSyntaxIdleMs,
  subscribeSyntax,
  syntaxClient,
  syntaxClientStarted,
  syntaxGeneration,
} from "./syntax.ts"

const until = async (done: () => boolean, ms = 5000) => {
  const end = Date.now() + ms
  while (!done()) {
    if (Date.now() > end) throw new Error("timed out")
    await Bun.sleep(10)
  }
}

// Every test file shares one process, and a file that rendered markdown before
// this one can leave the highlighter running.
beforeAll(async () => {
  for (const end = Date.now() + 5000; syntaxClientStarted() && Date.now() < end; await Bun.sleep(10)) await releaseSyntaxClient()
})

afterAll(async () => {
  setSyntaxIdleMs(60_000)
  await releaseSyntaxClient()
})

test("importing syntax.ts starts no highlighter; the first call does and later calls share it", () => {
  expect(syntaxClientStarted()).toBe(false)
  const first = syntaxClient()
  expect(syntaxClientStarted()).toBe(true)
  expect(syntaxClient()).toBe(first)
})

test("an idle highlighter is released, and the next request starts a fresh one", async () => {
  const first = syntaxClient()
  expect((await first.highlightOnce("# x", "markdown")).error).toBeUndefined()
  const before = syntaxGeneration()
  let notified = 0
  const stop = subscribeSyntax(() => notified++)
  setSyntaxIdleMs(50)
  await until(() => !syntaxClientStarted())
  stop()
  expect(syntaxGeneration()).toBe(before + 1)
  expect(notified).toBe(1)
  setSyntaxIdleMs(0)
  const next = syntaxClient()
  expect(next).not.toBe(first)
  const result = await next.highlightOnce("def x(): return 1", "python")
  expect(result.error).toBeUndefined()
  expect(result.highlights?.length).toBeGreaterThan(0)
})

test("the markdown highlighter routes to the current worker and is never released mid-request or while held", async () => {
  setSyntaxIdleMs(0)
  await releaseSyntaxClient()
  expect(syntaxClientStarted()).toBe(false)
  const pending = markdownHighlighter.highlightOnce("**bold**", "markdown")
  expect(syntaxClientStarted()).toBe(true)
  expect(await releaseSyntaxClient()).toBe(false)
  expect((await pending).highlights?.length).toBeGreaterThan(0)

  const release = holdSyntax()
  setSyntaxIdleMs(30)
  await Bun.sleep(120)
  expect(syntaxClientStarted()).toBe(true)
  expect(await releaseSyntaxClient()).toBe(false)
  release()
  await until(() => !syntaxClientStarted())

  // An external destroy (tests, shutdown) also clears the singleton.
  setSyntaxIdleMs(0)
  const external = syntaxClient()
  await external.destroy()
  expect(syntaxClientStarted()).toBe(false)
  expect((await markdownHighlighter.highlightOnce("# y", "markdown")).error).toBeUndefined()
})

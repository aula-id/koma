/**
 * Test-only: screen reads wait for the renderer to finish the frame it is writing.
 *
 * `captureCharFrame` takes a lease on the native output buffer, and a frame that is
 * still being written holds it: the read throws `OutputBusy`. That frame is finished by
 * the renderer loop on this same thread, so sleeping in a synchronous read can never
 * free it. Instead every awaited step (`renderOnce`, `waitForVisualIdle`, `flush`) ends
 * by letting an in-flight frame finish, and `settledFrame` does the same before a read.
 * The synchronous read keeps a short bounded retry as a last resort, and its final
 * error names the scheduler so a real hang is not mistaken for a busy buffer.
 */
import { mock } from "bun:test"
import * as real from "@opentui/react/test-utils"

const realTestRender = real.testRender

export const RETRYING = Symbol.for("koma.test.retryingCapture")

type Scheduler = { isRunning: boolean; isRendering: boolean; hasScheduledRender: boolean }
type Settleable = { renderer: object }
/** The renderer's loop is private in the types; the test harness drives it the same way testing.bun.js does. */
type Loop = { getSchedulerState: () => Scheduler; loop: (once: boolean) => Promise<unknown>; isDestroyed?: boolean }

/** Let a frame that is being written finish, so the output buffer is free to read. */
export async function drainFrame(view: Settleable): Promise<void> {
  const renderer = view.renderer as unknown as Loop
  for (let pass = 0; pass < 20 && !renderer.isDestroyed && renderer.getSchedulerState().isRendering; pass++) {
    await renderer.loop(true)
  }
}

export function retrying<T>(read: () => T, state?: () => string): () => T {
  const wrapped = () => {
    for (let attempt = 0; ; attempt++) {
      try {
        return read()
      } catch (err) {
        if (attempt >= 20 || !String(err).includes("OutputBusy")) {
          if (String(err).includes("OutputBusy") && state) throw new Error(`${String(err)} (scheduler: ${state()})`)
          throw err
        }
        // Yield so the renderer loop (same thread) can finish the in-flight frame.
        // A bare synchronous spin would exhaust the retries before it advances.
        Bun.sleepSync(1)
      }
    }
  }
  return Object.assign(wrapped, { [RETRYING]: true })
}

/** Read the screen once no frame is in flight. Use it where a poll reads between awaited steps. */
export async function settledFrame(view: Settleable & { captureCharFrame: () => string }): Promise<string> {
  for (let attempt = 0; ; attempt++) {
    await drainFrame(view)
    try {
      return view.captureCharFrame()
    } catch (err) {
      if (attempt >= 50 || !String(err).includes("OutputBusy")) throw err
      await new Promise((resolve) => setTimeout(resolve, 5))
    }
  }
}

mock.module("@opentui/react/test-utils", () => ({
  ...real,
  testRender: async (...args: Parameters<typeof realTestRender>) => {
    const view = await realTestRender(...args)
    const state = () => JSON.stringify(view.renderer.getSchedulerState())
    view.captureCharFrame = retrying(view.captureCharFrame, state)
    for (const name of ["renderOnce", "waitForVisualIdle", "flush"] as const) {
      const original = view[name].bind(view) as (...a: unknown[]) => Promise<unknown>
      ;(view as unknown as Record<string, unknown>)[name] = async (...a: unknown[]) => {
        try { return await original(...a) } finally { await drainFrame(view) }
      }
    }
    return view
  },
}))

// Tests never read or write the real ~/.koma (the tips choice, the saved screens): a fresh folder per run, unless a test or the runner sets its own.
if (!process.env.KOMA_DATA_DIR && !process.env.KOMA_TEST_DATA_DIR) {
  const { mkdtempSync } = await import("node:fs")
  const { tmpdir } = await import("node:os")
  const { join } = await import("node:path")
  process.env.KOMA_TEST_DATA_DIR = mkdtempSync(join(tmpdir(), "koma-term-test-"))
}

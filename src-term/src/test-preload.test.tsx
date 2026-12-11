import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { RETRYING, retrying, settledFrame } from "../test-preload.ts"

const busy = () => new Error("ot_session_acquire_buffer_lease failed: OutputBusy")

test("every testRender screen read goes through the retry", async () => {
  const view = await testRender(<text>hello</text>, { width: 20, height: 2 })
  try {
    expect((view.captureCharFrame as unknown as Record<symbol, boolean>)[RETRYING]).toBe(true)
    await act(async () => { await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).toContain("hello")
  } finally {
    await act(async () => { await view.dispose() })
  }
})

test("a busy buffer is read again; any other error is not", () => {
  let calls = 0
  expect(retrying(() => { if (calls++ < 3) throw busy(); return "frame" })()).toBe("frame")
  expect(calls).toBe(4)
  expect(() => retrying(() => { throw new Error("boom") })()).toThrow("boom")
  let forever = 0
  expect(() => retrying(() => { forever++; throw busy() }, () => "idle")()).toThrow("scheduler: idle")
  expect(forever).toBe(21)
})

test("a read that is busy until the frame in flight finishes is settled by awaiting it, not by sleeping", async () => {
  // The buffer stays leased until the renderer loop (on this thread) runs once more.
  let rendering = true
  let loops = 0
  const view = {
    renderer: {
      getSchedulerState: () => ({ isRunning: true, isRendering: rendering, hasScheduledRender: false }),
      loop: async () => { loops++; await Promise.resolve(); rendering = false },
    },
    captureCharFrame: () => { if (rendering) throw busy(); return "frame" },
  }
  // The synchronous retry alone cannot succeed: nothing it does lets the frame finish.
  expect(() => retrying(view.captureCharFrame)()).toThrow("OutputBusy")
  expect(await settledFrame(view)).toBe("frame")
  expect(loops).toBe(1)
})

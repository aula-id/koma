import { afterEach, expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { recordWarning, resetRuntimeWarnings, useWarningToasts } from "./runtime-warnings.ts"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
afterEach(() => resetRuntimeWarnings())

function Probe({ texts }: { texts: string[] }) {
  useWarningToasts((text) => { texts.push(text) })
  return <text>probe</text>
}

test("the first sighting of a warning raises one toast text; repeats raise none", async () => {
  const texts: string[] = []
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Probe texts={texts} />, { width: 40, height: 4 }) })
  recordWarning("MaxListenersExceededWarning", "11 resize listeners")
  recordWarning("MaxListenersExceededWarning", "11 resize listeners")
  expect(texts).toEqual(["Runtime warning: 11 resize listeners"])
  await act(async () => { await view.dispose() })
  recordWarning("W", "after unmount")
  expect(texts.length).toBe(1)
})

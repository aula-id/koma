import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act } from "react"
import { RoomScreen } from "./room.tsx"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
// No preset chosen yet: the room opens no daemon, so these renders touch nothing outside the test.
const entry = { preset: null, legacy: false, cards: [] }

async function mount(width: number, height: number, onLeave: () => void) {
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<RoomScreen id="size-test" theme={theme} onLeave={onLeave} entry={entry} />, { width, height }) })
  const settle = async () => { await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() }) }
  await settle()
  return { view, settle, frame: () => view.captureCharFrame(), close: () => act(async () => { await view.dispose() }) }
}

test("/ultra under 110 columns shows only the size screen, and Esc goes back to the coding agent", async () => {
  let left = 0
  const r = await mount(109, 40, () => { left += 1 })
  const text = r.frame()
  expect(text).toContain("/ultra needs a terminal at least 110 columns wide and 24 rows tall.")
  expect(text).toContain("This one is 109x40.")
  expect(text).toContain("press Esc to go back to the coding agent")
  expect(text).not.toContain("pick a preset")
  await act(async () => { r.view.mockInput.pressEscape() })
  await r.settle()
  await act(async () => { await Bun.sleep(30) })
  await r.close()
  expect(left).toBe(1)
})

test("/ultra under 24 rows shows the size screen too", async () => {
  const r = await mount(140, 23, () => {})
  const text = r.frame()
  await r.close()
  expect(text).toContain("This one is 140x23.")
})

test("/ultra at 110 columns opens normally", async () => {
  const r = await mount(110, 30, () => {})
  const text = r.frame()
  await r.close()
  expect(text).not.toContain("/ultra needs a terminal")
})

test("after /clear the picker has no current preset, so the same one can be picked, and Esc goes back to the coding agent", async () => {
  let left = 0
  const r = await mount(120, 40, () => { left += 1 })
  const text = r.frame()
  expect(text).toContain("Ultra · pick a preset")
  expect(text).not.toContain("(current)")
  expect(text).not.toContain("Already on")
  await act(async () => { r.view.mockInput.pressEscape() })
  await r.settle()
  await r.close()
  expect(left).toBe(1)
})

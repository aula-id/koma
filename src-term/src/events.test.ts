import { expect, test } from "bun:test"
import { EventDispatcher } from "./events.ts"

test("dispatcher does not retain payloads", () => {
  const dispatcher = new EventDispatcher()
  const big = { sessions: [{ messages: ["x".repeat(1000)] }] }
  const seen: unknown[] = []
  dispatcher.on("Snapshot", (payload) => { seen.push(payload) })
  dispatcher.dispatch({ Snapshot: big })
  expect(seen).toEqual([big])
  expect("latest" in dispatcher).toBe(false)
  for (const value of Object.values(dispatcher)) expect(value).not.toBe(big)
})

test("keyed replies are still stored", () => {
  const dispatcher = new EventDispatcher()
  dispatcher.dispatch({ ModelList: { provider: "p" } })
  dispatcher.dispatch({ McpStatus: { a: 1 } })
  dispatcher.dispatch({ ExtensionOpResult: { id: "op" } })
  expect(dispatcher.catalogues.get("p")).toEqual({ provider: "p" } as any)
  expect((dispatcher.values as any).McpStatus).toEqual({ a: 1 })
  expect(dispatcher.operations.get("op")).toEqual({ id: "op" } as any)
})

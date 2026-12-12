import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle, ScrollBoxRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { HistoryPane } from "./chat.tsx"
import { CHAT_MOUNT_ROWS, CHAT_TAIL_ROWS } from "./history.ts"
import { fold } from "./protocol.ts"
import { themeFor } from "./theme.ts"
import { settledFrame } from "../test-preload.ts"

const turnBoxes = (box: ScrollBoxRenderable) => box.getChildren()[0].getChildren().filter((n) => String(n.id).startsWith("turn-"))
/** Mounted row boxes: one per user band (`user-`) or assistant card (`row-`). */
const rowBoxes = (box: ScrollBoxRenderable) =>
  turnBoxes(box).flatMap((turn) => turn.getChildren().filter((n) => /^(user|row)-/.test(String(n.id))))

/** Read the test screen once the frame in flight has finished (see test-preload.ts). */
const frame = (view: Parameters<typeof settledFrame>[0]): Promise<string> => settledFrame(view)

/**
 * Appends, pages back, returns to the tail and rewinds. `cycles` rounds of it; with `measure`, the memory
 * slope across the rounds is asserted too. Structural reads wait for the rows to be mounted, never read
 * the instant the renderer goes quiet.
 */
async function soakRun(cycles: number, measure: boolean) {
  let snap = fold(null, { Snapshot: { sessions: [{ id: "s", messages: [{ role: "system", content: "sys" }] }], global: {} } })!
  let turn = 0
  const append = (turns: number) => {
    for (let i = 0; i < turns; i++, turn++) {
      const from_index = snap.sessions[0]!.messages.length
      const messages = [
        { role: "user", content: `Prompt ${turn}` },
        { role: "assistant", content: `Reply ${turn}\n` + "Some content to wrap. ".repeat(10) },
      ]
      snap = fold(snap, { Delta: { SessionProgress: { session_id: "s", from_index, messages, streaming: null, stream_reasoning: "", tokens_in: turn, tokens_out: turn, tokens_cached: 0, cost: 0 } } })!
    }
  }
  let updateSession: (next: (typeof snap.sessions)[0]) => void = () => {}
  function Screen() {
    const [shown, setShown] = useState(snap.sessions[0]!)
    updateSession = setShown
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <HistoryPane session={shown} theme={themeFor("dark")} syntaxStyle={style} />
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async () => { await act(async () => { await view.waitForVisualIdle() }) }
  const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
  const turns = turnBoxes
  const shows = async (text: string) => {
    for (let i = 0; i < 100 && !(await frame(view)).includes(text); i++) {
      await act(async () => { await Bun.sleep(10); await view.waitForVisualIdle() })
    }
    return await frame(view)
  }
  let box: ScrollBoxRenderable
  const toTail = async () => {
    for (let i = 0; i < 12 && !(await frame(view)).includes(`Prompt ${turn - 1}`); i++) {
      await act(async () => {
        box.scrollTo(box.scrollHeight)
        await view.mockMouse.scroll(box.x + 2, Math.max(box.y + 2, box.y + box.height - 3), "down")
      })
      await idle()
    }
  }
  try {
    await idle()
    box = find(view.renderer.root)!
    const rss: number[] = []
    for (let cycle = 0; cycle < cycles; cycle++) {
      for (let batch = 0; batch < 10; batch++) {
        append(20)
        await act(async () => { updateSession(snap.sessions[0]!) })
      }
      await idle()
      expect(await shows(`Prompt ${turn - 1}`)).toContain(`Prompt ${turn - 1}`)
      await view.waitFor(() => rowBoxes(box).length > 0)
      expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_TAIL_ROWS)
      for (let page = 0; page < 4; page++) {
        await act(async () => { box.scrollTo(0) })
        await idle()
        await view.waitFor(() => rowBoxes(box).some((n) => n.y + n.height > box.viewport.y))
        const anchor = rowBoxes(box).find((n) => n.y + n.height > box.viewport.y)!
        const before = { id: anchor.id, y: anchor.y - box.viewport.y }
        await act(async () => { await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
        await idle()
        const after = rowBoxes(box).find((n) => n.id === before.id)
        expect(after && after.y - box.viewport.y).toBe(before.y)
        expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
      }
      await toTail()
      expect(await shows(`Prompt ${turn - 1}`)).toContain(`Prompt ${turn - 1}`)
      if (measure) {
        Bun.gc(true)
        rss.push(process.memoryUsage().rss)
      }
    }
    // ubuntu-latest measured 4.14 MiB per cycle after GC. 8 MiB still flags a real leak.
    // The low point of each 3-cycle window drops one-off allocator spikes under a loaded runner.
    if (measure) {
      const low = (at: number) => Math.min(...rss.slice(at, at + 3))
      expect((low(7) - low(3)) / 4).toBeLessThan(8 * 1024 * 1024)
      expect(Math.max(...rss) - rss[0]!).toBeLessThan(200 * 1024 * 1024)
    }

    const kept = snap.sessions[0]!.messages.slice(0, 1 + 2 * 150)
    snap = fold(snap, { Snapshot: { sessions: [{ id: "s", messages: structuredClone(kept) }], global: {} } })!
    expect(snap.sessions[0]!.history_rev).toBe(1)
    await act(async () => { updateSession(snap.sessions[0]!) })
    await idle()
    const ids = turns(box).map((n) => Number(String(n.id).slice("turn-".length)))
    expect(Math.max(...ids)).toBeLessThan(kept.length)
    expect(await shows("Prompt 149")).toContain("Prompt 149")
    expect(await frame(view)).not.toContain("Reading history")
  } finally { await act(async () => { await view.dispose() }) }
}

test("progress appends, paging, and rewind keep mounts and anchors bounded", () => soakRun(3, false), 60_000)

// The memory slope needs ten rounds and a quiet allocator: it runs on Linux (or where KOMA_TERM_SOAK=1), never on the slower Windows and macOS runners.
const slope = process.platform === "linux" || process.env.KOMA_TERM_SOAK === "1" ? test : test.skip
slope("soak: ten rounds of appends, paging and rewind keep RSS bounded", () => soakRun(10, true), 120_000)

test("thousands of turns page both ways with bounded native mounts and footprint", async () => {
  const messages = Array.from({ length: 3000 }, (_, i) => [
    { role: "user", content: `Prompt ${i}` },
    { role: "assistant", content: `Reply ${i}\n` + "Some content to wrap. ".repeat(10) },
  ]).flat()
  const session = fold(null, { Snapshot: { sessions: [{ id: "s", messages }], global: {} } })!.sessions[0]
  let updateSession: (next: typeof session) => void = () => {}
  function Screen() {
    const [shown, setShown] = useState(session)
    updateSession = setShown
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <HistoryPane session={shown} theme={themeFor("dark")} syntaxStyle={style} />
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async () => { await act(async () => { await view.waitForVisualIdle() }) }
  const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
  try {
    await idle()
    const box = find(view.renderer.root)!
    const count = () => rowBoxes(box).length
    expect(count()).toBe(CHAT_TAIL_ROWS)
    Bun.gc(true)
    const baseline = process.memoryUsage().rss
    for (let i = 0; i < 8; i++) {
      await act(async () => { box.scrollTo(0); await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
      await idle()
      expect(count()).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
    }
    expect(await frame(view)).not.toContain("Prompt 2999")
    const first = box.getChildren()[0].getChildren()[0]
    await act(async () => { updateSession({ ...session, streaming: "LIVE UPDATE" }) })
    await idle()
    expect(box.getChildren()[0].getChildren()[0]).toBe(first)
    expect(await frame(view)).not.toContain("LIVE UPDATE")
    if (process.platform !== "win32") {
      await act(async () => { process.emit("SIGUSR2") })
      await idle()
      expect(count()).toBeLessThanOrEqual(CHAT_TAIL_ROWS)
    }
    for (let i = 0; i < 24; i++) {
      await act(async () => { box.scrollTo(box.scrollHeight); await view.mockMouse.scroll(box.x + 2, box.y + 2, "down") })
      await idle()
      expect(count()).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
    }
    expect(await frame(view)).toContain("LIVE UPDATE")
    Bun.gc(true)
    expect(process.memoryUsage().rss - baseline).toBeLessThan(160 * 1024 * 1024)
  } finally { await act(async () => { await view.dispose() }) }
}, 30_000)

test("a reduced window stays on the tail when the reader reaches the bottom", async () => {
  const messages = Array.from({ length: 200 }, (_, i) => [
    { role: "user", content: `Prompt ${i}` },
    { role: "assistant", content: `Reply ${i}\n` + "word ".repeat(30) },
  ]).flat()
  const session = fold(null, { Snapshot: { sessions: [{ id: "s", messages }], global: {} } })!.sessions[0]
  let updateSession: (next: typeof session) => void = () => {}
  function Screen() {
    const [shown, setShown] = useState(session)
    updateSession = setShown
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <HistoryPane session={shown} theme={themeFor("dark")} syntaxStyle={style} />
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async () => { await act(async () => { await view.waitForVisualIdle() }) }
  const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
  try {
    await idle()
    const box = find(view.renderer.root)!
    if (process.platform !== "win32") {
      await act(async () => { process.emit("SIGUSR2") })
      await idle()
    }
    await act(async () => { updateSession({ ...session }) })
    await idle()
    await act(async () => { box.scrollTo(0); await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
    await idle()
    expect(await frame(view)).not.toContain("Prompt 199")
    for (let i = 0; i < 16; i++) {
      await act(async () => { box.scrollTo(box.scrollHeight); await view.mockMouse.scroll(box.x + 2, box.y + box.height - 3, "down") })
      await idle()
    }
    const tail = await frame(view)
    expect(tail).toContain("Prompt 199")
    expect(tail).not.toContain("Prompt 0\n")
  } finally { await act(async () => { await view.dispose() }) }
}, 30_000)

test("one turn of 400 rows pages inside the turn with a stable anchor, slot and sticky prompt", async () => {
  const messages = [
    { role: "user", content: "The only prompt" },
    ...Array.from({ length: 400 }, (_, i) => ({ role: "assistant", content: `Step ${i}\n` + "Some content to wrap. ".repeat(6) })),
  ]
  let snap = fold(null, { Snapshot: { sessions: [{ id: "s", messages }], global: {} } })!
  const appendStep = async (step: number) => {
    const from_index = snap.sessions[0]!.messages.length
    snap = fold(snap, { Delta: { SessionProgress: { session_id: "s", from_index, messages: [{ role: "assistant", content: `Step ${step}\nfresh` }], streaming: null, stream_reasoning: "", tokens_in: step, tokens_out: step, tokens_cached: 0, cost: 0 } } })!
    await act(async () => { updateSession(snap.sessions[0]!) })
  }
  let updateSession: (next: (typeof snap.sessions)[0]) => void = () => {}
  function Screen() {
    const [shown, setShown] = useState(snap.sessions[0]!)
    updateSession = setShown
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <HistoryPane session={shown} theme={themeFor("dark")} syntaxStyle={style} />
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async () => { await act(async () => { await view.waitForVisualIdle() }) }
  const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
  const shows = async (text: string) => {
    for (let i = 0; i < 100 && !(await frame(view)).includes(text); i++) {
      await act(async () => { await Bun.sleep(10); await view.waitForVisualIdle() })
    }
    return await frame(view)
  }
  try {
    await idle()
    const box = find(view.renderer.root)!
    // The tail starts inside the turn: only the newest rows mount, under the prompt's turn id.
    expect(rowBoxes(box).length).toBe(CHAT_TAIL_ROWS)
    expect(turnBoxes(box).map((n) => n.id)).toEqual(["turn-0"])
    expect(rowBoxes(box).some((n) => String(n.id).startsWith("user-"))).toBe(false)
    expect(await shows("Step 399")).toContain("Step 399")
    // The sticky band names the prompt that is not mounted.
    expect(await shows("The only prompt")).toContain("The only prompt")

    const turnBox = turnBoxes(box)[0]
    let pages = 0
    for (; pages < 40 && !rowBoxes(box).some((n) => n.id === "user-0"); pages++) {
      await act(async () => { box.scrollTo(0) })
      await idle()
      const anchor = rowBoxes(box).find((n) => n.y + n.height > box.viewport.y)!
      const before = { id: anchor.id, y: anchor.y - box.viewport.y }
      await act(async () => { await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
      await idle()
      const after = rowBoxes(box).find((n) => n.id === before.id)
      expect(after && after.y - box.viewport.y).toBe(before.y)
      expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
      // Paging inside the turn updates the same native box in place.
      expect(turnBoxes(box)).toHaveLength(1)
      expect(turnBoxes(box)[0]).toBe(turnBox)
      expect(await shows("The only prompt")).toContain("The only prompt")
    }
    // 400 rows at one page per scroll: the window reached the prompt and still holds the same box.
    expect(pages).toBeGreaterThan(5)
    expect(rowBoxes(box).some((n) => n.id === "user-0")).toBe(true)
    expect(await frame(view)).not.toContain("Step 399")

    // A row that lands while reading far back does not move the reader.
    const reading = rowBoxes(box).find((n) => n.y + n.height > box.viewport.y)!
    const readingY = reading.y - box.viewport.y
    await appendStep(400)
    await idle()
    expect(rowBoxes(box).find((n) => n.id === reading.id)!.y - box.viewport.y).toBe(readingY)
    expect(await frame(view)).not.toContain("Step 400")

    // Back to the latest rows: the tail window returns.
    for (let i = 0; i < 40 && !(await frame(view)).includes("Step 400"); i++) {
      await act(async () => { box.scrollTo(box.scrollHeight); await view.mockMouse.scroll(box.x + 2, box.y + box.height - 3, "down") })
      await idle()
      expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
    }
    await act(async () => { box.scrollTo(box.scrollHeight); await view.mockMouse.scroll(box.x + 2, box.y + box.height - 3, "down") })
    await idle()
    expect(await shows("Step 400")).toContain("Step 400")
    expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_TAIL_ROWS)
    expect(turnBoxes(box)[0]).toBe(turnBox)
    expect(rowBoxes(box).some((n) => n.id === "user-0")).toBe(false)

    // Reaching the bottom re-engages Latest: new rows show without scrolling and the
    // window stays the tail, still in the same turn box.
    for (let step = 401; step <= 410; step++) await appendStep(step)
    await idle()
    expect(await shows("Step 410")).toContain("Step 410")
    const bottom = box.scrollHeight - box.scrollTop - (box.viewport?.height ?? box.height)
    expect(bottom).toBeLessThan(2)
    expect(rowBoxes(box).length).toBeLessThanOrEqual(CHAT_TAIL_ROWS)
    expect(rowBoxes(box).some((n) => n.id === `row-${snap.sessions[0]!.messages.length - 1}`)).toBe(true)
    expect(turnBoxes(box)[0]).toBe(turnBox)
  } finally { await act(async () => { await view.dispose() }) }
}, 60_000)

test("a page back over a row heavier than the whole byte budget keeps the anchor row in place", async () => {
  const huge = JSON.stringify({ path: "big.txt", content: "x".repeat(1_200_000) })
  const messages = [
    { role: "user", content: "Write the big file" },
    { role: "assistant", content: "Writing it.", tool_calls: [{ id: "c1", type: "function", function: { name: "write_file", arguments: huge } }] },
    { role: "tool", content: "ok", tool_call_id: "c1" },
    ...Array.from({ length: 40 }, (_, i) => ({ role: "assistant", content: `After ${i}\n` + "y".repeat(20_000) })),
  ]
  const session = fold(null, { Snapshot: { sessions: [{ id: "s", messages }], global: {} } })!.sessions[0]
  function Screen() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <HistoryPane session={session} theme={themeFor("dark")} syntaxStyle={style} />
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async () => { await act(async () => { await view.waitForVisualIdle() }) }
  const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
  try {
    await idle()
    const box = find(view.renderer.root)!
    expect(rowBoxes(box).some((n) => n.id === "row-1")).toBe(false)
    for (let page = 0; page < 40 && !rowBoxes(box).some((n) => n.id === "row-1"); page++) {
      await act(async () => { box.scrollTo(0) })
      await idle()
      const anchor = rowBoxes(box).find((n) => n.y + n.height > box.viewport.y)!
      const before = { id: anchor.id, y: anchor.y - box.viewport.y }
      await act(async () => { await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
      await idle()
      const after = rowBoxes(box).find((n) => n.id === before.id)
      expect(after && after.y - box.viewport.y).toBe(before.y)
    }
    // The heavy row mounted, and the row it pushed in front of is still there.
    expect(rowBoxes(box).some((n) => n.id === "row-1")).toBe(true)
    expect(rowBoxes(box).length).toBeGreaterThan(1)
  } finally { await act(async () => { await view.dispose() }) }
}, 60_000)

import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { BoxRenderable, CodeRenderable, ScrollBoxRenderable, SyntaxStyle, type Renderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat, EMPTY_SESSION_HINT, EMPTY_SESSION_TITLE, MarkdownBody, PAYLOAD_CHARS, fitHint, payloadBody, pruneCards, typedText } from "./chat.tsx"
import { fold, type ChatMessage, type Snapshot } from "./protocol.ts"
import { syntaxStyles } from "./syntax.ts"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")

function snapOf(messages: ChatMessage[], session: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", cwd: "/work/app", messages, resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [] },
  } })!
}

function turns(count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, i): ChatMessage[] => [
    { role: "user", content: `question number ${i}` },
    { role: "assistant", content: `answer ${i}\n\nparagraph ${i} with some words` },
  ]).flat()
}

const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)

async function mount(initial: Snapshot, width = 80, height = 18) {
  let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const [snap, set] = useState(initial)
    setSnap = (update) => set(update)
    const handlers = useMemo(() => ({ send: () => {}, sendTracked: () => Promise.resolve("ack") }), [])
    return <Chat snap={snap} theme={theme} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
  }
  const view = await testRender(<Harness />, { width, height })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async (passes = 3) => {
    for (let i = 0; i < passes; i++) { await wait(30); await act(async () => { await view.waitForVisualIdle() }) }
  }
  await settle()
  // The sticky prompt band is measured on a 150 ms timer: let it land before reading rows.
  await wait(200)
  await settle()
  const frame = () => view.captureCharFrame()
  const rowOf = (text: string) => frame().split("\n").findIndex((line) => line.includes(text))
  const click = async (text: string) => {
    const lines = frame().split("\n")
    const y = lines.findIndex((line) => line.includes(text))
    expect(y).toBeGreaterThanOrEqual(0)
    await act(async () => { await view.mockMouse.click(lines[y]!.indexOf(text) + 1, y) })
    await settle()
  }
  const update = async (fn: (snap: Snapshot) => Snapshot) => { await act(async () => { setSnap(fn) }); await settle() }
  const done = async () => { await act(async () => { await view.dispose() }) }
  const until = async (ok: () => boolean) => { for (let i = 0; i < 20 && !ok(); i++) await settle() }
  return { view, frame, rowOf, click, update, settle, until, done, box: () => find(view.renderer.root)! }
}

const withSession = (patch: Record<string, unknown>) => (snap: Snapshot): Snapshot => ({ ...snap, sessions: [{ ...snap.sessions[0]!, ...patch } as any] })

// chat-composer-06
test("the user's own message is shown as typed, not as Markdown", async () => {
  const typed = "fix __init__.py and my_var_name\n# heading stays\n1) keep\n  indented third"
  const m = await mount(snapOf([{ role: "user", content: typed }, { role: "assistant", content: "ok" }]))
  try {
    const frame = m.frame()
    expect(frame).toContain("fix __init__.py and my_var_name")
    expect(frame).toContain("# heading stays")
    expect(frame).toContain("1) keep")
    expect(frame).toContain("  indented third")
  } finally { await m.done() }
})

test("typedText drops surrounding blank lines and keeps indentation", () => {
  expect(typedText("\n\n  a\n b  \n\n")).toBe("  a\n b")
  expect(typedText("__init__.py")).toBe("__init__.py")
})

// chat-composer-11
const buildCall = { id: "c1", type: "function", function: { name: "bash", arguments: JSON.stringify({ command: "cargo build" }) } }

test("a tool card opened while it runs stays open after the step is committed", async () => {
  const m = await mount(snapOf([{ role: "user", content: "go" }], { working: true, waiting: true, pending_tool_calls: [buildCall] }))
  try {
    expect(m.frame()).toContain("bash  cargo build")
    expect(m.frame()).not.toContain("payload")
    await m.click("bash  cargo build")
    expect(m.frame()).toContain("▾")
    expect(m.frame()).toContain("payload")
    await m.update(withSession({
      working: false,
      waiting: false,
      pending_tool_calls: [],
      messages: [
        { role: "user", content: "go" },
        { role: "assistant", content: "", tool_calls: [buildCall] },
        { role: "tool", content: "built fine", tool_call_id: "c1" },
      ],
      total: 3,
    }))
    const frame = m.frame()
    expect(frame.split("\n").find((line) => line.includes("✓ bash  cargo build"))).toContain("▾")
    expect(frame).toContain("payload")
  } finally { await m.done() }
})

test("an opened card that leaves the window is forgotten, and opens closed when it comes back", async () => {
  const withCall = [
    { role: "user", content: "go" },
    { role: "assistant", content: "", tool_calls: [buildCall] },
    { role: "tool", content: "built fine", tool_call_id: "c1" },
  ] as ChatMessage[]
  const m = await mount(snapOf(withCall))
  try {
    await m.click("bash  cargo build")
    expect(m.frame()).toContain("bash  cargo build ")
    expect(m.frame()).toContain("payload")
    await m.update(withSession({ messages: [{ role: "user", content: "other" }, { role: "assistant", content: "elsewhere" }], base: 3, total: 5 }))
    expect(m.frame()).not.toContain("cargo build")
    await m.update(withSession({ messages: withCall, base: 0, total: 3 }))
    const header = m.frame().split("\n").find((line) => line.includes("bash  cargo build"))
    expect(header).toContain("▸")
    expect(m.frame()).not.toContain("payload")
  } finally { await m.done() }
})

// Live reasoning opens by default only while it streams: that default is not the reader's
// choice, so the committed block collapses (progressive disclosure, as in legacy). A block
// the reader toggled open keeps that state.
const thinking = (open: boolean) => async () => {
  const m = await mount(snapOf([{ role: "user", content: "go" }], { working: true, waiting: true, stream_reasoning: "weighing the options" }))
  try {
    expect(m.frame()).toContain("▾ reasoning")
    expect(m.frame()).toContain("weighing the options")
    if (open) {
      await m.click("reasoning")
      expect(m.frame()).toContain("▸ reasoning")
      await m.click("reasoning")
      expect(m.frame()).toContain("▾ reasoning")
    }
    await m.update(withSession({
      working: false,
      waiting: false,
      stream_reasoning: "",
      messages: [{ role: "user", content: "go" }, { role: "assistant", content: "picked one", reasoning: "weighing the options" }],
      total: 2,
    }))
    await m.until(() => m.frame().includes("picked one") && m.frame().includes(open ? "▾ reasoning" : "▸ reasoning") && (!open || m.frame().includes("weighing the options")))
    expect(m.frame()).toContain("picked one")
    expect(m.frame()).toContain(open ? "▾ reasoning" : "▸ reasoning")
    if (open) expect(m.frame()).toContain("weighing the options")
    else expect(m.frame()).not.toContain("weighing the options")
  } finally { await m.done() }
}
test("live reasoning the reader did not touch collapses when committed", thinking(false))
test("reasoning the reader toggled open stays open when committed", thinking(true))

test("pruneCards keeps only ids of mounted cards", () => {
  const open = new Map<string, boolean>([["t:a", true], ["t:b", true], ["t:p", true], ["r:4", true], ["r:9", true], ["r:1", true], ["x", true]])
  pruneCards(open, new Set(["a"]), [{ id: "p", type: "function", function: { name: "bash", arguments: "{}" } }], 2, 6)
  expect([...open.keys()].sort()).toEqual(["r:4", "t:a", "t:p"])
})

// chat-composer-10
const longWrite = { id: "w1", type: "function", function: { name: "write_file", arguments: JSON.stringify({
  path: "src/very/long/path/to/some/deeply/nested/module/file.rs",
  content: Array.from({ length: 30 }, (_, i) => `fn line_${i}() { return ${i}; }`).join("\n"),
}) } }

for (const [width, height] of [[80, 18], [50, 24]] as const) {
  test(`expanding a tool card at the bottom keeps its header on screen / ${width}x${height}`, async () => {
    const m = await mount(snapOf([
      ...turns(6),
      { role: "user", content: "do it" },
      { role: "assistant", content: "", tool_calls: [longWrite] },
      { role: "tool", content: "wrote 30 lines", tool_call_id: "w1" },
    ]), width, height)
    try {
      const before = m.frame().split("\n")
      const y = before.findIndex((line) => line.includes("write_file"))
      expect(y).toBeGreaterThan(0)
      // The hint is one row: at 50 columns the path loses its head, with an ellipsis.
      if (width === 50) expect(before[y]).toMatch(/ …\S*\/module\/file\.rs ▸/)
      expect(before[y]).toContain("▸")
      expect(before[y + 1]).not.toContain("nested")
      await m.click("write_file")
      const after = m.frame().split("\n")
      const header = after.findIndex((line) => line.includes("write_file"))
      expect(header).toBe(y)
      expect(after[header]).toContain("▾")
      expect(m.frame()).toContain("Latest")
      // And it closes again from the same place.
      await m.click("write_file")
      expect(m.frame().split("\n")[header]).toContain("▸")
      await m.click("write_file")
      // Pretty-printed payload below it: one key per line, not one wrapped JSON paragraph.
      const box = m.box()
      for (let i = 0; i < 4; i++) await act(async () => { await m.view.mockMouse.scroll(box.x + 4, box.y + 2, "down") })
      await m.settle()
      expect(m.frame()).toContain("\"path\": ")
      expect(m.frame()).not.toContain("{\"path\"")
    } finally { await m.done() }
  })
}

test("payloadBody pretty-prints and caps by characters", () => {
  expect(payloadBody(JSON.stringify({ a: 1 }))).toBe("{\n  \"a\": 1\n}")
  const big = payloadBody(JSON.stringify({ content: "x".repeat(5000) }))
  expect(big.length).toBeLessThanOrEqual(PAYLOAD_CHARS + 1)
  expect(big.endsWith("…")).toBe(true)
})

test("fitHint cuts paths at the head and text at the tail", () => {
  expect(fitHint("short", 10, true)).toBe("short")
  expect(fitHint("src/a/b/file.rs", 10, true)).toBe("…b/file.rs")
  expect(fitHint("cargo test --all", 10, false)).toBe("cargo tes…")
  expect(fitHint("anything", 2, false)).toBe("")
})

// chat-composer-12
function Body({ content, streaming }: { content: string; streaming: boolean }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles(syntaxStyles(theme), renderer.nativeScene), [renderer])
  return <box flexDirection="column" backgroundColor={theme.bg}><MarkdownBody content={content} fg={theme.fg} syntaxStyle={style} streaming={streaming} /></box>
}

for (const [width, height] of [[50, 24], [160, 45]] as const) {
  test(`settling a reply does not move the rows below a code block / ${width}x${height}`, async () => {
    const content = "Intro line.\n\n```ts\nconst x: number = 1\nconst y = x + 1\n```\n\nDone."
    let flip: (value: boolean) => void = () => {}
    function Toggle() {
      const [streaming, set] = useState(true)
      flip = set
      return <Body content={content} streaming={streaming} />
    }
    const view = await testRender(<Toggle />, { width, height })
    const idle = async () => {
      for (let i = 0; i < 3; i++) {
        await act(async () => { await new Promise((resolve) => setTimeout(resolve, 30)); await view.waitForVisualIdle() })
      }
      await act(async () => {
        const wait = async (node: Renderable): Promise<void> => {
          if (node instanceof CodeRenderable) await node.highlightingDone
          await Promise.all(node.getChildren().map(wait))
        }
        await wait(view.renderer.root)
        await view.waitForVisualIdle()
      })
    }
    try {
      await idle()
      const rows = (frame: string) => frame.split("\n")
      const streamed = rows(view.captureCharFrame())
      const doneAt = streamed.findIndex((line) => line.includes("Done."))
      const codeAt = streamed.findIndex((line) => line.includes("const x"))
      await act(async () => { flip(false) })
      await idle()
      const settled = rows(view.captureCharFrame())
      expect(settled.some((line) => line.includes("┌"))).toBe(true)
      expect(settled.findIndex((line) => line.includes("Done."))).toBe(doneAt)
      expect(settled.findIndex((line) => line.includes("const x"))).toBe(codeAt)
      expect(settled[codeAt]!.indexOf("const x")).toBe(streamed[codeAt]!.indexOf("const x"))
    } finally { await act(async () => { await view.dispose() }) }
  })
}

// x-09
test("a brand-new session shows how to start", async () => {
  const m = await mount(snapOf([]))
  try {
    expect(m.frame()).toContain(`${EMPTY_SESSION_TITLE} in /work/app`)
    expect(m.frame()).toContain("/help")
    expect(EMPTY_SESSION_HINT).toContain("/help")
    await m.update(withSession({ messages: [{ role: "user", content: "hello" }], total: 1, working: true, waiting: true }))
    expect(m.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await m.done() }
})

test("a new session that holds only the system prompt shows how to start", async () => {
  const system: ChatMessage[] = [{ role: "system", content: "You are a coding agent." }]
  const plain = await mount(snapOf(system))
  try {
    expect(plain.frame()).toContain(EMPTY_SESSION_TITLE)
  } finally { await plain.done() }
  const windowed = await mount(snapOf(system, { history_epoch: 1, messages_base: 0, messages_total: 1 }))
  try {
    expect(windowed.frame()).toContain(EMPTY_SESSION_TITLE)
    await windowed.update(withSession({ messages: [...system, { role: "user", content: "hello" }], total: 2, working: true, waiting: true }))
    expect(windowed.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await windowed.done() }
  // Only the system prompt is loaded, but the daemon holds more: a detached window, not a new session.
  const detached = await mount(snapOf(system, { history_epoch: 1, messages_base: 0, messages_total: 9 }))
  try {
    expect(detached.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await detached.done() }
  // A later page with no turns loaded yet is paging, not empty.
  const paging = await mount(snapOf(system, { history_epoch: 1, messages_base: 6, messages_total: 7 }))
  try {
    expect(paging.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await paging.done() }
})

test("the empty-session block does not show while the window is detached or paging", async () => {
  // Detached: the loaded range is empty and the daemon holds twelve messages.
  const m = await mount(snapOf([], { history_epoch: 1, messages_base: 0, messages_total: 12 }))
  try {
    expect(m.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await m.done() }
  // Trimmed or paging: nothing loaded, but the history is not empty.
  const later = await mount(snapOf([], { history_epoch: 1, messages_base: 8, messages_total: 8 }))
  try {
    expect(later.frame()).not.toContain(EMPTY_SESSION_TITLE)
  } finally { await later.done() }
})

test("a streaming fence keeps one in-place code widget and gets no frame box", async () => {
  let push: (text: string) => void = () => {}
  function Live() {
    const [content, set] = useState("Intro.\n\n```ts\nconst a = 1\n")
    push = set
    return <Body content={content} streaming />
  }
  const view = await testRender(<Live />, { width: 60, height: 20 })
  const idle = async () => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, 150)); await view.waitForVisualIdle() }) }
  const fences = () => {
    const out: Renderable[] = []
    const walk = (node: Renderable) => {
      if (node instanceof CodeRenderable && node.filetype !== "markdown") out.push(node)
      node.getChildren().forEach((child) => walk(child as Renderable))
    }
    walk(view.renderer.root)
    return out
  }
  try {
    await idle()
    const first = fences()
    expect(first.length).toBe(1)
    for (const more of ["const b = 2\n", "const c = 3\n"]) {
      await act(async () => { push(`Intro.\n\n\`\`\`ts\nconst a = 1\n${more}`) })
      await idle()
      expect(fences()).toEqual(first)
      // Straight under the markdown body: no frame box around the live fence.
      expect(first[0]!.parent).not.toBeInstanceOf(BoxRenderable)
    }
    expect(view.captureCharFrame()).toContain("  const")
  } finally { await act(async () => { await view.dispose() }) }
})

// Streaming reasoning is capped: a dim "…" row when older text is hidden, then the 4 newest
// wrapped lines. Finished reasoning is collapsed and expands to the full text on click.
const thought = Array.from({ length: 12 }, (_, i) => `thought line ${i}`).join("\n")
test("long streaming reasoning shows an ellipsis and exactly the newest 4 lines", async () => {
  const m = await mount(snapOf([{ role: "user", content: "go" }], { working: true, waiting: true, stream_reasoning: thought }))
  try {
    const frame = m.frame()
    expect(frame).toContain("…")
    for (const i of [8, 9, 10, 11]) expect(frame).toContain(`thought line ${i}`)
    expect(frame).not.toContain("thought line 7")
    expect(frame).not.toContain("thought line 0")
  } finally { await m.done() }
})

test("long wrapped streaming reasoning counts visual lines", async () => {
  const words = Array.from({ length: 120 }, (_, i) => `w${i}`).join(" ")
  const m = await mount(snapOf([{ role: "user", content: "go" }], { working: true, waiting: true, stream_reasoning: words }))
  try {
    const rows = m.frame().split("\n").filter((l) => /w\d+/.test(l))
    expect(rows.length).toBe(4)
    expect(m.frame()).toContain("…")
    expect(m.frame()).toContain("w119")
    expect(m.frame()).not.toContain("w0 ")
  } finally { await m.done() }
})

test("short streaming reasoning shows no ellipsis", async () => {
  const m = await mount(snapOf([{ role: "user", content: "go" }], { working: true, waiting: true, stream_reasoning: "one\ntwo\nthree" }))
  try {
    expect(m.frame()).not.toContain("…")
    for (const w of ["one", "two", "three"]) expect(m.frame()).toContain(w)
  } finally { await m.done() }
})

test("finished reasoning is collapsed and expands to the full text on click", async () => {
  const m = await mount(snapOf([{ role: "user", content: "go" }, { role: "assistant", content: "done", reasoning: thought }]), 80, 40)
  try {
    expect(m.frame()).toContain("▸ reasoning")
    expect(m.frame()).not.toContain("thought line 0")
    await m.click("reasoning")
    expect(m.frame()).toContain("thought line 0")
    expect(m.frame()).toContain("thought line 11")
    await m.click("reasoning")
    expect(m.frame()).not.toContain("thought line 0")
  } finally { await m.done() }
})

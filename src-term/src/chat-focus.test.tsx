import { expect, test } from "bun:test"
import { act, useMemo, type ReactNode } from "react"
import { SyntaxStyle, rgbToHex } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat } from "./chat.tsx"
import { Overlay } from "./modes/bits.tsx"
import { fold, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"

// The accent border marks the one box that owns the arrows and Enter.
const theme = themeFor("dark")

function snapOf(global: Record<string, unknown> = {}, session: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "Focus check", messages: [], resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

function Harness({ snap, rewind, overlay }: { snap: Snapshot; rewind?: { entries: string[]; selected: number }; overlay?: ReactNode }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  return (
    <box paddingLeft={2} paddingRight={2} flexGrow={1}>
      <Chat snap={snap} theme={theme} syntaxStyle={style} focused rewind={rewind ?? null} overlay={overlay ?? null} send={() => {}} sendTracked={async () => "ack"} onFlushError={() => {}} />
    </box>
  )
}

async function borders(node: ReactNode) {
  const view = await testRender(node, { width: 80, height: 24 })
  try {
    for (let pass = 0; pass < 3; pass++) await act(async () => { await view.renderOnce(); await view.waitForVisualIdle() })
    const lines = view.captureSpans().lines
    // Each box's top-left corner, with the row text, so a test can name the box by its title.
    return lines.flatMap((line) => {
      const corner = line.spans.find((span) => span.text.includes("╭"))
      return corner ? [{ text: line.spans.map((span) => span.text).join(""), color: rgbToHex(corner.fg).toLowerCase() }] : []
    })
  } finally { await act(async () => { await view.dispose() }) }
}

const accent = theme.accent.toLowerCase()
const dim = theme.dim.toLowerCase()
const composerOf = (rows: { text: string; color: string }[]) => rows.find((row) => row.text.includes("Focus check"))!

test("with nothing open the composer holds the accent border", async () => {
  const rows = await borders(<Harness snap={snapOf()} />)
  expect(composerOf(rows).color).toBe(accent)
})

test("the palette leaves the accent on the composer, where typing still lands", async () => {
  const palette = [{ name: "/new", desc: "Start a new session" }, { name: "/resume", desc: "Resume a saved session" }]
  const rows = await borders(<Harness snap={snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: 0 })} />)
  expect(composerOf(rows).color).toBe(accent)
})

test("rewind takes the accent and the composer dims", async () => {
  const rows = await borders(<Harness snap={snapOf()} rewind={{ entries: ["Earlier message", "Later message"], selected: 0 }} />)
  expect(rows.find((row) => row.text.includes("edit a previous message"))!.color).toBe(accent)
  expect(composerOf(rows).color).toBe(dim)
})

test("a menu overlay takes the accent and the composer dims", async () => {
  const menu = <Overlay title="Pick a model" hint="enter select · esc close" theme={theme}><text>row</text></Overlay>
  const rows = await borders(<Harness snap={snapOf()} overlay={menu} />)
  expect(rows.find((row) => row.text.includes("Pick a model"))!.color).toBe(accent)
  expect(composerOf(rows).color).toBe(dim)
})

test("an approval dims the composer", async () => {
  const rows = await borders(<Harness snap={snapOf({}, { awaiting_approval: true, approval_tool: "bash", approval_payload: "{\"command\":\"ls\"}" })} />)
  expect(composerOf(rows).color).toBe(dim)
})

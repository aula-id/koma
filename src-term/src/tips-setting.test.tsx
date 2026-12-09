import { afterEach, beforeEach, expect, test } from "bun:test"
import { existsSync, readFileSync, rmSync } from "node:fs"
import { act, useMemo, useState } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat } from "./chat.tsx"
import { fold } from "./protocol.ts"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import type { HelloInfo } from "./room-link.ts"
import { forgetTips, isTipsCommand, setTips, tipsFile, tipsNotice, tipsOn, toggleTips } from "./tips-setting.ts"
import { withTips } from "./tips-test-helper.ts"
import { vocabFor } from "./room-vocab.ts"

const theme = themeFor("dark")
let restore = () => {}
beforeEach(() => { restore = withTips(false) })
afterEach(() => restore())

const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const hello: HelloInfo = { preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "shelf", "leave"], lineup: [member("chief", "chief"), member("coder", "coder")], lineup_total: 2 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }

type View = Awaited<ReturnType<typeof testRender>>
async function settle(view: View) { await act(async () => { await view.renderOnce(); await Bun.sleep(40); await view.renderOnce() }) }
const rows = (view: View) => view.captureCharFrame().split("\n")

function Room({ sent }: { sent: string[] }) {
  const [draft, setDraft] = useState("")
  return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={(t) => sent.push(t ?? draft)} hello={hello} ultra />
}
async function room(sent: string[] = [], size = { width: 110, height: 28 }) {
  let view!: View
  await act(async () => { view = await testRender(<Room sent={sent} />, size) })
  await settle(view)
  return view
}

test("the setting is off until /tips turns it on, and a missing file reads as off", () => {
  rmSync(tipsFile(), { force: true })
  forgetTips()
  expect(existsSync(tipsFile())).toBe(false)
  expect(tipsOn()).toBe(false)
  expect(tipsNotice(true)).toBe("Tips on")
  expect(tipsNotice(false)).toBe("Tips off")
  expect([isTipsCommand("/tips"), isTipsCommand("  /TIPS "), isTipsCommand("/tips now"), isTipsCommand("/tip")]).toEqual([true, true, false, false])
})

test("the choice is saved globally: a restart (forgetting what was read) still sees it", () => {
  expect(toggleTips()).toBe(true)
  expect(readFileSync(tipsFile(), "utf8").trim()).toBe("on")
  forgetTips()
  expect(tipsOn()).toBe(true)
  expect(toggleTips()).toBe(false)
  forgetTips()
  expect(tipsOn()).toBe(false)
  expect(readFileSync(tipsFile(), "utf8").trim()).toBe("off")
})

test("room: by default no tips row and no blank row is left; the composer stays at the bottom", async () => {
  const off = await room()
  const offRows = rows(off)
  const offKoma = offRows.findIndex((r) => r.includes("Koma |"))
  await act(async () => { await off.dispose() })
  setTips(true)
  const on = await room()
  const onRows = rows(on)
  const onKoma = onRows.findIndex((r) => r.includes("Koma |"))
  await act(async () => { await on.dispose() })
  expect(offRows.join("\n")).not.toContain("Tips:")
  expect(onRows.join("\n")).toContain("Tips:")
  // The Koma row sits right above the box with nothing between them, and the tips line is exactly one row.
  expect(offRows[offKoma + 1]).toContain("╭")
  expect(onRows[onKoma + 1]).toContain("Tips:")
  expect(onRows[onKoma + 2]).toContain("╭")
  // The header moves down one row and the box keeps its place at the bottom: the chat gains the row.
  expect(offKoma).toBe(onKoma + 1)
  const bottom = (r: string[]) => r.findLastIndex((l) => l.includes("╰"))
  expect(bottom(offRows)).toBe(bottom(onRows))
})

test("room: /tips toggles the line, says Tips on / Tips off, and sends nothing to the chief", async () => {
  const sent: string[] = []
  const view = await room(sent)
  const say = async () => {
    await act(async () => { await view.mockInput.typeText("/tips"); await Bun.sleep(30) })
    await act(async () => { await view.mockInput.pressEnter(); await Bun.sleep(40) })
    await settle(view)
    return rows(view).join("\n")
  }
  const first = await say()
  expect(first).toContain("Tips on")
  expect(tipsOn()).toBe(true)
  // The confirmation takes the tips row for a moment; then the tips line itself shows.
  await act(async () => { await Bun.sleep(4300) })
  await settle(view)
  expect(rows(view).join("\n")).toContain("Tips:")
  const second = await say()
  await act(async () => { await view.dispose() })
  expect(second).toContain("Tips off")
  expect(second).not.toContain("Tips:")
  expect(tipsOn()).toBe(false)
  expect(sent).toEqual([])
})

test("/tips is in the /ultra command list for every preset, and the shipping security room is unchanged", async () => {
  const view = await room()
  await act(async () => { await view.mockInput.typeText("/ti"); await Bun.sleep(40) })
  await settle(view)
  const text = rows(view).join("\n")
  await act(async () => { await view.dispose() })
  expect(text).toContain("/tips")
  expect(text).toContain("show or hide the tips line")
  // The vocab itself is untouched (the room adds the row); the security room never shows it.
  expect(vocabFor(null).roster.commands.some((c) => c.label === "/tips")).toBe(false)
})

function snapshot() {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", cwd: "/tmp", messages: [] }],
    global: { mode: "Chat", palette: "dark", status: "ready", input: "" },
  } })!
}
function Chatty({ sent }: { sent: unknown[] }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  return <Chat snap={snapshot()} theme={theme} syntaxStyle={style} focused send={(r: unknown) => { sent.push(r) }} sendTracked={async () => "ack"} onFlushError={() => {}} />
}
async function chat(sent: unknown[]) {
  let view!: View
  await act(async () => { view = await testRender(<Chatty sent={sent} />, { width: 100, height: 28 }) })
  await settle(view)
  return view
}

test("coding chat: by default no tips row, the header is followed straight by the composer, and /tips turns it on", async () => {
  const sent: unknown[] = []
  const view = await chat(sent)
  const off = rows(view)
  const kOff = off.findIndex((r) => r.includes("Koma"))
  expect(off.join("\n")).not.toContain("Tips:")
  expect(off[kOff + 1]).toContain("╭")
  await act(async () => { await view.mockInput.typeText("/tips"); await Bun.sleep(80) })
  await act(async () => { await view.mockInput.pressEnter(); await Bun.sleep(80) })
  await settle(view)
  const on = rows(view)
  await act(async () => { await view.dispose() })
  expect(on.join("\n")).toContain("Tips on")
  expect(on.join("\n")).toContain("Tips:")
  expect(tipsOn()).toBe(true)
  // The line was never run as a command: no Enter key reached the daemon.
  expect(JSON.stringify(sent)).not.toContain('"Enter"')
  // The box is empty again.
  expect(on.join("\n")).not.toContain("/tips")
})

test("the shipping /security room has no /tips, so its tips line stays", async () => {
  let view!: View
  await act(async () => { view = await testRender(<RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="" onDraft={() => {}} onSend={() => {}} />, { width: 110, height: 28 }) })
  await settle(view)
  const text = rows(view).join("\n")
  await act(async () => { await view.dispose() })
  expect(text).toContain("Tips:")
})

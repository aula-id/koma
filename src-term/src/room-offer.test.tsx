import { afterEach, expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { createConnection, createServer, type Server, type Socket } from "node:net"
import { mkdtempSync } from "node:fs"
import { FrameReader, encodeFrame } from "./protocol.ts"
import { RoomLink } from "./room-link.ts"
import { RoomScreen } from "./room.tsx"
import { themeFor } from "./theme.ts"

// Frames arrive from a socket, outside any act(): this file runs with React's act environment off and waits on the screen instead.
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = false
const act = async (fn: () => unknown) => { await fn() }

const theme = themeFor("dark")
type View = Awaited<ReturnType<typeof testRender>>

const hello = {
  hello: {
    kind: "ultra", preset: "ultracode", layout: "swarm", lineup_total: 2,
    commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"],
    lineup: [
      { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
      { avatar: "coder-alice", role: "coder", display: "coder-alice", alias: "AL", origin: "preset", order: 1, ink: "success" },
    ],
  },
}
const status = {
  status: {
    digest: "", timeline: "", shelf: "", trajectory: "", open: 0, verified: 0, returned: 0, reports: 0, lanes: [], events: [], now_ms: 0,
    swarm: { phase: "fan-out", counts: { total: 1, integrated: 1 }, tasks: [{ id: "t1", title: "login form", phase: "integrated", owner: "coder-alice" }], task_count: 1, integration: { branch: "ultra/ab/integration", head: "a81c0e2", ahead: 1 }, landable: true },
  },
}
const dry = (token: string) => ({
  land_dry_run: { would_land: true, target: "feat/login", target_tip: "9f8e7d6c5b4a", integration_branch: "ultra/ab/integration", integration_head: "a81c0e2d4f3b", ff_possible: true, tasks: 1, commits: 2, adds: 10, dels: 1, files: 2, tests_fresh: true, tree_clean: true, token },
})

/** A daemon that speaks the room protocol over a real socket, and records what it is sent. */
async function daemon() {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-offer-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-offer-")}/s.sock`
  const got: unknown[] = []
  let client: Socket | null = null
  const server: Server = createServer((c) => {
    client = c
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => {
      for (const f of reader.push(d)) {
        got.push(f)
        if (f === "hello") { c.write(encodeFrame(hello)); c.write(encodeFrame(status)) }
        // The daemon answers every dry run request with a report whose token it picked.
        if (f === "land_dry_run") c.write(encodeFrame(dry("dry1")))
      }
    })
    c.on("error", () => {})
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const send = (frame: unknown) => { client?.write(encodeFrame(frame)) }
  const count = (name: string) => got.filter((f) => f === name || (typeof f === "object" && f !== null && name in f)).length
  const deps = {
    open: async () => "test",
    makeLink: (onFrame: ConstructorParameters<typeof RoomLink>[0], onError: ConstructorParameters<typeof RoomLink>[1]) => {
      const link = new RoomLink(onFrame, onError)
      link.start = async () => {
        const socket = createConnection({ path: sock })
        await new Promise<void>((resolve, reject) => { socket.once("connect", () => resolve()); socket.once("error", reject) })
        link.attach(socket)
      }
      return link
    },
  }
  return { got, send, count, deps, close: () => { client?.destroy(); server.close() } }
}

const live: { view?: View; d?: Awaited<ReturnType<typeof daemon>> }[] = []
afterEach(async () => {
  for (const l of live.splice(0)) {
    if (l.view) { try { await act(async () => { await l.view!.dispose() }) } catch {} }
    l.d?.close()
  }
})

async function mount() {
  const d = await daemon()
  const entry = { preset: "ultracode", legacy: false, cards: [] }
  let view!: View
  await act(async () => { view = await testRender(<RoomScreen id="s1" theme={theme} entry={entry} onLeave={() => {}} deps={d.deps} />, { width: 120, height: 40 }) })
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = false
  live.push({ view, d })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }) }
  const until = async (check: () => boolean) => {
    const end = Date.now() + 5000
    while (!check() && Date.now() < end) await settle()
    expect(check()).toBe(true)
  }
  const shows = (text: string) => until(() => view.captureCharFrame().includes(text))
  await shows("Ask the chief anything")
  await until(() => d.count("hello") > 0)
  return { view, d, settle, until, shows, press: async (fn: () => unknown) => { await act(async () => { await fn() }); await settle() } }
}

const offer = (token: string) => ({ land_offer: { summary: "Login works and every task is merged", token } })

test("an offer asks for the dry run and shows the summary with the land card; No tells the daemon", async () => {
  const r = await mount()
  r.d.send(offer("tok1"))
  await r.until(() => r.d.count("land_dry_run") === 1)
  await r.shows("Land the work onto feat/login?")
  expect(r.view.captureCharFrame()).toContain("Login works and every task is merged")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.until(() => r.d.count("land_offer_no") === 1)
  expect(r.d.got).toContainEqual({ land_offer_no: { token: "tok1" } })
  await r.until(() => !r.view.captureCharFrame().includes("Land the work onto"))
}, 30_000)

test("y lands with the dry run's token", async () => {
  const r = await mount()
  r.d.send(offer("tok1"))
  await r.shows("Land the work onto feat/login?")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.until(() => r.d.count("land") === 1)
  expect(r.d.got).toContainEqual({ land: { token: "dry1" } })
}, 30_000)

test("the daemon taking the offer back removes the overlay", async () => {
  const r = await mount()
  r.d.send(offer("tok1"))
  await r.shows("Land the work onto feat/login?")
  r.d.send({ land_offer_closed: { token: "tok1" } })
  await r.until(() => !r.view.captureCharFrame().includes("Land the work onto"))
  expect(r.d.count("land_offer_no")).toBe(0)
}, 30_000)

test("a resend of the same offer after a reconnect keeps the overlay and asks for no second dry run", async () => {
  const r = await mount()
  r.d.send(offer("tok1"))
  await r.shows("Land the work onto feat/login?")
  r.d.send(offer("tok1"))
  await r.settle(); await r.settle()
  expect(r.d.count("land_dry_run")).toBe(1)
  expect(r.view.captureCharFrame()).toContain("Land the work onto feat/login?")
}, 30_000)

test("an offer that arrives while /tasks is open shows as a banner, and the overlay returns when /tasks closes", async () => {
  const r = await mount()
  await act(async () => { await r.view.mockInput.typeText("/tasks") })
  await r.settle()
  await r.press(() => r.view.mockInput.pressEnter())
  await r.shows("ultra · ultracode · tasks")
  r.d.send(offer("tok1"))
  await r.shows("The chief offers to land this goal: Login works and every task is merged")
  expect(r.view.captureCharFrame()).not.toContain("Land the work onto feat/login?")
  const asked = r.d.count("land_dry_run")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.shows("Land the work onto feat/login?")
  expect(r.d.count("land_dry_run")).toBeGreaterThan(asked)
  expect(r.view.captureCharFrame()).toContain("Login works and every task is merged")
}, 30_000)

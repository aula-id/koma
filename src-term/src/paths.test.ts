import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { createServer, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { daemonReleased, dataDir, debugBinaryName, rustCanonicalForm, uuidV5Simple, ensureDaemon, holdDaemon, releaseDaemon, savedPalette, sessionDir, socketPath, ultraRoomId } from "./paths.ts"
import { DaemonLink } from "./socket.ts"
import { encodeFrame, FrameReader } from "./protocol.ts"

test("launcher data directory is shared by palette, sessions, and Unix endpoints", () => {
  const dir = mkdtempSync(join(tmpdir(), "koma data "))
  const previous = process.env.KOMA_DATA_DIR
  process.env.KOMA_DATA_DIR = dir
  try {
    writeFileSync(join(dir, "config.json"), JSON.stringify({ palette: "light" }))
    expect(dataDir()).toBe(dir)
    expect(savedPalette()).toBe("light")
    expect(sessionDir("missing workdir", "fixture").startsWith(join(dir, "sessions"))).toBe(true)
    expect(socketPath("fixture", "linux")).toBe(join(dir, "run", "fixture.sock"))
    expect(socketPath("fixture", "win32")).toBe(String.raw`\\.\pipe\koma-fixture`)
  } finally {
    if (previous == null) delete process.env.KOMA_DATA_DIR
    else process.env.KOMA_DATA_DIR = previous
    rmSync(dir, { recursive: true, force: true })
  }
})

test("a held session is not given a coding daemon", async () => {
  holdDaemon("switching-session")
  try {
    await expect(ensureDaemon("switching-session", 80)).rejects.toThrow("switching daemons")
  } finally {
    releaseDaemon("switching-session")
  }
})

test("a session with no socket, pid, or lock is free", () => {
  expect(daemonReleased("missing-session", "/tmp/koma-missing")).toBe(true)
})

test("local daemon link probes and attaches over a Unix socket or Windows named pipe", async () => {
  const requests = await attachFixture([])
  const attach = requests.find((request): request is { Attach: Record<string, unknown> } =>
    typeof request === "object" && request !== null && "Attach" in request)
  expect(attach?.Attach).toMatchObject({
    foreground_id: null,
    cwd: process.cwd(),
    sync: { progress_deltas: true, session_patch: true, history_window: expect.any(Object) },
  })
  expect(requests).toContain("GetMenuCapabilities")
  expect(requests).not.toContainEqual({ SetProgressDeltas: { enabled: true } })
  expect(requests).not.toContain("Resync")
})

test("a daemon advertising progress deltas gets the opt-in, and a gap in history asks for a resync", async () => {
  const requests = await attachFixture(["session_progress"])
  expect(requests).toContainEqual({ SetProgressDeltas: { enabled: true } })
  expect(requests.filter((request) => request === "Resync")).toHaveLength(1)
})

/** Attach a DaemonLink to a fixture daemon and return every request it sent. */
async function attachFixture(capabilities: string[]): Promise<unknown[]> {
  const root = mkdtempSync(join(process.platform === "win32" ? tmpdir() : "/tmp", "koma-ipc-"))
  const previousDir = process.env.KOMA_DATA_DIR
  const previousBuild = process.env.KOMA_BUILD
  process.env.KOMA_DATA_DIR = root
  process.env.KOMA_BUILD = "fixture-build"
  mkdirSync(join(root, "run"))
  const id = crypto.randomUUID()
  const clients = new Set<Socket>()
  const requests: unknown[] = []
  let resolveSnapshot = () => {}
  const received = new Promise<void>(resolve => { resolveSnapshot = resolve })
  const errors: string[] = []
  const server = createServer(socket => {
    clients.add(socket)
    socket.on("error", () => {}) // The liveness probe closes before reading Hello.
    socket.on("close", () => clients.delete(socket))
    const reader = new FrameReader()
    socket.on("data", (data: Buffer) => {
      for (const request of reader.push(data)) {
        requests.push(request)
        if (typeof request === "object" && request !== null && "Attach" in request) {
          socket.write(encodeFrame({ seq: 0, event: { Hello: { version: "fixture-build", capabilities } } }))
          const sessions = [{ id, messages: [{ role: "user", content: "hi" }] }]
          const frame = encodeFrame({ seq: 1, event: { Snapshot: { foreground_id: id, sessions, global: { mode: "Chat" } } } })
          socket.write(frame.subarray(0, 3))
          socket.write(frame.subarray(3))
          if (capabilities.length > 0) {
            const gap = (seq: number) => encodeFrame({ seq, event: { Delta: { SessionProgress: { session_id: id, from_index: 5, messages: [] } } } })
            socket.write(gap(2))
            socket.write(gap(3))
          }
        }
      }
    })
  })
  const link = new DaemonLink(snapshot => { if (snapshot) resolveSnapshot() }, control => {
    if (control.kind === "error") errors.push(control.text)
  })
  try {
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject)
      server.listen(socketPath(id), resolve)
    })
    await link.start(id)
    await Promise.race([received, Bun.sleep(1000).then(() => { throw new Error("daemon snapshot not received") })])
    await Bun.sleep(50)
    expect(errors).toEqual([])
    return requests
  } finally {
    link.detach()
    for (const socket of clients) socket.destroy()
    await new Promise<void>(resolve => server.close(() => resolve()))
    if (previousDir == null) delete process.env.KOMA_DATA_DIR
    else process.env.KOMA_DATA_DIR = previousDir
    if (previousBuild == null) delete process.env.KOMA_BUILD
    else process.env.KOMA_BUILD = previousBuild
    rmSync(root, { recursive: true, force: true })
  }
}

test("rustCanonicalForm adds the verbatim prefix on win32 only", () => {
  expect(rustCanonicalForm("C:\\proj", "win32")).toBe("\\\\?\\C:\\proj")
  expect(rustCanonicalForm("C:/proj", "win32")).toBe("\\\\?\\C:\\proj")
  expect(rustCanonicalForm("\\\\srv\\sh\\x", "win32")).toBe("\\\\?\\UNC\\srv\\sh\\x")
  expect(rustCanonicalForm("\\\\?\\C:\\proj", "win32")).toBe("\\\\?\\C:\\proj")
  expect(rustCanonicalForm("/Users/a", "darwin")).toBe("/Users/a")
  expect(rustCanonicalForm("/home/a", "linux")).toBe("/home/a")
  expect(rustCanonicalForm("C:\\x", "linux")).toBe("C:\\x")
  expect(rustCanonicalForm("C:\\x", "darwin")).toBe("C:\\x")
})

test("the verbatim Windows path hashes to the bucket Rust uses", () => {
  // Expected value from python: uuid.uuid5(uuid.NAMESPACE_OID, r"\\?\C:\proj").hex
  expect(uuidV5Simple("6ba7b812-9dad-11d1-80b4-00c04fd430c8", "\\\\?\\C:\\proj")).toBe("0534155899eb5435aacb34c64d94687a")
})

test("debugBinaryName adds .exe on win32 only", () => {
  expect(debugBinaryName("win32")).toBe("koma.exe")
  expect(debugBinaryName("darwin")).toBe("koma")
  expect(debugBinaryName("linux")).toBe("koma")
})

// The fake koma is a `#!/bin/sh` script, which Windows cannot execute.
test.skipIf(process.platform === "win32")("kill and delete reject with stderr on a non-zero exit", async () => {
  const dir = mkdtempSync(join(tmpdir(), "koma bin "))
  const bin = join(dir, "fake-koma")
  writeFileSync(bin, "#!/bin/sh\necho \"no such session\" >&2\nexit 3\n", { mode: 0o755 })
  const previous = process.env.KOMA_BIN
  process.env.KOMA_BIN = bin
  try {
    const { killSession, deleteSession } = await import("./paths.ts")
    await expect(killSession("abc")).rejects.toThrow("koma daemon kill failed: no such session")
    await expect(deleteSession("abc")).rejects.toThrow("koma daemon delete failed: no such session")
  } finally {
    if (previous == null) delete process.env.KOMA_BIN
    else process.env.KOMA_BIN = previous
    rmSync(dir, { recursive: true, force: true })
  }
})

// The same literals are pinned in Rust (`room::tests::ultra_room_ids_match_the_terminal_derivation`).
// If either derivation drifts, the terminal would probe a socket no daemon listens on.
test("ultra room ids match the Rust derivation", () => {
  const parent = "0123456789abcdef0123456789abcdef"
  expect(ultraRoomId("casual", parent)).toBe("200380da86f6586abd285885eb13e5ea")
  expect(ultraRoomId("ultracode", parent)).toBe("6b574b22d1bf510c878fbe4b6b8dcc63")
  expect(ultraRoomId("security", parent)).toBe("b0d36506b8265305be2230661918edbb")
  expect(ultraRoomId("casual", "parent")).toBe("86296b7df3ae591285da2d26f9f0149e")
})

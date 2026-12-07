import { expect, test } from "bun:test"
import { EventEmitter } from "node:events"
import { copyStream, copyText, OSC52_MAX_BYTES, type ClipboardDeps, type ClipboardInput } from "./copy.ts"

/** A helper's stdin that takes `room` chunks before it asks the writer to wait for `drain`. */
class FakeInput extends EventEmitter implements ClipboardInput {
  chunks: string[] = []
  ended = false
  pending = 0
  constructor(private room = Infinity) { super() }
  write(chunk: string): boolean {
    this.chunks.push(chunk)
    this.pending++
    return this.pending < this.room
  }
  aborted = false
  end(): void { this.ended = true }
  abort(): void { this.aborted = true }
  drain(): void { this.pending = 0; this.emit("drain") }
}

function deps(input: FakeInput | null, platform: NodeJS.Platform = "darwin") {
  const started: [string, string[]][] = []
  const osc: string[] = []
  const d: ClipboardDeps = {
    start(command, args) {
      started.push([command, args])
      if (!input) throw new Error("no helper")
      return input
    },
    osc: (sequence) => { osc.push(sequence) },
    platform,
  }
  return { d, started, osc }
}

const decode = (sequence: string) => Buffer.from(sequence.slice("\x1b]52;c;".length, -1), "base64").toString("utf8")

test("small text streams to the helper and goes out as OSC 52 at the end", async () => {
  const input = new FakeInput()
  const { d, started, osc } = deps(input)
  const out = copyStream(d)!
  await out.write("hello ")
  await out.write("wörld")
  expect(osc).toEqual([])
  out.end()
  expect(started).toEqual([["pbcopy", []]])
  expect(input.chunks).toEqual(["hello ", "wörld"])
  expect(input.ended).toBe(true)
  expect(osc.length).toBe(1)
  expect(decode(osc[0]!)).toBe("hello wörld")
})

test("past the OSC 52 cap the collected text is dropped and only the helper gets it", async () => {
  const input = new FakeInput()
  const { d, osc } = deps(input, "linux")
  const out = copyStream(d)!
  const piece = "x".repeat(256 * 1024)
  for (let i = 0; i < 5; i++) await out.write(piece)
  out.end()
  expect(5 * piece.length).toBeGreaterThan(OSC52_MAX_BYTES)
  expect(input.chunks.join("").length).toBe(5 * piece.length)
  expect(osc).toEqual([])
})

test("text exactly at the cap still goes out as OSC 52", async () => {
  const { d, osc } = deps(new FakeInput())
  const out = copyStream(d)!
  await out.write("y".repeat(OSC52_MAX_BYTES))
  out.end()
  expect(osc.length).toBe(1)
})

test("a full pipe makes write wait for drain", async () => {
  const input = new FakeInput(1)
  const { d } = deps(input)
  const out = copyStream(d)!
  let done = false
  const writing = out.write("first").then(() => { done = true })
  await Bun.sleep(5)
  expect(done).toBe(false)
  input.drain()
  await writing
  expect(done).toBe(true)
  // A helper that exits also releases the writer.
  const blocked = out.write("second")
  input.emit("close")
  await blocked
  out.end()
  expect(input.chunks).toEqual(["first", "second"])
})

test("no helper means no stream; copyText still sends OSC 52", () => {
  const { d, osc } = deps(null)
  expect(copyStream(d)).toBeNull()
  copyText("abc", d)
  expect(osc.map(decode)).toEqual(["abc"])
})

test("copyText writes the whole text to the helper", () => {
  const input = new FakeInput()
  const { d, started } = deps(input, "win32")
  copyText("one two", d)
  expect(started).toEqual([["clip", []]])
  expect(input.chunks).toEqual(["one two"])
  expect(input.ended).toBe(true)
})

test("abort stops the helper without closing its input or sending OSC 52", async () => {
  const input = new FakeInput()
  const { d, osc } = deps(input)
  const out = copyStream(d)!
  await out.write("partial")
  out.abort()
  out.end()
  expect(input.aborted).toBe(true)
  expect(input.ended).toBe(false)
  expect(osc).toEqual([])
})

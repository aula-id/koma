#!/usr/bin/env bun
import { appendFileSync } from "node:fs"
const log = process.env.ZZ_LOG!
const enc = (v: unknown) => { const b = Buffer.from(JSON.stringify(v)); const h = Buffer.alloc(4); h.writeUInt32BE(b.length); return Buffer.concat([h, b]) }
const emit = (v: unknown) => process.stdout.write(enc(v))
const sessions = JSON.parse(process.env.ZZ_SESSIONS || '{"live":[],"history":[]}')
if (process.env.ZZ_AUTH) emit({ AuthRequired: { error: null } }); else emit({ Sessions: sessions })
let buf = Buffer.alloc(0)
process.stdin.on("data", (d: Buffer) => {
  buf = Buffer.concat([buf, d])
  while (buf.length >= 4) {
    const n = buf.readUInt32BE(0)
    if (buf.length < 4 + n) break
    const cmd = JSON.parse(buf.subarray(4, 4 + n).toString()); buf = buf.subarray(4 + n)
    appendFileSync(log, JSON.stringify(cmd) + "\n")
    if (cmd === "Sessions") emit({ Sessions: sessions })
    else if (cmd?.Password) emit({ Sessions: sessions })
    else if (cmd?.Directories) {
      const p = cmd.Directories.path
      if (p.includes("bad")) emit({ Error: { message: `no such directory: ${p}` } })
      else emit({ Directories: { path: p, entries: p.split("/").length > 3 ? [] : ["alpha", "beta", "gamma"].map((n) => `${p === "/" ? "" : p}/${n}`) } })
    }
  }
})
process.on("SIGTERM", () => process.exit(0))

import { spawn } from "node:child_process"
import { childEnv } from "./child-env"

/** The writable end of a clipboard helper. */
export type ClipboardInput = {
  write(chunk: string): boolean
  end(): void
  once(event: "drain" | "close" | "error", listener: () => void): unknown
  off(event: "drain" | "close" | "error", listener: () => void): unknown
  on(event: "error", listener: () => void): unknown
  /** Stop the helper without letting it commit what it received so far. */
  abort(): void
}

/** How the clipboard is reached. Tests replace these. */
export type ClipboardDeps = {
  /** Start a helper whose stdin receives the text, or throw. */
  start(command: string, args: string[]): ClipboardInput
  /** Write an escape sequence to the terminal. */
  osc(sequence: string): void
  platform: NodeJS.Platform
}

export const clipboard: ClipboardDeps = {
  start(command, args) {
    // Its own process group on Unix, so an abort also stops what `sh -c` started.
    const group = process.platform !== "win32"
    const child = spawn(command, args, { stdio: ["pipe", "ignore", "ignore"], env: childEnv(), detached: group })
    child.on("error", () => {})
    const stdin = child.stdin
    return Object.assign(stdin, {
      abort() {
        // Kill before closing stdin: a helper that sees EOF puts the partial text on the clipboard.
        try {
          if (group && child.pid) process.kill(-child.pid, "SIGKILL")
          else child.kill("SIGKILL")
        } catch {
          // Already gone.
        }
        stdin.destroy()
      },
    })
  },
  osc(sequence) {
    process.stdout.write(sequence)
  },
  platform: process.platform,
}

/** OSC 52 carries at most this much text; terminals refuse larger payloads anyway. */
export const OSC52_MAX_BYTES = 1024 * 1024

function helper(platform: NodeJS.Platform): [string, string[]] {
  if (platform === "darwin") return ["pbcopy", []]
  if (platform === "win32") return ["clip", []]
  return ["sh", ["-c", "wl-copy || xclip -selection clipboard || xsel --clipboard --input"]]
}

function osc52(text: string): string {
  return `\x1b]52;c;${Buffer.from(text, "utf8").toString("base64")}\x07`
}

/** Copy selected transcript text. OSC 52 first, then the system clipboard. */
export function copyText(text: string, deps: ClipboardDeps = clipboard): void {
  if (!text) return
  try {
    deps.osc(osc52(text))
  } catch {
    // The renderer owns the tty. The system clipboard below still runs.
  }
  try {
    const [command, args] = helper(deps.platform)
    const input = deps.start(command, args)
    input.on("error", () => {})
    input.write(text)
    input.end()
  } catch {
    // No clipboard helper on this machine.
  }
}

export type ClipboardStream = {
  /** Append text; resolves once the helper can take more. */
  write(text: string): Promise<void>
  /** Close the helper, and send OSC 52 when the whole text was small enough to keep. */
  end(): void
  /** Give up: stop the helper before it commits anything, and send no OSC 52. */
  abort(): void
}

/**
 * Copy text that arrives in pieces without holding it: each piece goes straight to the
 * system clipboard helper's stdin, waiting for `drain`. The text is also kept for OSC 52
 * while it stays within `OSC52_MAX_BYTES`, and dropped beyond that.
 * Null when no helper could start.
 */
export function copyStream(deps: ClipboardDeps = clipboard): ClipboardStream | null {
  let input: ClipboardInput
  try {
    const [command, args] = helper(deps.platform)
    input = deps.start(command, args)
  } catch {
    return null
  }
  let broken = false
  input.on("error", () => { broken = true })
  let kept: string[] | null = []
  let bytes = 0
  let ended = false
  return {
    async write(text) {
      if (!text || ended) return
      if (kept) {
        bytes += Buffer.byteLength(text, "utf8")
        if (bytes > OSC52_MAX_BYTES) kept = null
        else kept.push(text)
      }
      if (broken) return
      let full: boolean
      try {
        full = !input.write(text)
      } catch {
        broken = true
        return
      }
      if (!full) return
      await new Promise<void>((resolve) => {
        const done = () => {
          input.off("drain", done)
          input.off("close", done)
          input.off("error", done)
          resolve()
        }
        input.once("drain", done)
        input.once("close", done)
        input.once("error", done)
      })
    },
    end() {
      if (ended) return
      ended = true
      try {
        input.end()
      } catch {
        // The helper already went away.
      }
      const text = kept?.join("") ?? ""
      kept = null
      if (!text) return
      try {
        deps.osc(osc52(text))
      } catch {
        // The renderer owns the tty; the helper has the text.
      }
    },
    abort() {
      if (ended) return
      ended = true
      kept = null
      try {
        input.abort()
      } catch {
        // The helper already went away.
      }
    },
  }
}

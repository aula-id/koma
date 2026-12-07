import { addDefaultParsers, getTreeSitterClient, type TreeSitterClient } from "@opentui/core"
import type { Theme } from "./theme.ts"
import { fileURLToPath } from "node:url"

// Resolve the shipped worker explicitly: bundled entrypoints need not live next
// to OpenTUI's worker. All paths below are local; no runtime grammar downloads.
process.env.OTUI_TREE_SITTER_WORKER_PATH ??= fileURLToPath(import.meta.resolve("@opentui/core/parser.worker"))
for (const [filetype, aliases] of [["python", ["py", "python3"]], ["rust", ["rs"]]] as const) {
  const asset = (name: string) => fileURLToPath(new URL(`../assets/parsers/${filetype}/${name}`, import.meta.url))
  addDefaultParsers([{ filetype, aliases: [...aliases], wasm: asset(`tree-sitter-${filetype}.wasm`), queries: { highlights: [asset("highlights.scm")] } }])
}
// Keep aliases on the same shipped JS/TS grammars instead of remote descriptors.
const coreRoot = new URL(".", import.meta.resolve("@opentui/core"))
for (const [filetype, aliases, wasmName] of [
  ["javascript", ["js", "jsx", "javascriptreact"], "javascript"],
  ["typescript", ["ts"], "typescript"],
  ["typescriptreact", ["tsx"], "tsx"],
] as const) {
  const asset = (name: string) => fileURLToPath(new URL(`assets/${filetype}/${name}`, coreRoot))
  addDefaultParsers([{filetype, aliases:[...aliases], wasm:asset(`tree-sitter-${wasmName}.wasm`), queries:{highlights:[asset("highlights.scm")]}}])
}

// The highlighter is a worker thread with its own wasm heap: about 6 MB to start
// and about 21 MB once the markdown grammars load. Start it on the first
// highlight request and give it back after a quiet spell. Parser registration
// above is only a list of paths, so it stays at module load.
let client: TreeSitterClient | null = null
let generation = 0
const listeners = new Set<() => void>()
function bump() {
  generation++
  for (const listener of listeners) listener()
}

/** The current highlighter, created on first use. A released one is replaced. */
export function syntaxClient(): TreeSitterClient {
  if (client) return client
  const created = getTreeSitterClient()
  client = created
  // Whoever destroys it (us, a test, OpenTUI), the next call starts a new one.
  created.onDestroy(() => {
    if (client !== created) return
    client = null
    bump()
  })
  return created
}

export function syntaxClientStarted(): boolean {
  return client !== null
}

/** Counts released highlighters; changes after each release. */
export function syntaxGeneration(): number {
  return generation
}

export function subscribeSyntax(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function idleSetting(raw: string | undefined): number {
  if (raw === undefined || raw.trim() === "") return 60_000
  const value = Number(raw)
  return Number.isFinite(value) && value >= 0 ? value : 60_000
}
/** Quiet time before the worker is released. 0 keeps it for the whole run. */
export let SYNTAX_IDLE_MS = idleSetting(process.env.KOMA_TERM_SYNTAX_IDLE_MS)
export function setSyntaxIdleMs(ms: number) {
  SYNTAX_IDLE_MS = ms
  noteSyntaxUse()
}

let inFlight = 0
let holds = 0
let idleTimer: ReturnType<typeof setTimeout> | null = null

/** Restart the quiet clock. Does nothing until a highlighter exists. */
export function noteSyntaxUse() {
  if (idleTimer) clearTimeout(idleTimer)
  idleTimer = null
  if (!client || SYNTAX_IDLE_MS <= 0 || inFlight > 0 || holds > 0) return
  idleTimer = setTimeout(() => {
    idleTimer = null
    void releaseSyntaxClient()
  }, SYNTAX_IDLE_MS)
  idleTimer.unref?.()
}

/** Keep the highlighter while a reply streams. Call the result to let go. */
export function holdSyntax(): () => void {
  holds++
  noteSyntaxUse()
  let held = true
  return () => {
    if (!held) return
    held = false
    holds--
    noteSyntaxUse()
  }
}

/**
 * Destroy the current highlighter unless it is busy or held. Mounted text keeps
 * the styling it already has; only a later highlight starts a new worker.
 */
export async function releaseSyntaxClient(): Promise<boolean> {
  const current = client
  if (!current || inFlight > 0 || holds > 0) return false
  if (idleTimer) clearTimeout(idleTimer)
  idleTimer = null
  // destroy() drops OpenTUI's singleton and runs our onDestroy hook (which
  // clears `client`) before it returns, so a request arriving during worker
  // shutdown already gets a fresh highlighter.
  const done = current.destroy()
  try { await done } catch {}
  return true
}

/**
 * The client every markdown body is built with. Its identity never changes, so
 * OpenTUI never re-highlights settled blocks because of it, and it never points
 * at a destroyed worker: each request goes to the current highlighter. Mounted
 * blocks only call it when their content, style or capabilities change, which
 * already needs a new highlight.
 */
export const markdownHighlighter = {
  async highlightOnce(content: string, filetype: string) {
    inFlight++
    noteSyntaxUse()
    try {
      return await syntaxClient().highlightOnce(content, filetype)
    } finally {
      inFlight--
      noteSyntaxUse()
    }
  },
} as unknown as TreeSitterClient

/** Use semantic palette roles for every capture emitted by the bundled queries. */
export function syntaxStyles(theme: Theme) {
  return {
    default: { fg: theme.fg }, conceal: { fg: theme.dim },
    keyword: { fg: theme.accent, bold: true }, string: { fg: theme.success },
    comment: { fg: theme.dim, italic: true }, number: { fg: theme.warn },
    float: { fg: theme.warn }, boolean: { fg: theme.warn }, constant: { fg: theme.warn },
    function: { fg: theme.info }, method: { fg: theme.info }, constructor: { fg: theme.info },
    type: { fg: theme.info }, property: { fg: theme.fg }, variable: { fg: theme.fg },
    operator: { fg: theme.accent }, punctuation: { fg: theme.fg },
    attribute: { fg: theme.warn }, label: { fg: theme.info }, embedded: { fg: theme.fg },
    "markup.heading": { fg: theme.accent, bold: true }, "markup.strong": { bold: true },
    "markup.italic": { italic: true }, "markup.strikethrough": { dim: true },
    "markup.raw": { fg: theme.info, bg: theme.panel }, "markup.link": { fg: theme.info, underline: true },
    "markup.link.label": { fg: theme.info, underline: true }, "markup.link.url": { fg: theme.info },
    "markup.list": { fg: theme.accent }, "markup.quote": { fg: theme.dim, italic: true },
  }
}

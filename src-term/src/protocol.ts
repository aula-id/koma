/** Length-prefixed JSON frames and the snapshot fold. Wire shapes match `ipc/proto`. */
import { TOOL_PREVIEW_CHARS, TOOL_PREVIEW_LINES } from "./history.ts"

export const MAX_FRAME_BYTES = 64 * 1024 * 1024

export interface ToolCall {
  id: string
  type?: string
  function: { name: string; arguments: string }
}

export interface Attachment {
  kind?: string
  marker_n: number
  rel_path: string
  mime?: string
  label?: string
}

export interface ChatMessage {
  role: string
  content: string
  tool_calls?: ToolCall[]
  tool_call_id?: string
  attachments?: Attachment[]
  reasoning?: string
}

export interface PlanTodo {
  content: string
  status: string
  locked?: boolean
}

export interface SessionSnap {
  id: string
  name: string
  cwd: string
  messages: ChatMessage[]
  streaming: string | null
  stream_reasoning: string
  working: boolean
  waiting: boolean
  awaiting_approval: boolean
  approval_reason: string | null
  pending_tool_calls: ToolCall[]
  tool_idx: number
  resolved_model_id: string
  effort: string
  pending_steer: string[]
  pending_steer_attachments: Attachment[][]
  subagents: Record<string, unknown>[]
  pending_subagents: Record<string, unknown>[]
  plan_todos: PlanTodo[]
  tokens_in: number
  tokens_out: number
  tokens_cached: number
  cost: number
  context_usage: ContextUsage | null
  /** ClaudeAI (Plan) limit windows. Absent or null on every other provider. */
  plan_limits?: PlanLimits | null
  sdlc_phase: string | null
  sdlc_branch: string | null
  /** Client-only. Changes when history is replaced rather than appended (rewind, compaction, clear). */
  history_rev: number
  /**
   * Absolute history index of `messages[0]`. `messages` is the contiguous range
   * [base, base + messages.length) of the daemon's `total` messages. The view is at the
   * tail when base + messages.length === total, otherwise it is detached.
   */
  base: number
  /** Length of the daemon's history for this session. */
  total: number
  /**
   * `history_epoch` of a `history_window` daemon: loaded ranges stay valid while it is
   * unchanged. 0 for a daemon without windowing (full histories), -1 once a new
   * connection made the held ranges untrusted (`invalidateRanges`).
   */
  epoch: number
}

/** One `HistoryPage` reply. */
export interface HistoryPage {
  request_id: string
  session_id: string
  from_index: number
  total: number
  history_epoch: number
  messages: ChatMessage[]
}

/** How a page joins the loaded range: below it, above it, or as the new tail replacing it. */
export type PageKind = "older" | "newer" | "tail"

export interface ContextUsage {
  prompt_tokens: number
  effective_window: number
  estimated: boolean
  cached_tokens: number | null
  drss_active: boolean
}

/** One plan limit window: `five_hour`, `seven_day`, or another CLI key. */
export interface PlanWindow {
  kind: string
  pct: number
  /** Unix seconds; 0 when unknown. */
  resets_at: number
  status: string
}

/** The ClaudeAI (Plan) readout. Only the windows the claude CLI reported are present. */
export interface PlanLimits {
  windows: PlanWindow[]
  overage: boolean
}

/** One row of the /ultra picker (`global.ultra_presets`). Present only when the daemon has the dev gate. */
export interface UltraCard {
  id: string
  display: string
  summary: string
  lineup_short: string
  user_added: number
  requires_git: boolean
  default: boolean
  available: boolean
  blocked_reason?: string
}

export interface GlobalSnap {
  ultra_presets?: UltraCard[]
  input: string
  cursor: number
  status: string
  palette: string
  accent: string
  mode: unknown
  toast: [string, string] | null
  toast_event_id: string | null
  file_palette: string[] | null
  command_palette: { name: string; desc: string }[]
  palette_sel: number
  agent_mode: string
  pending_attachments: Attachment[]
  work_elapsed_ms: number | null
  follow: boolean
  latest_version: string | null
  current_version: string
  pending_steer_sel: number
  pending_steer_focus: boolean
  subagents_open: boolean
  subagent_sel: number
  agent_viewer: number | null
}

export interface Snapshot {
  foreground_id: string | null
  sessions: SessionSnap[]
  global: GlobalSnap
}

export type RemoteHandoff = {
  target: string
  key: string | null
  newSession: boolean
  sessionId: string | null
  hostId: string | null
}

export type Control =
  | { kind: "exit" }
  | { kind: "disconnect"; text: string }
  | { kind: "frame" }
  | { kind: "home" }
  | { kind: "new"; kill: boolean }
  | { kind: "open"; id: string }
  | { kind: "select" }
  | { kind: "remote"; remote: RemoteHandoff }
  | { kind: "update" }
  | { kind: "secure" }
  | { kind: "ultra"; preset: string | null; legacy: boolean }
  | { kind: "error"; text: string }

export function modeName(mode: unknown): string {
  if (typeof mode === "string") return mode
  if (mode && typeof mode === "object" && !Array.isArray(mode)) {
    const key = Object.keys(mode)[0]
    if (key) return key
  }
  return "unknown"
}

export function foregroundSession(snap: Snapshot): SessionSnap | null {
  const id = snap.foreground_id
  if (id) {
    const found = snap.sessions.find((session) => session.id === id)
    if (found) return found
  }
  return snap.sessions[0] ?? null
}

/** What a daemon event means besides a state fold. */
export function controlOf(event: unknown): Control {
  if (event === "OpenSwapper") return { kind: "home" }
  if (event === "EnterSelect") return { kind: "select" }
  if (event === "EnterSecure") return { kind: "secure" }
  if (event === "RunUpdate") return { kind: "update" }
  if (!event || typeof event !== "object" || Array.isArray(event)) return { kind: "frame" }
  const record = event as Record<string, unknown>
  if ("EnterUltra" in record) {
    const body = (record.EnterUltra && typeof record.EnterUltra === "object" ? record.EnterUltra : {}) as { preset?: unknown; legacy?: unknown }
    return { kind: "ultra", preset: typeof body.preset === "string" ? body.preset : null, legacy: body.legacy === true }
  }
  if ("Error" in record) return { kind: "error", text: String(record.Error ?? "") }
  if ("NewSession" in record) {
    const body = record.NewSession
    const kill = Boolean(body && typeof body === "object" && (body as { kill?: boolean }).kill)
    return { kind: "new", kill }
  }
  if ("ConnectRemote" in record) {
    const body = asRecord(record.ConnectRemote)
    const target = String(body.target ?? "")
    if (!target) return { kind: "frame" }
    return {
      kind: "remote",
      remote: {
        target,
        key: body.key == null ? null : String(body.key),
        newSession: Boolean(body.new_session),
        sessionId: body.session_id == null ? null : String(body.session_id),
        hostId: body.host_id == null ? null : String(body.host_id),
      },
    }
  }
  if ("AttachSession" in record) {
    const body = record.AttachSession
    const id =
      body && typeof body === "object" ? String((body as { session_id?: string }).session_id ?? "") : ""
    if (id) return { kind: "open", id }
  }
  return { kind: "frame" }
}

export function isSnapshotEvent(event: unknown): boolean {
  return Boolean(event && typeof event === "object" && "Snapshot" in (event as object))
}

export class FrameReader {
  private header = new Uint8Array(4)
  private headerLength = 0
  private body: Uint8Array | null = null
  private bodyLength = 0
  private decoder = new TextDecoder()

  push(chunk: Uint8Array): unknown[] {
    const out: unknown[] = []
    let offset = 0
    while (offset < chunk.length) {
      if (this.body === null) {
        const count = Math.min(4 - this.headerLength, chunk.length - offset)
        this.header.set(chunk.subarray(offset, offset + count), this.headerLength)
        this.headerLength += count
        offset += count
        if (this.headerLength < 4) break
        const length = readU32BE(this.header, 0)
        if (length > MAX_FRAME_BYTES) {
          throw new Error(`frame is ${length} bytes, over the ${MAX_FRAME_BYTES} limit`)
        }
        this.body = new Uint8Array(length)
        this.bodyLength = 0
      }
      const count = Math.min(this.body.length - this.bodyLength, chunk.length - offset)
      this.body.set(chunk.subarray(offset, offset + count), this.bodyLength)
      this.bodyLength += count
      offset += count
      if (this.bodyLength < this.body.length) break
      const body = this.body
      this.body = null
      this.headerLength = 0
      out.push(JSON.parse(this.decoder.decode(body)))
    }
    return out
  }
}

export function encodeFrame(value: unknown): Uint8Array {
  const body = new TextEncoder().encode(JSON.stringify(value))
  if (body.length > MAX_FRAME_BYTES) {
    throw new Error(`frame is ${body.length} bytes, over the ${MAX_FRAME_BYTES} limit`)
  }
  const out = new Uint8Array(4 + body.length)
  writeU32BE(out, 0, body.length)
  out.set(body, 4)
  return out
}

export function decodeFrames(bytes: Uint8Array): unknown[] {
  return new FrameReader().push(bytes)
}

/** Fold one `DaemonEvent` onto the shadow. Control-only events leave it unchanged. */
export function fold(snap: Snapshot | null, event: unknown): Snapshot | null {
  if (!event || typeof event !== "object" || Array.isArray(event)) return snap
  const record = event as Record<string, unknown>
  if ("Snapshot" in record) {
    const next = normalizeSnapshot(record.Snapshot)
    for (const session of next.sessions) {
      const old = snap?.sessions.find((row) => row.id === session.id)
      if (old) reconcileMessages(old, session)
    }
    return next
  }
  if ("Delta" in record) return applyDelta(snap, record.Delta)
  return snap
}

/** A progress delta that does not continue this shadow's history needs a fresh snapshot. */
export function needsResync(snap: Snapshot | null, event: unknown): boolean {
  if (!event || typeof event !== "object" || !("Delta" in event)) return false
  const delta = asRecord((event as { Delta: unknown }).Delta)
  if (!("SessionProgress" in delta)) return false
  const body = asRecord(delta.SessionProgress)
  const session = snap?.sessions.find((row) => row.id === String(body.session_id ?? ""))
  return !session || body.from_index !== session.total
}

/** The loaded range ends at the daemon's newest message. */
export function atTail(session: Pick<SessionSnap, "base" | "total" | "messages">): boolean {
  return session.base + session.messages.length >= session.total
}

/** The loaded range holds the whole history: nothing to page, nothing missing. */
export function fullyLoaded(session: Pick<SessionSnap, "base" | "total" | "messages">): boolean {
  return session.base === 0 && atTail(session)
}

/**
 * Fold a full snapshot's session onto the one it replaces.
 *
 * A daemon without windowing (`epoch` 0) sends whole histories: the previous message
 * objects are kept for the shared prefix so rendered turns stay mounted, and a shorter or
 * diverged history is a replacement that bumps `history_rev`.
 *
 * A windowed daemon sends the tail. A new epoch (or a held range from an earlier
 * connection, `epoch` -1) is a replacement: the tail is adopted and `history_rev` bumps.
 * With the same epoch the loaded range stays valid: a range at the tail, or one that
 * overlaps or touches the incoming tail, merges with it by absolute index (old objects
 * kept for the overlap); a detached range that does not touch it stays as it is and only
 * `total` moves.
 */
export function reconcileMessages(old: SessionSnap, next: SessionSnap): void {
  if (next.epoch === 0) {
    if (old.epoch !== 0 || old.base !== 0) {
      next.history_rev = old.history_rev + 1
      return
    }
    const prev = old.messages
    const incoming = next.messages
    const limit = Math.min(prev.length, incoming.length)
    let shared = 0
    while (shared < limit && sameMessage(prev[shared]!, incoming[shared]!)) shared++
    const appended = shared === prev.length
    next.history_rev = appended ? old.history_rev : old.history_rev + 1
    if (appended && incoming.length === prev.length) next.messages = prev
    else if (shared > 0) next.messages = prev.slice(0, shared).concat(incoming.slice(shared))
    return
  }
  if (old.epoch !== next.epoch) {
    next.history_rev = old.history_rev + 1
    return
  }
  next.history_rev = old.history_rev
  if (old.messages.length === 0) return
  const oldEnd = old.base + old.messages.length
  const inEnd = next.base + next.messages.length
  const touches = old.base <= inEnd && next.base <= oldEnd
  if (!touches) {
    if (oldEnd < old.total) {
      // Detached far back: keep reading where the reader is.
      next.messages = old.messages
      next.base = old.base
    }
    return
  }
  const from = Math.min(old.base, next.base)
  const merged: ChatMessage[] = []
  let fresh = false
  for (let at = from; at < next.base; at++) merged.push(old.messages[at - old.base]!)
  for (let i = 0; i < next.messages.length; i++) {
    const incoming = next.messages[i]!
    const prev = next.base + i >= old.base ? old.messages[next.base + i - old.base] : undefined
    if (prev && sameMessage(prev, incoming)) merged.push(prev)
    else {
      merged.push(incoming)
      fresh = true
    }
  }
  next.base = from
  next.messages = !fresh && from === old.base && merged.length === old.messages.length ? old.messages : merged
}

/** Every held range came from an earlier connection: the next snapshot replaces it whatever its epoch. */
export function invalidateRanges(snap: Snapshot | null): Snapshot | null {
  if (!snap || !snap.sessions.some((session) => session.epoch !== 0 || session.base !== 0)) return snap
  return {
    ...snap,
    sessions: snap.sessions.map((session) => session.epoch !== 0 || session.base !== 0 ? { ...session, epoch: -1 } : session),
  }
}

/**
 * Join one `GetHistory` page to its session's loaded range: `older` must end where the
 * range begins, `newer` must reach past where it ends without starting after it (the part
 * already loaded is skipped), `tail` must end at or past `total` and
 * replaces the range. A page for another epoch, a page that does not touch the range,
 * or an empty page returns null. Messages past the session's `total` are not stored:
 * the deltas that announce them have not arrived yet.
 */
export function applyHistoryPage(snap: Snapshot | null, page: HistoryPage, kind: PageKind): Snapshot | null {
  if (!snap || page.messages.length === 0) return null
  const session = snap.sessions.find((row) => row.id === page.session_id)
  if (!session || session.epoch <= 0 || page.history_epoch !== session.epoch) return null
  const end = session.base + session.messages.length
  let next: SessionSnap
  if (kind === "older") {
    if (page.from_index + page.messages.length !== session.base) return null
    next = { ...session, base: page.from_index, messages: page.messages.concat(session.messages) }
  } else if (kind === "newer") {
    // A page never opens on a tool result, so it may start a little before the range ends.
    const skip = end - page.from_index
    if (skip < 0 || skip >= page.messages.length || end >= session.total) return null
    const fresh = page.messages.slice(skip, skip + session.total - end)
    next = { ...session, messages: session.messages.concat(fresh) }
  } else {
    const pageEnd = page.from_index + page.messages.length
    if (pageEnd < session.total || page.from_index >= session.total) return null
    const kept = pageEnd > session.total ? page.messages.slice(0, session.total - page.from_index) : page.messages
    next = { ...session, base: page.from_index, messages: kept }
  }
  return { ...snap, sessions: snap.sessions.map((row) => row === session ? next : row) }
}

/** Read a `HistoryPage` payload; null when it is not one. */
export function normalizePage(raw: unknown): HistoryPage | null {
  const body = asRecord(raw)
  if (typeof body.request_id !== "string") return null
  return {
    request_id: body.request_id,
    session_id: String(body.session_id ?? ""),
    from_index: numberOr(body.from_index, 0),
    total: numberOr(body.total, 0),
    history_epoch: numberOr(body.history_epoch, 0),
    messages: Array.isArray(body.messages) ? previewTools(body.messages as ChatMessage[]) : [],
  }
}

/**
 * The part of a tool result the client keeps: `content` itself when it has at most
 * `TOOL_PREVIEW_LINES` lines and `TOOL_PREVIEW_CHARS` UTF-16 units; otherwise its first
 * `TOOL_PREVIEW_LINES` lines, cut to `TOOL_PREVIEW_CHARS` units without splitting a
 * surrogate pair, and a last line holding a single ellipsis. A result cut by lines keeps
 * more than 15 lines, so the card still shows its `....` marker; the first line stays
 * whole up to the cut, so `showImagePath` still reads it.
 *
 * The cut is copied into a new flat string. A JavaScriptCore substring (`slice`) points
 * into its parent and would keep the whole result (up to 200,000 characters) alive.
 */
export function toolPreview(content: string): string {
  let lineEnd = content.length
  let at = 0
  for (let n = 0; n < TOOL_PREVIEW_LINES; n++) {
    const next = content.indexOf("\n", at)
    if (next < 0 || next >= TOOL_PREVIEW_CHARS) {
      at = -1
      break
    }
    at = next + 1
  }
  // `at` is past the TOOL_PREVIEW_LINES-th newline: another line follows it.
  if (at > 0) lineEnd = at - 1
  if (lineEnd === content.length && content.length <= TOOL_PREVIEW_CHARS) return content
  let cut = Math.min(lineEnd, TOOL_PREVIEW_CHARS)
  const unit = content.charCodeAt(cut - 1)
  if (cut > 0 && unit >= 0xd800 && unit <= 0xdbff) cut--
  return flatCopy(`${content.slice(0, cut)}\n\u2026`)
}

/** A copy of `text` that shares no storage with it (UTF-8 round trip). */
function flatCopy(text: string): string {
  return Buffer.from(text, "utf8").toString("utf8")
}

/**
 * Replace every tool result in a freshly parsed message list with its preview, in place.
 * Other roles and fields are untouched; returns `list`.
 */
export function previewTools(list: ChatMessage[]): ChatMessage[] {
  for (let i = 0; i < list.length; i++) {
    const message = list[i]
    if (!message || message.role !== "tool" || typeof message.content !== "string") continue
    const content = toolPreview(message.content)
    if (content !== message.content) list[i] = { ...message, content }
  }
  return list
}

function sameMessage(a: ChatMessage, b: ChatMessage): boolean {
  if (a === b) return true
  if (a.role !== b.role || a.content !== b.content || a.tool_call_id !== b.tool_call_id || a.reasoning !== b.reasoning) return false
  if ((a.attachments?.length ?? 0) !== (b.attachments?.length ?? 0)) return false
  const left = a.tool_calls ?? []
  const right = b.tool_calls ?? []
  if (left.length !== right.length) return false
  for (let i = 0; i < left.length; i++) {
    const x = left[i]!
    const y = right[i]!
    if (x.id !== y.id || x.function?.name !== y.function?.name || x.function?.arguments !== y.function?.arguments) return false
  }
  return true
}

export function showImagePath(result: string): string | null {
  const prefix = "image resolved: "
  if (!result.startsWith(prefix)) return null
  const line = result.slice(prefix.length).split("\n")[0] ?? ""
  const cut = line.lastIndexOf(" (")
  if (cut <= 0) return null
  const path = line.slice(0, cut).trim()
  return path.length > 0 ? path : null
}

function applyDelta(snap: Snapshot | null, delta: unknown): Snapshot | null {
  if (!snap || !delta || typeof delta !== "object") return snap
  const record = delta as Record<string, unknown>
  if ("InputChanged" in record) {
    const body = asRecord(record.InputChanged)
    return {
      ...snap,
      global: {
        ...snap.global,
        input: String(body.text ?? ""),
        cursor: numberOr(body.cursor, 0),
      },
    }
  }
  if ("TokenAppended" in record) {
    const body = asRecord(record.TokenAppended)
    const id = String(body.session_id ?? "")
    const text = String(body.text ?? "")
    return mapSession(snap, id, (session) => ({
      ...session,
      streaming: (session.streaming ?? "") + text,
    }))
  }
  if ("ReasoningAppended" in record) {
    const body = asRecord(record.ReasoningAppended)
    const id = String(body.session_id ?? "")
    const text = String(body.text ?? "")
    return mapSession(snap, id, (session) => ({
      ...session,
      stream_reasoning: session.stream_reasoning + text,
    }))
  }
  if ("StatusChanged" in record) {
    const body = asRecord(record.StatusChanged)
    if (body.session_id != null) return snap
    return { ...snap, global: { ...snap.global, status: String(body.text ?? "") } }
  }
  if ("SessionStatusChanged" in record) {
    const body = asRecord(record.SessionStatusChanged)
    const id = String(body.session_id ?? "")
    const working = Boolean(body.working)
    return mapSession(snap, id, (session) => ({
      ...session,
      working,
      waiting: working,
    }))
  }
  if ("ForegroundChanged" in record) {
    const body = asRecord(record.ForegroundChanged)
    return { ...snap, foreground_id: String(body.session_id ?? "") }
  }
  if ("Toast" in record) {
    const body = asRecord(record.Toast)
    const kind = String(body.kind ?? "info")
    const text = String(body.text ?? "")
    return {
      ...snap,
      global: {
        ...snap.global,
        toast: [kind, text],
        toast_event_id: body.id == null ? snap.global.toast_event_id : String(body.id),
      },
    }
  }
  if ("SessionProgress" in record) {
    const body = asRecord(record.SessionProgress)
    const id = String(body.session_id ?? "")
    const from = numberOr(body.from_index, -1)
    const tail = Array.isArray(body.messages) ? previewTools(body.messages as ChatMessage[]) : []
    return mapSession(snap, id, (session) => {
      if (from < 0 || from > session.total) return session
      const end = session.base + session.messages.length
      let range: Pick<SessionSnap, "base" | "messages" | "history_rev">
      if (from >= session.base && from <= end) {
        // At the tail, or an in-place replacement inside the loaded range: the range runs to the new end.
        range = {
          base: session.base,
          messages: tail.length === 0 && from === end ? session.messages : session.messages.slice(0, from - session.base).concat(tail),
          history_rev: session.history_rev,
        }
      } else if (from < session.base) {
        // Everything loaded was replaced.
        range = { base: from, messages: tail, history_rev: session.history_rev + 1 }
      } else {
        // Detached: the new messages are not loaded; only the length moves.
        range = { base: session.base, messages: session.messages, history_rev: session.history_rev }
      }
      return {
        ...session,
        ...range,
        total: from + tail.length,
        streaming: body.streaming == null ? null : String(body.streaming),
        stream_reasoning: String(body.stream_reasoning ?? ""),
        tokens_in: numberOr(body.tokens_in, session.tokens_in),
        tokens_out: numberOr(body.tokens_out, session.tokens_out),
        tokens_cached: numberOr(body.tokens_cached, session.tokens_cached),
        cost: numberOr(body.cost, session.cost),
        context_usage: normalizeUsage(body.context_usage),
      }
    })
  }
  if ("SessionPatch" in record) return applySessionPatch(snap, asRecord(record.SessionPatch))
  if ("SubagentToken" in record) {
    const body = asRecord(record.SubagentToken)
    const agentId = numberOr(body.id, -1)
    const text = String(body.text ?? "")
    return mapSession(snap, String(body.session_id ?? ""), (session) => {
      let changed = false
      const rows = session.subagents.map((row) => {
        if (numberOr(row.id, -2) !== agentId) return row
        changed = true
        const live = String(row.live_text ?? "") + text
        return { ...row, live_text: live.length > SUBAGENT_LIVE_CHARS ? live.slice(live.length - SUBAGENT_LIVE_CHARS) : live }
      })
      return changed ? { ...session, subagents: rows } : session
    })
  }
  if ("GlobalPatch" in record) {
    const body = asRecord(record.GlobalPatch)
    const g = snap.global
    return {
      ...snap,
      global: {
        ...g,
        palette_sel: numberOr(body.palette_sel, 0),
        file_palette: normalizeFilePalette(body.file_palette),
        command_palette: keepEmpty(g.command_palette, commandRows(body.command_palette)),
        pending_attachments: keepEmpty(g.pending_attachments, normalizeAttachments(body.pending_attachments)),
        subagents_open: Boolean(body.subagents_open),
        subagent_sel: numberOr(body.subagent_sel, 0),
        agent_viewer: normalizeViewer(body.agent_viewer),
        pending_steer_sel: numberOr(body.pending_steer_sel, 0),
        pending_steer_focus: Boolean(body.pending_steer_focus),
      },
    }
  }
  if ("SessionAdded" in record) {
    const session = normalizeSession(record.SessionAdded)
    if (snap.sessions.some((row) => row.id === session.id)) return snap
    return { ...snap, sessions: [...snap.sessions, session] }
  }
  return snap
}

/** Live text of an agent is bounded on the client the same way the daemon bounds it on the wire. */
export const SUBAGENT_LIVE_CHARS = 64 * 1024

/** Reuse the previous array when both are empty so unchanged slots keep identity. */
function keepEmpty<T>(prev: T[], next: T[]): T[] {
  return prev.length === 0 && next.length === 0 ? prev : next
}

function normalizeFilePalette(raw: unknown): string[] | null {
  return Array.isArray(raw) ? raw.map((row) => String(row)) : null
}

function normalizeAttachments(raw: unknown): Attachment[] {
  return Array.isArray(raw) ? (raw as Attachment[]) : []
}

function normalizeViewer(raw: unknown): number | null {
  return raw == null ? null : numberOr(raw, 0)
}

function normalizeRows(raw: unknown): Record<string, unknown>[] {
  return Array.isArray(raw) ? raw.filter((row) => row && typeof row === "object") as Record<string, unknown>[] : []
}

function normalizeToolCalls(raw: unknown): ToolCall[] {
  return Array.isArray(raw) ? (raw as ToolCall[]) : []
}

function normalizeSteer(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.map((row) => String(row)) : []
}

function normalizeSteerAttachments(raw: unknown): Attachment[][] {
  return Array.isArray(raw) ? raw.map((items) => Array.isArray(items) ? items as Attachment[] : []) : []
}

function normalizePlan(raw: unknown): PlanTodo[] {
  return Array.isArray(raw) ? (raw as PlanTodo[]) : []
}

function withBody(row: Record<string, unknown>, body: Record<string, unknown>): Record<string, unknown> {
  return {
    ...row,
    messages: Array.isArray(body.messages) ? body.messages : [],
    messages_base: numberOr(body.messages_base, 0),
    committed_reasoning: Array.isArray(body.committed_reasoning) ? body.committed_reasoning : [],
  }
}

/**
 * SessionPatch replaces the small per-session fields wholesale (the daemon omits empty or
 * null ones), so an absent optional field means "cleared". Identity is kept when an empty
 * list stays empty. `messages`, streaming, `working` and counters are never touched.
 */
function applySessionPatch(snap: Snapshot, body: Record<string, unknown>): Snapshot {
  const id = String(body.session_id ?? "")
  const foreground = snap.foreground_id === id
  const viewer = snap.global.agent_viewer
  return mapSession(snap, id, (s) => {
    const next: SessionSnap = { ...s }
    if ("name" in body) next.name = String(body.name ?? "")
    if ("cwd" in body) next.cwd = String(body.cwd ?? "")
    if ("waiting" in body) next.waiting = Boolean(body.waiting)
    if ("resolved_model_id" in body) next.resolved_model_id = String(body.resolved_model_id ?? "")
    next.awaiting_approval = Boolean(body.awaiting_approval)
    next.approval_reason = stringOrNull(body.approval_reason)
    next.pending_tool_calls = keepEmpty(s.pending_tool_calls, normalizeToolCalls(body.pending_tool_calls))
    next.tool_idx = numberOr(body.tool_idx, 0)
    next.effort = String(body.effort ?? "")
    next.pending_steer = keepEmpty(s.pending_steer, normalizeSteer(body.pending_steer))
    next.pending_steer_attachments = keepEmpty(s.pending_steer_attachments, normalizeSteerAttachments(body.pending_steer_attachments))
    next.pending_subagents = keepEmpty(s.pending_subagents, normalizeRows(body.pending_subagents))
    next.plan_todos = keepEmpty(s.plan_todos, normalizePlan(body.plan_todos))
    next.sdlc_phase = stringOrNull(body.sdlc_phase)
    next.sdlc_branch = stringOrNull(body.sdlc_branch)
    const limits = normalizePlanLimits(body.plan_limits)
    next.plan_limits = samePlanLimits(s.plan_limits ?? null, limits) ? s.plan_limits ?? null : limits
    const bodies = new Map<number, Record<string, unknown>>()
    for (const row of Array.isArray(body.subagent_bodies) ? body.subagent_bodies : []) {
      const rec = asRecord(row)
      bodies.set(numberOr(rec.id, -1), rec)
    }
    if (Array.isArray(body.subagents)) {
      const old = new Map<number, Record<string, unknown>>()
      for (const row of s.subagents) old.set(numberOr(row.id, -1), row)
      next.subagents = normalizeRows(body.subagents).map((row, index) => {
        const rowId = numberOr(row.id, -1)
        const supplied = bodies.get(rowId)
        if (supplied) return withBody(row, supplied)
        const prev = old.get(rowId)
        if (prev && foreground && viewer === index) {
          return { ...row, messages: prev.messages ?? [], messages_base: prev.messages_base ?? 0, committed_reasoning: prev.committed_reasoning ?? [] }
        }
        return row
      })
    } else if (bodies.size > 0) {
      next.subagents = s.subagents.map((row) => {
        const supplied = bodies.get(numberOr(row.id, -1))
        return supplied ? withBody(row, supplied) : row
      })
    }
    return next
  })
}

function mapSession(snap: Snapshot, id: string, edit: (session: SessionSnap) => SessionSnap): Snapshot {
  let changed = false
  const sessions = snap.sessions.map((session) => {
    if (session.id !== id) return session
    changed = true
    return edit(session)
  })
  return changed ? { ...snap, sessions } : snap
}

function commandRows(raw: unknown): { name: string; desc: string }[] {
  if (!Array.isArray(raw)) return []
  const rows: { name: string; desc: string }[] = []
  for (const row of raw) {
    if (Array.isArray(row) && row.length >= 2) {
      rows.push({ name: String(row[0]), desc: String(row[1]) })
    } else if (row && typeof row === "object" && "name" in row) {
      const body = row as { name?: unknown; desc?: unknown }
      rows.push({ name: String(body.name ?? ""), desc: String(body.desc ?? "") })
    }
  }
  return rows
}

function normalizeSnapshot(raw: unknown): Snapshot {
  const body = asRecord(raw)
  const global = asRecord(body.global)
  const sessions = Array.isArray(body.sessions) ? body.sessions.map((row) => normalizeSession(row)) : []
  const toast = Array.isArray(global.toast) && global.toast.length >= 2
    ? [String(global.toast[0]), String(global.toast[1])] as [string, string]
    : null
  return {
    foreground_id: body.foreground_id == null ? null : String(body.foreground_id),
    sessions,
    global: {
      input: String(global.input ?? ""),
      cursor: numberOr(global.cursor, 0),
      status: String(global.status ?? ""),
      palette: String(global.palette ?? "dark"),
      accent: String(global.accent ?? "green"),
      mode: global.mode ?? "Chat",
      toast,
      toast_event_id: global.toast_event_id == null ? null : String(global.toast_event_id),
      file_palette: normalizeFilePalette(global.file_palette),
      command_palette: commandRows(global.command_palette),
      palette_sel: numberOr(global.palette_sel, 0),
      agent_mode: String(global.agent_mode ?? ""),
      pending_attachments: normalizeAttachments(global.pending_attachments),
      work_elapsed_ms: global.work_elapsed_ms == null ? null : numberOr(global.work_elapsed_ms, 0),
      follow: global.follow !== false,
      current_version: typeof global.current_version === "string" ? global.current_version : process.env.KOMA_VERSION ?? "",
      latest_version: global.latest_version == null ? null : String(global.latest_version),
      pending_steer_sel: numberOr(global.pending_steer_sel, 0),
      pending_steer_focus: Boolean(global.pending_steer_focus),
      subagents_open: Boolean(global.subagents_open),
      subagent_sel: numberOr(global.subagent_sel, 0),
      agent_viewer: normalizeViewer(global.agent_viewer),
      ...(Array.isArray(global.ultra_presets) && global.ultra_presets.length ? { ultra_presets: normalizeCards(global.ultra_presets) } : {}),
    },
  }
}

function normalizeCards(rows: unknown[]): UltraCard[] {
  return rows.map((row) => {
    const c = asRecord(row)
    return {
      id: String(c.id ?? ""), display: String(c.display ?? ""), summary: String(c.summary ?? ""), lineup_short: String(c.lineup_short ?? ""),
      user_added: numberOr(c.user_added, 0), requires_git: Boolean(c.requires_git), default: Boolean(c.default), available: c.available !== false,
      ...(typeof c.blocked_reason === "string" ? { blocked_reason: c.blocked_reason } : {}),
    }
  }).filter((c) => c.id)
}

function normalizeSession(raw: unknown): SessionSnap {
  const body = asRecord(raw)
  return {
    id: String(body.id ?? ""),
    name: String(body.name ?? ""),
    cwd: String(body.cwd ?? ""),
    messages: Array.isArray(body.messages) ? previewTools(body.messages as ChatMessage[]) : [],
    streaming: body.streaming == null ? null : String(body.streaming),
    stream_reasoning: String(body.stream_reasoning ?? ""),
    working: Boolean(body.working),
    waiting: Boolean(body.waiting),
    awaiting_approval: Boolean(body.awaiting_approval),
    approval_reason: stringOrNull(body.approval_reason),
    pending_tool_calls: normalizeToolCalls(body.pending_tool_calls),
    tool_idx: numberOr(body.tool_idx, 0),
    resolved_model_id: String(body.resolved_model_id ?? ""),
    effort: String(body.effort ?? ""),
    pending_steer_attachments: normalizeSteerAttachments(body.pending_steer_attachments),
    pending_steer: normalizeSteer(body.pending_steer),
    subagents: normalizeRows(body.subagents),
    pending_subagents: normalizeRows(body.pending_subagents),
    plan_todos: normalizePlan(body.plan_todos),
    tokens_in: numberOr(body.tokens_in, 0),
    tokens_out: numberOr(body.tokens_out, 0),
    tokens_cached: numberOr(body.tokens_cached, 0),
    cost: numberOr(body.cost, 0),
    context_usage: normalizeUsage(body.context_usage),
    plan_limits: normalizePlanLimits(body.plan_limits),
    sdlc_phase: stringOrNull(body.sdlc_phase),
    sdlc_branch: stringOrNull(body.sdlc_branch),
    history_rev: 0,
    ...rangeOf(body),
  }
}

/** The loaded range a session carries. A daemon without windowing sends the whole history. */
function rangeOf(body: Record<string, unknown>): Pick<SessionSnap, "base" | "total" | "epoch"> {
  const length = Array.isArray(body.messages) ? body.messages.length : 0
  const epoch = numberOr(body.history_epoch, 0)
  if (epoch === 0) return { base: 0, total: length, epoch: 0 }
  const base = Math.max(0, numberOr(body.messages_base, 0))
  return { base, total: Math.max(base + length, numberOr(body.messages_total, 0)), epoch }
}

function normalizeUsage(raw: unknown): ContextUsage | null {
  if (!raw || typeof raw !== "object") return null
  const body = raw as Record<string, unknown>
  return {
    prompt_tokens: numberOr(body.prompt_tokens, 0),
    effective_window: numberOr(body.effective_window, 0),
    estimated: Boolean(body.estimated),
    cached_tokens: body.cached_tokens == null ? null : numberOr(body.cached_tokens, 0),
    drss_active: Boolean(body.drss_active),
  }
}

function normalizePlanLimits(raw: unknown): PlanLimits | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  const body = raw as Record<string, unknown>
  const windows: PlanWindow[] = []
  for (const row of Array.isArray(body.windows) ? body.windows : []) {
    const rec = asRecord(row)
    const kind = String(rec.kind ?? "")
    if (!kind) continue
    windows.push({
      kind,
      pct: Math.max(0, Math.min(100, Math.round(numberOr(rec.pct, 0)))),
      resets_at: numberOr(rec.resets_at, 0),
      status: String(rec.status ?? ""),
    })
  }
  return { windows, overage: Boolean(body.overage) }
}

function samePlanLimits(a: PlanLimits | null, b: PlanLimits | null): boolean {
  if (a === b) return true
  if (!a || !b || a.overage !== b.overage || a.windows.length !== b.windows.length) return false
  return a.windows.every((w, i) => {
    const o = b.windows[i]
    return !!o && w.kind === o.kind && w.pct === o.pct && w.resets_at === o.resets_at && w.status === o.status
  })
}

const PLAN_ORDER: Record<string, number> = { five_hour: 0, seven_day: 1 }

/** `5h 12% · week 62%`: present windows only, 5h first, expired ones (past `resets_at`) dropped. */
export function planReadout(limits: PlanLimits | null | undefined, nowSec: number = Date.now() / 1000): string {
  if (!limits) return ""
  return limits.windows
    .filter((w) => w.resets_at === 0 || w.resets_at > nowSec)
    .sort((a, b) => (PLAN_ORDER[a.kind] ?? 2) - (PLAN_ORDER[b.kind] ?? 2))
    .map((w) => `${w.kind === "five_hour" ? "5h" : w.kind === "seven_day" ? "week" : w.kind} ${w.pct}%`)
    .join(" · ")
}

/** Restart when Hello names a different build. A missing Hello is not a mismatch. */
export function needsRestart(hello: string | null, mine: string | undefined, alreadyRestarted: boolean): boolean {
  return Boolean(mine && hello && hello !== mine && !alreadyRestarted)
}

function asRecord(value: unknown): Record<string, unknown> {
  if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, unknown>
  return {}
}

/** Optional text fields (`approval_reason`, `sdlc_phase`, `sdlc_branch`): absent or null is `null`. */
function stringOrNull(value: unknown): string | null {
  return value == null ? null : String(value)
}

function numberOr(value: unknown, fallback: number): number {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback
}

function readU32BE(bytes: Uint8Array, offset: number): number {
  return (
    ((bytes[offset] ?? 0) << 24) |
    ((bytes[offset + 1] ?? 0) << 16) |
    ((bytes[offset + 2] ?? 0) << 8) |
    (bytes[offset + 3] ?? 0)
  ) >>> 0
}

function writeU32BE(bytes: Uint8Array, offset: number, value: number): void {
  bytes[offset] = (value >>> 24) & 0xff
  bytes[offset + 1] = (value >>> 16) & 0xff
  bytes[offset + 2] = (value >>> 8) & 0xff
  bytes[offset + 3] = value & 0xff
}

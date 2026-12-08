import { createConnection, type Socket } from "node:net"
import type { DaemonTransport } from "./transport.ts"
import { EventDispatcher, PendingOperations } from "./events.ts"
import { applyHistoryPage, controlOf, encodeFrame, fold, FrameReader, invalidateRanges, isSnapshotEvent, needsRestart, needsResync, normalizePage, type Control, type HistoryPage, type PageKind, type Snapshot } from "./protocol.ts"
import { ATTACH_TAIL_BYTES, ATTACH_TAIL_MESSAGES, LOADED_BYTES, PAGE_BYTES, PAGE_MESSAGES, trimLoaded } from "./history.ts"
import { ensureDaemon, killSession, socketPath } from "./paths.ts"
import { countFrames } from "./memlog.ts"

type ClientSocket = {
  write(data: Uint8Array): number | boolean
  end(): void
}

/**
 * Opt in to progress deltas, the lean sub-agent projection with its patches, and windowed
 * histories (snapshots carry only the tail). Old daemons ignore it.
 */
const ATTACH_SYNC = {
  progress_deltas: true,
  session_patch: true,
  history_window: { tail_messages: ATTACH_TAIL_MESSAGES, tail_bytes: ATTACH_TAIL_BYTES },
}

/** A `GetHistory` reply that has not come back. */
const HISTORY_TIMEOUT_MS = 10_000

/**
 * The shortest gap between two snapshot updates caused by streaming deltas: about one
 * renderer frame at 30 fps. The daemon sends a token every 8 ms while a reply streams; the
 * reply text is painted at most every `STREAM_PAINT_MS` anyway, so rendering the whole chat
 * per token only costs CPU.
 */
export const STREAM_FRAME_MS = 33

/**
 * A delta that only appends streamed text: reply tokens, reasoning tokens or a sub-agent's
 * live text. Its snapshot update may wait for the next frame; every other event is delivered
 * at once and delivers a waiting update first.
 */
export function isStreamDelta(event: unknown): boolean {
  if (!event || typeof event !== "object" || !("Delta" in event)) return false
  const delta = (event as { Delta: unknown }).Delta
  if (!delta || typeof delta !== "object") return false
  return "TokenAppended" in delta || "ReasoningAppended" in delta || "SubagentToken" in delta
}

export type DaemonLinkOptions = {
  /** Coalescing interval for streaming deltas; 0 delivers every delta at once. */
  streamFrameMs?: number
}

/** Where a history page starts: the range ending at `before`, or the one starting at `after`. */
export type HistoryAt = { before: number } | { after: number }
export type HistoryLimits = { maxMessages?: number; maxBytes?: number }
/** The loaded range a session must keep: the mounted window and its margins, absolute indexes. */
export type HistoryView = { keepFrom: number; keepTo: number }

type HistoryRequest = {
  resolve: (page: HistoryPage | null) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
  /** How the page joins the loaded range, or null to hand it back without storing it. */
  kind: PageKind | null
  key: string | null
}

export class DaemonLink {
  private socket: ClientSocket | null = null
  private reader = new FrameReader()
  private seq = -1
  /** A Resync is in flight; deltas until the next Snapshot would apply to a stale shadow. */
  private resyncing = false
  /** The daemon advertised `session_patch` in Hello. */
  sessionPatch = false
  /** The daemon advertised `history_window` in Hello: snapshots carry tails and `GetHistory` pages the rest. */
  historyWindow = false
  private history = new Map<string, HistoryRequest>()
  /** One stored request per session and direction. */
  private historyInFlight = new Map<string, Promise<HistoryPage | null>>()
  private views = new Map<string, HistoryView>()
  /** Hello asked for progress deltas before `connect()` assigned the socket; send it after Attach. */
  private progressDeltasPending = false
  private closed = false
  private detached = false
  private restarting = false
  private helloResolve: ((version: string | null) => void) | null = null
  readonly events = new EventDispatcher()
  readonly operations = new PendingOperations()
  menuVersion = 0

  snap: Snapshot | null = null
  /** See `STREAM_FRAME_MS`. */
  streamFrameMs: number
  /** When `onUpdate` last ran (performance.now()). */
  private notifiedAt = Number.NEGATIVE_INFINITY
  /** A streaming update waiting for its frame; it delivers `this.snap` as it is then. */
  private streamTimer: ReturnType<typeof setTimeout> | null = null

  constructor(
    private readonly onUpdate: (snap: Snapshot | null) => void,
    private readonly onControl: (control: Control) => void,
    private readonly transport?: DaemonTransport,
    options: DaemonLinkOptions = {},
  ) {
    this.streamFrameMs = options.streamFrameMs ?? STREAM_FRAME_MS
    this.events.on("MenuCapabilities", ({ version, usage_reader }) => { this.menuVersion = version; this.usageReader = !!usage_reader && (!this.transport?.remote || !!this.transport.usage); if (this.usageReader) this.send({ SetUsageReader: { enabled: true } }) })
    this.events.on("MenuResult", (result) => {
      const matched = this.operations.complete(result)
      if (matched && result.exit && !result.error) {
        this.detach()
        this.onControl({ kind: "exit" })
      }
    })
  }

  async start(sessionId: string): Promise<void> {
    await this.attach(sessionId, false)
  }

  send(request: unknown): void {
    if (!this.socket || this.closed || this.detached) return
    this.socket.write(encodeFrame(request))
  }

  async sendMenu(mode: string, action: import("./modes/actions.ts").MenuAction): Promise<string | null> {
    if (!this.socket || this.closed || this.detached) return "Not connected"
    if (this.menuVersion < 1) return "This daemon needs menu protocol v1. Restart the session daemon with the current Koma build."
    const request_id = crypto.randomUUID()
    const pending = this.operations.wait(request_id)
    this.send({ Menu: { request_id, mode, action } })
    return pending
  }

  /** Correlated composer flush; unrelated key Acks cannot submit stale text. */
  async sendTracked(request: unknown): Promise<string> {
    if (!this.socket || this.closed || this.detached) return "not connected"
    if (this.menuVersion < 1) return "This daemon needs the current menu protocol. Restart it to enable editable inputs."
    if (!request || typeof request !== "object" || !("ReplaceInput" in request)) return "unsupported tracked operation"
    const request_id = crypto.randomUUID()
    const pending = this.operations.wait(request_id)
    this.send({ ReplaceInputTracked: { request_id, ...(request as { ReplaceInput: { text: string; cursor: number } }).ReplaceInput } })
    return (await pending) ?? "ack"
  }

  /**
   * Load a page of `sessionId`'s history into the held snapshot: older (`before` its base),
   * newer (`after` its end) or the tail (`before` its total, replacing the range). Resolves
   * the page once it is stored and `onUpdate` has run, or null when it could not be stored
   * (another epoch, not adjacent any more, nothing there, or a daemon without paging).
   * One request per session, direction and epoch is in flight; a second call shares it.
   * Rejects when the connection closes or the daemon does not answer in time.
   */
  fetchHistory(sessionId: string, at: HistoryAt, limits: HistoryLimits = {}): Promise<HistoryPage | null> {
    const session = this.snap?.sessions.find((row) => row.id === sessionId)
    if (!session || !this.historyWindow || session.epoch <= 0) return Promise.resolve(null)
    const kind: PageKind = "after" in at ? "newer" : at.before >= session.total ? "tail" : "older"
    // Per epoch: after a rewind a new request must not share the replaced history's page.
    const key = `${sessionId}:${kind === "newer" ? "newer" : "older"}:${session.epoch}`
    const running = this.historyInFlight.get(key)
    if (running) return running
    // The tail replaces the whole range, so it is as long as a snapshot's tail.
    const sized = kind === "tail" ? { maxMessages: ATTACH_TAIL_MESSAGES, maxBytes: ATTACH_TAIL_BYTES, ...limits } : limits
    return this.requestHistory(sessionId, at, sized, kind, key)
  }

  /** One page of history handed back without storing it (the `/select` transcript copy). */
  readHistory(sessionId: string, at: HistoryAt, limits: HistoryLimits = {}): Promise<HistoryPage | null> {
    if (!this.historyWindow) return Promise.resolve(null)
    return this.requestHistory(sessionId, at, limits, null, null)
  }

  /**
   * The window `sessionId` shows, so trimming keeps it. Without a view a session keeps
   * its newest messages. Trims the held snapshot at once when that frees anything.
   */
  setView(sessionId: string, view: HistoryView | null): void {
    const prev = this.views.get(sessionId)
    if (view) {
      if (prev && prev.keepFrom === view.keepFrom && prev.keepTo === view.keepTo) return
      this.views.set(sessionId, view)
    } else if (prev) this.views.delete(sessionId)
    else return
    const trimmed = this.trim(this.snap)
    if (trimmed !== this.snap) {
      this.snap = trimmed
      this.notify()
    }
  }

  /** Deliver the held snapshot now, replacing a waiting streaming update. */
  private notify(): void {
    this.cancelStream()
    this.notifiedAt = performance.now()
    this.onUpdate(this.snap)
  }

  /** Deliver a waiting streaming update before anything that follows it. */
  private flushStream(): void {
    if (this.streamTimer) this.notify()
  }

  private cancelStream(): void {
    if (!this.streamTimer) return
    clearTimeout(this.streamTimer)
    this.streamTimer = null
  }

  /** A streaming delta changed the snapshot: deliver it at most once per `streamFrameMs`. */
  private notifyStream(): void {
    if (this.streamTimer) return
    const wait = this.streamFrameMs - (performance.now() - this.notifiedAt)
    if (wait <= 0) {
      this.notify()
      return
    }
    this.streamTimer = setTimeout(() => {
      this.streamTimer = null
      if (this.closed || this.detached || this.restarting) return
      this.notify()
    }, wait)
  }

  private requestHistory(sessionId: string, at: HistoryAt, limits: HistoryLimits, kind: PageKind | null, key: string | null): Promise<HistoryPage | null> {
    if (!this.socket || this.closed || this.detached) return Promise.resolve(null)
    const request_id = crypto.randomUUID()
    let resolve!: (page: HistoryPage | null) => void
    let reject!: (error: Error) => void
    const promise = new Promise<HistoryPage | null>((ok, fail) => { resolve = ok; reject = fail })
    const timer = setTimeout(() => this.settleHistory(request_id, new Error("Timed out waiting for history from the daemon.")), HISTORY_TIMEOUT_MS)
    this.history.set(request_id, { resolve, reject, timer, kind, key })
    // Registered before sending: a transport may answer within `send`.
    if (key) this.historyInFlight.set(key, promise)
    this.send({
      GetHistory: {
        request_id,
        session_id: sessionId,
        ...("before" in at ? { before: at.before } : { after: at.after }),
        max_messages: limits.maxMessages ?? PAGE_MESSAGES,
        max_bytes: limits.maxBytes ?? PAGE_BYTES,
      },
    })
    return promise
  }

  /** Finish one history request with a page, or fail it with `error`. */
  private settleHistory(requestId: string, outcome: HistoryPage | Error): void {
    const request = this.history.get(requestId)
    if (!request) return
    this.history.delete(requestId)
    clearTimeout(request.timer)
    if (request.key) this.historyInFlight.delete(request.key)
    if (outcome instanceof Error) {
      request.reject(outcome)
      return
    }
    if (!request.kind) {
      request.resolve(outcome)
      return
    }
    const stored = applyHistoryPage(this.snap, outcome, request.kind)
    if (!stored) {
      request.resolve(null)
      return
    }
    // The reader is heading into this page: the view reported before it landed must not
    // trim it away again, so the kept range reaches over it.
    const id = outcome.session_id
    const view = this.views.get(id)
    if (view && request.kind !== "tail") {
      const pageEnd = outcome.from_index + outcome.messages.length
      this.views.set(id, request.kind === "older"
        ? { keepFrom: Math.min(view.keepFrom, outcome.from_index), keepTo: view.keepTo }
        : { keepFrom: view.keepFrom, keepTo: Math.max(view.keepTo, pageEnd) })
    }
    this.snap = this.trim(stored)
    this.notify()
    request.resolve(outcome)
  }

  /** Fail every history request in flight: the connection that would answer it is gone. */
  private dropHistory(reason: string): void {
    for (const id of [...this.history.keys()]) this.settleHistory(id, new Error(reason))
  }

  /**
   * Keep each windowed session's loaded range within `LOADED_BYTES` around its view.
   * A session whose messages are those `since` already held was trimmed then.
   */
  private trim(snap: Snapshot | null, since: Snapshot | null = null): Snapshot | null {
    if (!snap) return snap
    let changed = false
    const sessions = snap.sessions.map((session) => {
      if (session.epoch <= 0) return session
      if (since?.sessions.some((row) => row.id === session.id && row.messages === session.messages)) return session
      const end = session.base + session.messages.length
      const view = this.views.get(session.id) ?? { keepFrom: end, keepTo: end }
      const next = trimLoaded(session, view.keepFrom, view.keepTo, LOADED_BYTES)
      if (next !== session) changed = true
      return next
    })
    return changed ? { ...snap, sessions } : snap
  }

  private async attach(sessionId: string, restarted: boolean): Promise<void> {
    if (!this.transport?.remote) await ensureDaemon(sessionId)
    if (this.closed) return
    const hello = this.expectHello()
    await this.connect(sessionId)
    const version = await hello
    if (this.transport?.remote) return
    if (!needsRestart(version, process.env.KOMA_BUILD, restarted) || this.closed) return
    this.restarting = true
    this.dropSocket()
    this.snap = null
    this.notify()
    await killSession(sessionId)
    this.restarting = false
    if (this.closed) return
    await this.attach(sessionId, true)
  }

  onDisconnect: (() => void) | null = null
  usageReader = false

  private expectHello(): Promise<string | null> {
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        if (this.helloResolve) {
          this.helloResolve = null
          resolve(null)
        }
      }, 2000)
      this.helloResolve = (version) => {
        clearTimeout(timer)
        this.helloResolve = null
        resolve(version)
      }
    })
  }

  private async connect(sessionId: string): Promise<void> {
    this.usageReader = false
    this.reader = new FrameReader()
    this.seq = -1
    this.resyncing = false
    this.progressDeltasPending = false
    if (this.transport) {
      await this.transport.open(sessionId, (data) => this.onData(data), () => this.onClose(), (error) => this.fail(error))
      if (this.closed || this.detached) { this.transport.end(); return }
      this.socket = this.transport
      this.send({ Attach: { foreground_id: null, cwd: null, sync: ATTACH_SYNC } })
      this.flushProgressDeltas()
      this.send("GetMenuCapabilities")
      return
    }
    const socket = await new Promise<Socket>((resolve, reject) => {
      const connection = createConnection({ path: socketPath(sessionId) })
      let connected = false
      connection.once("connect", () => { connected = true; resolve(connection) })
      connection.on("data", (data: Buffer) => this.onData(data))
      connection.on("error", (error) => { if (connected) this.fail(error); else reject(error) })
      connection.once("close", () => { if (connected) this.onClose() })
    })
    if (this.closed) {
      socket.end()
      return
    }
    this.socket = socket
    this.send({
      Attach: { foreground_id: null, cwd: process.cwd(), sync: ATTACH_SYNC },
    })
    this.flushProgressDeltas()
    this.send("GetMenuCapabilities")
  }

  private flushProgressDeltas(): void {
    if (!this.progressDeltasPending) return
    this.progressDeltasPending = false
    this.send({ SetProgressDeltas: { enabled: true } })
  }

  private dropSocket(): void {
    this.cancelStream()
    this.helloResolve?.(null)
    this.dropHistory("The daemon connection closed.")
    const socket = this.socket
    this.socket = null
    try {
      socket?.end()
    } catch {
      // The restart is about to kill the process anyway.
    }
  }

  detach(): void {
    if (this.detached) return
    this.cancelStream()
    this.helloResolve?.(null)
    this.operations.close()
    this.dropHistory("The daemon connection closed.")
    this.detached = true
    this.closed = true
    try {
      this.sendRaw("Detach")
    } catch {
      // The daemon drops us on a closed socket either way.
    }
    try {
      this.socket?.end()
    } catch {
      // Already gone.
    }
    this.socket = null
  }

  private sendRaw(request: unknown): void {
    this.socket?.write(encodeFrame(request))
  }

  private onData(data: Uint8Array | Buffer): void {
    let frames: unknown[]
    try {
      frames = this.reader.push(data instanceof Uint8Array ? data : new Uint8Array(data))
    } catch (error) {
      this.fail(error)
      return
    }
    countFrames(data.length, frames)
    for (const frame of frames) this.onFrame(frame)
  }

  private onFrame(frame: unknown): void {
    if (this.closed || this.detached) return
    if (!frame || typeof frame !== "object") return
    const envelope = frame as { seq?: number; event?: unknown }
    if (typeof envelope.seq === "number") {
      if (this.seq >= 0 && envelope.seq !== this.seq + 1) this.send("Resync")
      this.seq = envelope.seq
    }
    const event = envelope.event
    const stream = isStreamDelta(event)
    const historyPage = !!event && typeof event === "object" && "HistoryPage" in event
    // Anything else is delivered in order after the streamed text before it. An Ack changes
    // nothing, and a stored history page delivers the held snapshot itself.
    if (!stream && !historyPage && event !== "Ack") {
      this.flushStream()
      if (this.closed || this.detached) return
    }
    this.events.dispatch(event)
    if (this.detached || this.closed) return
    if (event && typeof event === "object" && "Hello" in (event as object)) {
      const hello = (event as { Hello?: { version?: string; capabilities?: unknown } }).Hello ?? {}
      this.sessionPatch = Array.isArray(hello.capabilities) && hello.capabilities.includes("session_patch")
      this.historyWindow = Array.isArray(hello.capabilities) && hello.capabilities.includes("history_window")
      // A new connection: nothing loaded before it may merge with its snapshots.
      this.dropHistory("The daemon connection was replaced.")
      this.snap = invalidateRanges(this.snap)
      if (Array.isArray(hello.capabilities) && hello.capabilities.includes("session_progress")) {
        if (this.socket) this.send({ SetProgressDeltas: { enabled: true } })
        else this.progressDeltasPending = true
      }
      this.helloResolve?.(String(hello.version ?? ""))
      return
    }
    if (event === "Ack") return
    if (historyPage) {
      const page = normalizePage((event as { HistoryPage: unknown }).HistoryPage)
      if (page) this.settleHistory(page.request_id, page)
      return
    }
    if (isSnapshotEvent(event)) this.resyncing = false
    else if (event && typeof event === "object" && "Delta" in event) {
      if (this.resyncing) return
      if (needsResync(this.snap, event)) {
        this.resyncing = true
        this.send("Resync")
        return
      }
    }
    const control = controlOf(event)
    if (control.kind !== "frame") {
      this.onControl(control)
      if (control.kind === "home" || control.kind === "new" || control.kind === "open" || control.kind === "update" || control.kind === "secure" || control.kind === "ultra") return
    }
    const next = this.trim(fold(this.snap, event), this.snap)
    if (next !== this.snap) {
      this.snap = next
      if (stream) this.notifyStream()
      else this.notify()
    }
  }

  private onClose(): void {
    if (this.detached || this.restarting || this.closed) return
    this.fail(new Error(this.menuVersion ? "daemon closed the connection" : "The daemon does not support terminal menu protocol v1. Update the host daemon, then reconnect."))
  }

  private fail(error: unknown): void {
    if (this.detached || this.restarting || this.closed) return
    const text = error instanceof Error ? error.message : String(error)
    this.cancelStream()
    this.closed = true
    this.operations.close(text)
    this.onDisconnect?.()
    this.dropSocket()
    this.onControl({ kind: "disconnect", text })
  }
}

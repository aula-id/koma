import { useContext, useEffect, useRef, useState, useSyncExternalStore } from "react"
import type { BoxRenderable, ScrollBoxRenderable } from "@opentui/core"
import { UsageContext } from "../usage-reader.ts"
import { useKeyboard, useRenderer } from "@opentui/react"
import { scrollbars, type Theme } from "../theme.ts"
import { Action, InputSuspendedContext } from "./bits.tsx"
import { num, rec, rows, str, type Rec } from "./read.ts"

export function money(value: number): string {
  if (!Number.isFinite(value)) return "$0.0000"
  if (Math.abs(value) >= 100) return `$${value.toFixed(2)}`
  return `$${value.toFixed(4)}`
}

/** Amounts that share a column share a precision: 4 decimals while the largest is under 100, else 2. Right-aligned. */
export function moneyColumn(values: number[]): string[] {
  const max = Math.max(0, ...values.map(v => Number.isFinite(v) ? Math.abs(v) : 0))
  const digits = max >= 100 ? 2 : 4
  const out = values.map(v => `$${(Number.isFinite(v) ? v : 0).toFixed(digits)}`)
  const w = Math.max(0, ...out.map(o => o.length))
  return out.map(o => o.padStart(w))
}

export function groupInt(value: number): string {
  const n = Math.round(value)
  const sign = n < 0 ? "-" : ""
  return sign + String(Math.abs(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
}

export function pct(part: number, whole: number): string {
  if (!(whole > 0)) return "0.0%"
  return `${((part / whole) * 100).toFixed(1)}%`
}

/** Sum a long ledger into the columns that fit the screen, keeping time order. */
export function fitSeries(values: number[], epochs: number[], maxCols: number): { values: number[]; epochs: number[] } {
  const cols = Math.max(1, maxCols)
  if (values.length <= cols) return { values, epochs }
  const outValues: number[] = []
  const outEpochs: number[] = []
  for (let i = 0; i < cols; i++) {
    const start = Math.floor((i * values.length) / cols)
    const end = Math.floor(((i + 1) * values.length) / cols)
    let sum = 0
    for (let j = start; j < end; j++) sum += values[j] ?? 0
    outValues.push(sum)
    outEpochs.push(epochs[start] ?? 0)
  }
  return { values: outValues, epochs: outEpochs }
}

/** One glyph per column, from the top row down. The tallest value is a full bar. */
export function chartCells(values: number[], rows: number): string[][] {
  const height = Math.max(1, rows)
  const max = Math.max(0, ...values)
  return values.map((value) => {
    const filled = max <= 0 || value <= 0 ? 0 : Math.max(1, Math.round((value / max) * height))
    return Array.from({ length: height }, (_, row) => (height - 1 - row < filled ? "█" : " "))
  })
}

export function barLine(value: number, max: number, width: number): string {
  const size = Math.max(1, width)
  if (!(max > 0) || value <= 0) return "·".repeat(size)
  const filled = Math.max(1, Math.min(size, Math.round((value / max) * size)))
  return `${"█".repeat(filled)}${"·".repeat(size - filled)}`
}

export type Period = { start: number; end: number; cost: number; tokens: number; future: boolean }
export function periods(buckets: Rec[], start: number, end: number, step: number, offset: number, now: number): Period[] {
  const first = Math.floor((start + offset) / step) * step - offset
  const byTime = new Map(buckets.map(b => [num(b.bucket_epoch), b]))
  const result: Period[] = []
  for (let epoch = first; epoch < end; epoch += step) {
    const row = byTime.get(epoch)
    result.push({ start: Math.max(start, epoch), end: Math.min(end, epoch + step), cost: num(row?.cost), tokens: num(row?.tokens), future: epoch > now })
  }
  return result
}
export function foldPeriods(points: Period[], count: number): Period[] {
  count = Math.max(1, count)
  if (points.length <= count) return points
  return Array.from({ length: count }, (_, i) => {
    const group = points.slice(Math.floor(i * points.length / count), Math.floor((i + 1) * points.length / count))
    return { start: group[0]!.start, end: group.at(-1)!.end, cost: group.reduce((s, p) => s + p.cost, 0), tokens: group.reduce((s, p) => s + p.tokens, 0), future: group.every(p => p.future) }
  })
}
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
function local(epoch: number, offset: number) {
  const d = new Date((epoch + offset) * 1000)
  return { year: d.getUTCFullYear(), month: MONTHS[d.getUTCMonth()]!, day: d.getUTCDate(), weekday: WEEKDAYS[d.getUTCDay()]!, clock: d.toISOString().slice(11, 16) }
}
/** A daily bucket: `Tue Dec 8` (axis: `Dec 8`). The year shows only when it differs from `year`. */
export function dayStamp(epoch: number, offset: number, weekday = true, year?: number): string {
  const t = local(epoch, offset)
  return `${weekday ? `${t.weekday} ` : ""}${t.month} ${t.day}${year != null && t.year !== year ? ` ${t.year}` : ""}`
}
/** A time of day on a date: `Dec 8 14:00`. Hourly buckets and the collection time use it. */
export function hourStamp(epoch: number, offset: number): string {
  const t = local(epoch, offset)
  return `${t.month} ${t.day} ${t.clock}`
}
/** The period line names the highlighted bucket, not the range: `Day Tue Dec 8`, `Hour Dec 8 14:00–15:00`, or a folded `Selected` span. */
export function periodLabel(p: { start: number; end: number }, offset: number, daily: boolean, year?: number): string {
  if (daily) return `Day ${dayStamp(p.start, offset, true, year)}`
  const clock = local(p.end, offset).clock
  if (p.end - p.start < 60) return `Hour ${hourStamp(p.start, offset)}`
  if (p.end - p.start <= 3600) return `Hour ${hourStamp(p.start, offset)}–${clock}`
  const sameDay = dayStamp(p.start, offset) === dayStamp(p.end - 1, offset)
  return `Selected ${hourStamp(p.start, offset)} – ${sameDay ? clock : hourStamp(p.end, offset)}`
}

export type BarItem = { id: string; label: string }
export type BarSegment = { id: string; items: BarItem[] }
/** Below this board width the header merges each choice group into one segment and Back moves to the status row. */
export const COMPACT_HEADER = 95
/** Header segments for the board width. `back` is false when Back (esc) lives in the status row instead. */
export function headerSegments(width: number, session: boolean): { segments: BarSegment[]; join: string; back: boolean } {
  const wide = width >= COMPACT_HEADER
  const scope: BarSegment = { id: "scope", items: [{ id: "global", label: "Global" }, { id: "session", label: "Session (tab)" }] }
  const ranges: BarSegment[] = session ? [] : wide
    ? [{ id: "today", items: [{ id: "today", label: "Today (1)" }] }, { id: "week", items: [{ id: "week", label: "Week (2)" }] }, { id: "year", items: [{ id: "year", label: "Year (3)" }] }]
    : [{ id: "range", items: [{ id: "today", label: "Today" }, { id: "week", label: "Week" }, { id: "year", label: "Year (1-3)" }] }]
  const metric: BarSegment = { id: "metric", items: [{ id: "cost", label: "Cost" }, { id: "tokens", label: "Tokens (m)" }] }
  const back: BarSegment[] = wide ? [{ id: "back", items: [{ id: "back", label: "Back (esc)" }] }] : []
  return { segments: [scope, ...ranges, metric, ...back], join: wide ? "·" : "/", back: wide }
}
/** Columns a segment takes: each Action pads its label by one cell per side, joined by a one-cell glyph. */
export function segmentWidth(segment: BarSegment): number {
  return segment.items.reduce((sum, item) => sum + Bun.stringWidth(item.label) + 2, 0) + segment.items.length - 1
}
/** Pack segments into rows left to right with a one-cell `|` between them; a row never ends in a separator. */
export function packSegments(widths: number[], room: number): number[][] {
  const rows: number[][] = []
  let used = 0
  widths.forEach((w, i) => {
    const row = rows.at(-1)
    if (row && used + 1 + w <= room) { row.push(i); used += 1 + w } else { rows.push([i]); used = w }
  })
  return rows
}

export type BoardFit = { barRows: number; legend: boolean; table: "box" | "line"; roles: "block" | "line" }
/**
 * Fit the chart and the Models panel into the measured scroll body. Side by side the chart only shrinks.
 * Stacked, the whole Models box must fit under the chart (shrinking the chart, then folding the roles
 * block to one line); a long table (more than 3 models) is a scroll list and needs only 3 visible rows.
 * Otherwise Models becomes one summary line, so the panel is never a box cut at the bottom edge.
 */
const MAX_BAR_ROWS = 16
/** A full-size chart takes the spare rows of a tall body, up to a cap; a shrunk chart stays as chosen. */
const grow = (barRows: number, spare: number) => barRows < 5 ? barRows : Math.max(5, Math.min(MAX_BAR_ROWS, barRows + spare))
export function boardFit({ body, side, year, session, loading, models, narrow }: { body: number; side: boolean; year: boolean; session: boolean; loading: boolean; models: number; narrow: boolean }): BoardFit {
  const charts = year ? [{ barRows: 5, legend: true, h: 11 }, { barRows: 5, legend: false, h: loading ? 11 : 10 }] : [5, 3, 2].map(barRows => ({ barRows, legend: true, h: barRows + 4 }))
  if (side) {
    const c = charts.find(c => c.h <= body) ?? charts.at(-1)!
    return { barRows: year ? c.barRows : c.barRows < 5 ? c.barRows : Math.max(c.barRows, body - 4), legend: c.legend, table: "box", roles: "block" }
  }
  const content = loading ? 4 : 1 + (models ? models * (narrow ? 2 : 1) : 1)
  const roleOptions = session || loading ? [["block", 0]] as const : [["block", 3], ["line", 1]] as const
  for (const c of charts) for (const [roles, h] of roleOptions) {
    if (c.h + 2 + content + h <= body) return { barRows: year ? c.barRows : grow(c.barRows, body - (c.h + 2 + content + h)), legend: c.legend, table: "box", roles }
  }
  if (models > 3) {
    const c = charts.find(c => c.h + 2 + 1 + 3 * (narrow ? 2 : 1) <= body) ?? charts.at(-1)!
    return { barRows: c.barRows, legend: c.legend, table: "box", roles: "line" }
  }
  const lines = session ? 1 : 2
  const c = charts.find(c => c.h + lines <= body) ?? charts.at(-1)!
  return { barRows: c.barRows, legend: c.legend, table: "line", roles: "line" }
}

export function UsageBoard({ body, theme, send = () => {} }: { body: Rec; theme: Theme; send?: (request: unknown) => void }) {
  const renderer = useRenderer()
  const ref = useRef<BoxRenderable | null>(null)
  const scroll = useRef<ScrollBoxRenderable | null>(null)
  const [width, setWidth] = useState(Math.max(1, renderer.width - 4))
  const [height, setHeight] = useState(renderer.height)
  const [measured, setMeasured] = useState<number | null>(null)
  useEffect(() => {
    const read = () => {
      const next = Math.max(1, Math.floor(ref.current?.width ?? renderer.width)); setWidth(current => current === next ? current : next)
      const rows = renderer.height; setHeight(current => current === rows ? current : rows)
      const inner = scroll.current ? Math.max(0, Math.floor(scroll.current.height)) : null; setMeasured(current => current === inner ? current : inner)
    }
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])
  const suspended = useContext(InputSuspendedContext)
  const context = useContext(UsageContext)
  const empty = useRef({ result: null, refreshing: false, error: "", missing: false }).current
  const state = useSyncExternalStore(context?.reader.subscribe ?? (() => () => {}), () => context?.reader.state ?? empty)
  const session = body.view === "session", range = str(body.range).toLowerCase() || "today"
  const metric = body.metric === "tokens" ? "tokens" : "cost"
  useEffect(() => {
    context?.reader.select({ scope: session ? "session" : "global", range, session_uuid: context.session })
    return () => context?.reader.select(null)
  }, [context?.reader, context?.session, session, range])
  const result = state.result && state.result.scope === (session ? "session" : "global") && state.result.range === range && state.result.session_uuid === context?.session ? state.result : null
  const data = rec(context ? result?.data : body.data)
  const models = rows(session ? data.session_models : data.top_models), heat = rows(session ? data.session_hourly : data.heatmap_buckets)
  const totals = session && !context ? {
    cost: models.reduce((s, r) => s + num(r.total_cost), 0), calls: num(data.session_calls),
    tokens_in: models.reduce((s, r) => s + num(r.tokens_in), 0), tokens_cached: models.reduce((s, r) => s + num(r.tokens_cached), 0), tokens_out: models.reduce((s, r) => s + num(r.tokens_out), 0),
  } : rec(data.totals)
  const loading = !!context && !result
  const loadingErr = loading && !!state.error
  const cost = num(totals.cost), calls = num(totals.calls), input = num(totals.tokens_in), cached = num(totals.tokens_cached), output = num(totals.tokens_out)
  const offset = result?.utc_offset ?? -new Date().getTimezoneOffset() * 60, now = result?.collected_at ?? Date.now() / 1000
  const thisYear = local(now, offset).year
  const midnight = Math.floor((now + offset) / 86400) * 86400 - offset
  const start = result?.window_start ?? (session ? num(heat[0]?.bucket_epoch) || midnight : range === "today" ? midnight : now - (range === "week" ? 7 : 365) * 86400)
  const end = result?.window_end ?? (range === "today" && !session ? midnight + 86400 : now + 1)
  const year = !session && range === "year", side = width >= 116 && !year, chartWidth = side ? Math.floor((width - 1) * .4) : width - 1
  const daily = year || !session && range === "week"
  const points = periods(heat, start, end, daily ? 86400 : 3600, offset, now)
  const series = session ? foldPeriods(points, chartWidth - 4) : points
  const key = (code: unknown) => { if (!suspended) send({ SendKey: { code, mods: 0 } }) }
  const header = headerSegments(width, session)
  const headerRows = packSegments(header.segments.map(segmentWidth), width)
  const live = rec(body.session_totals), showLive = session && !!body.session_totals
  // Until the scroll body is measured, estimate it: everything else on the screen is fixed height.
  const bodyRows = measured ?? Math.max(1, height - 11 - headerRows.length - (showLive ? 1 : 0) - (width < 75 ? 1 : 0))
  const tableWidth = side ? width - chartWidth - 3 : width - 3
  const fit = boardFit({ body: bodyRows, side, year, session, loading, models: models.length, narrow: tableWidth < 85 })
  const barRows = fit.barRows
  const selectionKey = `${session}/${range}`
  const selections = useRef(new Map<string, number>())
  const [, redraw] = useState(0)
  const selectedAt = selections.current.get(selectionKey)
  let selected = series.findIndex(p => selectedAt != null && selectedAt >= p.start && selectedAt < p.end)
  if (selected < 0) selected = selectedAt != null && selectedAt < (series[0]?.start ?? 0) ? 0 : Math.max(0, series.findLastIndex(p => !p.future))
  const point = series[selected]
  if (point && selectedAt == null && (!context || result)) selections.current.set(selectionKey, point.start)
  const wantScroll = useRef(true)
  const selectAt = (index: number) => {
    const p = series[Math.max(0, Math.min(series.length - 1, index))]
    if (p) { selections.current.set(selectionKey, p.start); wantScroll.current = true; redraw(n => n + 1) }
  }
  const selectedWeekday = year && points[0] ? (selected + new Date((points[0].start + offset) * 1000).getUTCDay()) % 7 : 0
  const anchorId = year ? `usage-day-${selectedWeekday}` : "usage-marker"
  // Scroll only for the first load and for a selection the user made; layout shifts keep the reading position.
  useEffect(() => {
    if (loading || !wantScroll.current) return
    wantScroll.current = false
    scroll.current?.scrollChildIntoView(anchorId)
  })
  useKeyboard(key => {
    if (suspended || key.eventType === "release") return
    const delta = key.name === "left" ? year ? -7 : -1 : key.name === "right" ? year ? 7 : 1 : year && key.name === "up" ? -1 : year && key.name === "down" ? 1 : 0
    if (delta) { key.preventDefault(); selectAt(selected + delta) }
    if (key.name === "home") { key.preventDefault(); selectAt(0) }
    if (key.name === "end") { key.preventDefault(); selectAt(series.findLastIndex(p => !p.future)) }
    if (key.name === "pageup" || key.name === "pagedown") { key.preventDefault(); scroll.current?.scrollBy(key.name === "pageup" ? -1 : 1, "viewport") }
    if (key.name === "r") context?.reader.refresh()
  })
  const role = rec(data.role_split)
  const roleAmounts = moneyColumn([num(role.main_cost), num(role.sub_cost)])
  const roleParts = [["Main", "main"], ["Subagents", "sub"]].map(([label, roleKey], i) => ({ label: label!, roleKey: roleKey!, calls: groupInt(num(role[`${roleKey}_calls`])), amount: roleAmounts[i]!, share: pct(num(role[`${roleKey}_cost`]), cost) }))
  const rolesFull = ` · ${roleParts.map(r => `${r.label} ${r.calls} calls ${r.amount.trim()} ${r.share}`).join(" · ")}`
  // Narrow boards drop the call counts before the line would be cut.
  const rolesText = Bun.stringWidth(`Roles${rolesFull}`) <= width - 3 ? rolesFull : ` · ${roleParts.map(r => `${r.label} ${r.amount.trim()} ${r.share}`).join(" · ")}`
  const rolesLine = <text fg={theme.fg} wrapMode="none"><span fg={theme.accent}>Roles</span>{rolesText}</text>
  const placeholder = (height: number, message?: string) => <box height={height} flexShrink={0} alignItems="center" justifyContent="center" flexDirection="column">
    <text fg={theme.dim} wrapMode="none">{message ?? (loadingErr ? "Ledger unavailable" : "Loading ledger…")}</text>
  </box>
  const chart = <box border borderStyle="rounded" borderColor={theme.dim} title={` Activity / ${year ? "Year" : session ? "Session lifetime" : range} `} flexDirection="column" flexShrink={0} paddingLeft={1} paddingRight={1} width={side ? chartWidth : "100%"} alignSelf="flex-start">
    {loading ? placeholder(year ? 9 : barRows + 2) : year ? <Calendar points={points} offset={offset} width={chartWidth - 4} selected={selected} metric={metric} legend={fit.legend} theme={theme} onSelect={selectAt} /> : <Bars rows={barRows} points={series} selected={selected} offset={offset} daily={daily} width={chartWidth - 4} metric={metric} theme={theme} onSelect={selectAt} />}
  </box>
  const modelValue = (r: Rec) => metric === "cost" ? num(r.total_cost) : num(r.tokens_in) + num(r.tokens_out)
  const metricTotal = metric === "cost" ? cost : input + output
  const top = models.reduce<Rec | null>((best, r) => !best || modelValue(r) > modelValue(best) ? r : best, null)
  const table = fit.table === "line" ? <box flexDirection="column" flexShrink={0} minWidth={0} paddingLeft={1}>
    <text fg={theme.fg} wrapMode="none"><span fg={theme.accent}>Models</span>{loading ? " · —" : top ? ` · ${models.length} · top: ${str(top.model_id) || "unknown"} ${metric === "cost" ? money(num(top.total_cost)) : `${groupInt(modelValue(top))} tokens`} (${pct(modelValue(top), metricTotal)})` : " · 0 · none recorded"}</text>
    {!session && !loading ? rolesLine : null}
  </box> : <box border borderStyle="rounded" borderColor={theme.dim} title={loading ? " Models / — " : ` Models / ${models.length} `} flexDirection="column" flexGrow={side || year ? 1 : 0} alignSelf={side ? "stretch" : undefined} flexShrink={0} minWidth={0} paddingLeft={1} paddingRight={1}>
    {loading ? placeholder(4, "—") : <ModelTable models={models} width={tableWidth - 2} theme={theme} metric={metric} total={metricTotal} roles={session || fit.roles === "line" ? undefined : roleParts} />}
    {session || loading || fit.roles !== "line" ? null : rolesLine}
  </box>
  const onItem: Record<string, { primary: boolean; press: () => void }> = {
    global: { primary: !session, press: () => { if (session) key("Tab") } },
    session: { primary: session, press: () => { if (!session) key("Tab") } },
    ...Object.fromEntries(["today", "week", "year"].map((r, i) => [r, { primary: r === range, press: () => { if (r !== range) key({ Char: String(i + 1) }) } }])),
    cost: { primary: metric === "cost", press: () => { if (metric !== "cost") key({ Char: "m" }) } },
    tokens: { primary: metric === "tokens", press: () => { if (metric !== "tokens") key({ Char: "m" }) } },
    back: { primary: false, press: () => key("Esc") },
  }
  const status = !context ? "Snapshot refresh · older peer" : state.error ? `${state.result ? "Stale · " : ""}${state.error}` : !result ? "Loading ledger…" : state.refreshing ? "Refreshing…" : `Collected ${hourStamp(result.collected_at, offset)}`
  const zone = ` · UTC${offset >= 0 ? "+" : "−"}${Math.floor(Math.abs(offset) / 3600)}:${String(Math.abs(offset) / 60 % 60).padStart(2, "0")}`
  const statusRoom = width - 1 - (context ? (state.error ? "Retry (r)" : "Refresh (r)").length + 2 : 0) - (header.back ? 0 : "Back (esc)".length + 2)
  const periodText = point ? periodLabel(point, offset, daily, thisYear) : ""
  const periodValue = point ? `${money(point.cost)} · ${groupInt(point.tokens)} tokens${point.future ? " · future" : ""}` : ""
  return <box ref={ref} flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} minWidth={0}>
    {headerRows.map((row, r) => <box key={r} flexDirection="row" height={1} flexShrink={0}>
      {row.map((index, k) => {
        const segment = header.segments[index]!
        return <box key={segment.id} flexDirection="row" flexShrink={0}>
          {k ? <text fg={theme.dim}>|</text> : null}
          {segment.items.map((item, j) => <box key={item.id} flexDirection="row" flexShrink={0}>
            {j ? <text fg={theme.dim}>{header.join}</text> : null}
            <Action label={item.label} primary={onItem[item.id]!.primary} disabled={suspended} theme={theme} onPress={onItem[item.id]!.press} />
          </box>)}
        </box>
      })}
    </box>)}
    <box flexShrink={0} flexDirection="column" paddingLeft={1}>
      <text fg={theme.accent}>{loading ? "Summary · recorded — · — calls" : `Summary · recorded ${money(cost)} · ${groupInt(calls)} calls`}</text>
      <text fg={theme.fg}>{loading ? "In — · cached — (—) · out — · avg —/call" : `In ${groupInt(input)} · cached ${groupInt(cached)} (${pct(cached, input)}) · out ${groupInt(output)} · avg ${money(calls ? cost / calls : 0)}/call`}</text>
      {showLive ? <text fg={theme.dim}>{`Live session ${money(num(live.cost))} · ${groupInt(num(live.tokens_in) + num(live.tokens_out))} tokens · ledger updates after calls`}</text> : null}
    </box>
    <scrollbox ref={scroll} flexGrow={1} flexBasis={0} minHeight={0} scrollbarOptions={scrollbars(theme)}>
      <box flexDirection={side ? "row" : "column"} gap={0} flexShrink={0} minWidth={0} minHeight={(year || side) && fit.table === "box" ? bodyRows : undefined}>{chart}{table}</box>
    </scrollbox>
    <box height={width < 75 ? 2 : 1} flexShrink={0} flexDirection="column" paddingLeft={1}>
      <text fg={theme.fg} wrapMode="none">{loading ? "—" : point ? `${periodText}${width >= 75 ? `  ${periodValue}` : ""}` : "No recorded intervals"}</text>
      {width < 75 ? <text fg={theme.fg} wrapMode="none">{!loading && point ? periodValue : ""}</text> : null}
    </box>
    <box height={1} flexShrink={0} flexDirection="row" justifyContent="space-between">
      <box flexGrow={1} flexBasis={0} minWidth={0} paddingLeft={1}><text fg={state.error ? theme.warn : theme.dim} wrapMode="none">{result && !state.error && !state.refreshing && Bun.stringWidth(status + zone) <= statusRoom ? status + zone : status}</text></box>
      {context ? <Action label={state.error ? "Retry (r)" : "Refresh (r)"} theme={theme} onPress={context.reader.refresh} /> : null}
      {header.back ? null : <Action label="Back (esc)" disabled={suspended} theme={theme} onPress={() => key("Esc")} />}
    </box>
  </box>
}
/** Match the legacy chart's 33rd/66th/90th-percentile heat colors. */
export function heatLevels(values: number[]): number[] {
  const positive = values.filter(value => value > 0).sort((a, b) => a - b)
  const percentile = (percent: number) => positive[Math.floor((positive.length - 1) * percent / 100)] ?? 0
  const low = percentile(33), middle = percentile(66), high = percentile(90)
  return values.map(value => value <= 0 ? 0 : low >= high ? 2 : value <= low ? 1 : value <= middle ? 2 : value <= high ? 3 : 4)
}
function Bars({ rows, points, selected, width, offset, daily, metric, theme, onSelect }: { rows: number; points: Period[]; selected: number; width: number; offset: number; daily: boolean; metric: "cost" | "tokens"; theme: Theme; onSelect: (i: number) => void }) {
  const values = points.map(p => p[metric]), cells = chartCells(values, rows), levels = heatLevels(values)
  const start = Math.floor(selected * width / Math.max(1, points.length))
  const end = Math.floor((selected + 1) * width / Math.max(1, points.length))
  const markerWidth = Math.min(3, Math.max(1, width))
  const markerStart = Math.max(0, Math.min(width - markerWidth, Math.floor((start + end - markerWidth) / 2)))
  return <box flexDirection="column" flexShrink={0}>
    <box flexDirection="row" height={rows} flexShrink={0}>{points.map((p, i) => {
      const cellWidth = Math.max(1, Math.floor((i + 1) * width / points.length) - Math.floor(i * width / points.length))
      const color = p.future ? theme.dim : theme.heat[levels[i]!]!
      return <box key={p.start} width={cellWidth} height={rows} flexDirection="column" onMouseDown={() => onSelect(i)}>
        {cells[i]!.map((cell, row) => {
          const filled = !p.future && cell === "█"
          const glyph = p.future ? row === rows - 1 ? "·" : " " : cell === " " && row === rows - 1 ? "▁" : cell
          return <box key={row} height={1} flexShrink={0} backgroundColor={filled ? color : undefined}><text height={1} fg={color} bg={filled ? color : undefined}>{glyph.repeat(cellWidth)}</text></box>
        })}
      </box>
    })}</box>
    <text id="usage-marker" height={1} fg={theme.accent} wrapMode="none">{points.length ? " ".repeat(markerStart) + "^".repeat(markerWidth) : ""}</text>
    <box flexDirection="row" justifyContent="space-between"><text fg={theme.dim}>{points[0] ? daily ? dayStamp(points[0].start, offset, false) : hourStamp(points[0].start, offset) : "Empty"}</text><text fg={theme.dim}>{points.at(-1) ? daily ? dayStamp(points.at(-1)!.start, offset, false) : hourStamp(points.at(-1)!.end, offset) : ""}</text></box>
  </box>
}
/** Fill every available calendar column; narrow views follow the selected week. */
export function calendarColumns(weeks: number, width: number, selectedWeek: number) {
  const available = Math.max(1, Math.floor(width) - 4)
  const visible = Math.max(1, Math.min(weeks, available))
  const from = Math.min(Math.max(0, selectedWeek - visible + 1), Math.max(0, weeks - visible))
  const starts = Array.from({ length: visible }, (_, i) => Math.floor(i * available / visible))
  const widths = starts.map((start, i) => Math.floor((i + 1) * available / visible) - start)
  return { from, visible, starts, widths, available }
}
function Calendar({ points, selected, width, offset, metric, legend, theme, onSelect }: { points: Period[]; selected: number; width: number; offset: number; metric: "cost" | "tokens"; legend: boolean; theme: Theme; onSelect: (i: number) => void }) {
  const first = points[0]?.start ?? 0, weekday = new Date((first + offset) * 1000).getUTCDay(), weeks = Math.ceil((points.length + weekday) / 7)
  const { from, visible, starts, widths, available } = calendarColumns(weeks, width, Math.floor((selected + weekday) / 7))
  const max = Math.max(0, ...points.map(p => p[metric]))
  const labels = Array.from({ length: available }, () => " ")
  const months: { position: number; label: string }[] = []
  for (let i = 0; i < visible; i++) {
    const index = (from + i) * 7 - weekday
    const d = new Date(((points[index]?.start ?? first + index * 86400) + offset + 6 * 86400) * 1000)
    if (i === 0 && d.getUTCDate() <= 21 || d.getUTCDate() <= 7) {
      const month = d.toLocaleString("en", { month: "short", timeZone: "UTC" })
      const position = Math.max(0, Math.min(starts[i]!, labels.length - 3))
      months.push({ position, label: month })
    }
  }
  let lastDrawn = -Infinity
  for (let i = 0; i < months.length; i++) {
    const { position, label } = months[i]!
    // Omit a cramped partial first month rather than merging two month names.
    if (i === 0 && months[1] && months[1].position - position < 4) continue
    if (position - lastDrawn < 4) continue
    lastDrawn = position
    for (let j = 0; j < 3 && position + j < labels.length; j++) labels[position + j] = label[j]!
  }
  return <box flexDirection="column" flexShrink={0}>
    <text fg={theme.dim} wrapMode="none">{`    ${labels.join("")}`}</text>
    {Array.from({ length: 7 }, (_, day) => <box key={day} id={`usage-day-${day}`} flexDirection="row" height={1} flexShrink={0}>
      <text width={4} fg={theme.dim}>{["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][day]}</text>
      {Array.from({ length: visible }, (_, col) => {
        const index = (from + col) * 7 + day - weekday, p = points[index], cellWidth = widths[col]!
        const level = !p || p[metric] <= 0 || max <= 0 ? 0 : Math.max(1, Math.ceil(p[metric] / max * 4))
        return <box key={col} width={cellWidth} height={1} onMouseDown={() => { if (p) onSelect(index) }}><text bg={index === selected ? theme.selBg : p ? theme.heat[level] : undefined} fg={index === selected ? theme.selFg : theme.dim}>{index === selected ? "◆".padEnd(cellWidth) : !p ? (index < 0 ? " " : "·").repeat(cellWidth) : p.future ? "·".repeat(cellWidth) : " ".repeat(cellWidth)}</text></box>
      })}
    </box>)}
    {legend ? <text fg={theme.dim}>Less {theme.heat.map((color, i) => <span key={i} bg={color}>  </span>)} More{visible < weeks ? `  weeks ${from + 1}–${from + visible}/${weeks} ↔` : ""}</text> : null}
  </box>
}
export type RoleRow = { roleKey: string; label: string; calls: string; amount: string; share: string }
export function ModelTable({ models, width, metric, total, theme, roles }: { models: Rec[]; width: number; metric: "cost" | "tokens"; total: number; theme: Theme; roles?: RoleRow[] }) {
  const [selected, setSelected] = useState<string | null>(null), narrow = width < 85, nameWidth = Math.max(8, width - 69)
  const costs = moneyColumn(models.map(r => num(r.total_cost)))
  const callTexts = models.map(r => groupInt(num(r.call_count)))
  // One set of column widths serves the header, the model rows and the roles rows, so every figure sits under its label.
  const amountW = Math.max(4, ...costs.map(c => c.length), ...(roles ?? []).map(r => r.amount.trim().length))
  const callsW = Math.max(5, ...callTexts.map(c => c.length), ...(roles ?? []).map(r => r.calls.length))
  const shareW = 6
  const narrowRoom = Math.max(4, width - amountW - callsW - shareW - 3)
  const line = (name: string, amount: string, calls: string, share: string, row?: Rec) => narrow
    ? `${pad(name, narrowRoom)} ${amount.padStart(amountW)} ${calls.padStart(callsW)} ${share.padStart(shareW)}`
    : `${pad(name, nameWidth)} ${amount.padStart(11)} ${pad(calls, 7)} ${pad(row ? groupInt(num(row.tokens_in)) : "", 12)} ${pad(row ? groupInt(num(row.tokens_cached)) : "", 12)} ${pad(row ? groupInt(num(row.tokens_out)) : "", 12)} ${share}`
  return <box flexDirection="column" flexShrink={0} minWidth={0}>
    <text fg={theme.dim} wrapMode="none">{narrow ? line("Model", "Cost", "Calls", "Share") : `${pad("Model", nameWidth)} ${"Cost".padStart(11)} ${pad("Calls", 7)} ${pad("Input", 12)} ${pad("Cached", 12)} ${pad("Output", 12)} Share`}</text>
    {!models.length ? <text fg={theme.dim}>No model usage recorded.</text> : models.map((row, i) => {
      const name = str(row.model_id) || "unknown", value = metric === "cost" ? num(row.total_cost) : num(row.tokens_in) + num(row.tokens_out)
      // The whole name is shown under a selected row only when the row had to cut it short; otherwise selecting moves nothing.
      const clipped = Bun.stringWidth(name) > (narrow ? narrowRoom : nameWidth)
      return <box key={`${name}/${i}`} flexDirection="column" flexShrink={0} backgroundColor={name === selected ? theme.selBg : undefined} onMouseDown={() => setSelected(name)}>
        <text fg={name === selected ? theme.selFg : theme.fg} wrapMode="none" selectable>{line(name, costs[i]!, callTexts[i]!, pct(value, total), row)}</text>
        {narrow ? <text fg={theme.dim} wrapMode="none">{`in ${groupInt(num(row.tokens_in))}  cached ${groupInt(num(row.tokens_cached))}  out ${groupInt(num(row.tokens_out))}`}</text> : null}
        {name === selected && clipped ? <text fg={theme.selFg} wrapMode="word" selectable>{name}</text> : null}
      </box>
    })}
    {roles ? <>
      <text fg={theme.accent}>Roles · share of all recorded cost</text>
      {roles.map(r => <text key={r.roleKey} fg={theme.fg} wrapMode="none">{line(r.label, r.amount.trim(), r.calls, r.share)}</text>)}
    </> : null}
  </box>
}
const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" })
function pad(value: string, width: number): string {
  const size = Bun.stringWidth(value)
  if (size <= width) return value + " ".repeat(width - size)
  let clipped = ""
  for (const { segment } of graphemes.segment(value)) {
    if (Bun.stringWidth(clipped + segment) > width - 1) break
    clipped += segment
  }
  return clipped + "…" + " ".repeat(Math.max(0, width - Bun.stringWidth(clipped) - 1))
}

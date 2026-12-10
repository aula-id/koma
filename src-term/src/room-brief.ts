/**
 * Reading a brief before saying yes (design §3.7). A brief has no size limit and ends up in a
 * system prompt, so the card always shows it in full: a brief taller than the card scrolls inside
 * it, and Yes is ignored until the last row has been on screen.
 *
 * Rows are plain text (no scrollbox, no markdown): the card mounts one text node however long the
 * brief is. The wrapped rows are made once per (brief, width) and dropped with the card.
 */

/** The flash shown when Yes is pressed too early. Canonical: tests and the card share it. */
export const READ_FIRST = "Read the whole brief first (↓ or space)."

/** `text` cut into rows of at most `width` cells, keeping its own line breaks. */
export function wrapBrief(text: string, width: number): string[] {
  const w = Math.max(8, width)
  const rows: string[] = []
  for (const line of text.replace(/\r\n?/g, "\n").split("\n")) {
    if (line.length <= w) { rows.push(line); continue }
    let at = 0
    while (at < line.length) {
      let end = Math.min(line.length, at + w)
      // Break at the last space inside the row, unless that would leave it nearly empty.
      if (end < line.length) {
        const space = line.lastIndexOf(" ", end)
        if (space > at + w / 2) end = space + 1
      }
      rows.push(line.slice(at, end).replace(/\s+$/, ""))
      at = end
    }
  }
  return rows
}

/** The rows on screen for `offset`. */
export function briefRows(rows: string[], offset: number, height: number): string[] {
  return rows.slice(offset, offset + Math.max(1, height))
}

/** The largest useful offset: the one that puts the last row on the last line. */
export function maxOffset(total: number, height: number): number {
  return Math.max(0, total - Math.max(1, height))
}

/** Whether the last row is on screen. A brief that fits has been read as soon as it is shown. */
export function atEnd(offset: number, total: number, height: number): boolean {
  return offset >= maxOffset(total, height)
}

/** Where a scrolling key takes the offset; `null` when the key is not one of them. */
export function scrollOffset(offset: number, key: { name?: string; ctrl?: boolean; meta?: boolean; shift?: boolean }, total: number, height: number): number | null {
  if (key.ctrl || key.meta) return null
  const page = Math.max(1, height - 1)
  const max = maxOffset(total, height)
  switch (key.name) {
    case " ":
    case "space": return key.shift ? Math.max(0, offset - page) : Math.min(max, offset + page)
    case "pagedown": return Math.min(max, offset + page)
    case "pageup": return Math.max(0, offset - page)
    case "down": return Math.min(max, offset + 1)
    case "up": return Math.max(0, offset - 1)
    case "end": return max
    case "home": return 0
    default: return null
  }
}

/** The bytes of a brief as the panel names them: `312 bytes`, `1.0 MiB`. */
export function sizeLabel(bytes: number): string {
  if (bytes < 1024) return `${bytes} byte${bytes === 1 ? "" : "s"}`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
}

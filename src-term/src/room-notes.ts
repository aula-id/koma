import type { NoteRow } from "./room-link.ts"

/** The kinds a team note can have, in the order the filter cycles through them. */
export const NOTE_KINDS = ["pattern", "contract", "decision", "gotcha"] as const

/** The kind filter: every kind, or one. */
export type KindFilter = "" | (typeof NOTE_KINDS)[number]

/** The next filter after `now`: all, then each kind, then all again. */
export function nextKind(now: KindFilter): KindFilter {
  const at = NOTE_KINDS.indexOf(now as (typeof NOTE_KINDS)[number])
  return (NOTE_KINDS[at + 1] ?? "") as KindFilter
}

/** Notes matching every word of the query (in the title, body, files, author or key) and the kind, newest first. */
export function filterNotes(notes: NoteRow[], query: string, kind: KindFilter): NoteRow[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  return notes
    .filter((n) => !kind || n.kind === kind)
    .filter((n) => {
      const hay = `${n.title} ${n.body} ${n.files.join(" ")} ${n.author} ${n.key} ${n.kind}`.toLowerCase()
      return words.every((w) => hay.includes(w))
    })
    .sort((a, b) => b.updated - a.updated || a.key.localeCompare(b.key))
}

/** One list row: kind, title, author. */
export function noteLine(n: NoteRow, width: number): string {
  const tail = n.author ? `  ${n.author}` : ""
  const head = `${n.kind.padEnd(8)} `
  const room = Math.max(8, width - head.length - tail.length)
  const chars = [...n.title]
  const title = chars.length <= room ? n.title : `${chars.slice(0, room - 1).join("")}…`
  return `${head}${title}${tail}`
}

/** What the delete confirm says. No is the default answer. */
export function deleteCopy(n: NoteRow): { title: string; lines: string[]; no: string; yes: string } {
  return {
    title: `Delete the ${n.kind} "${n.title}"?`,
    lines: ["The other lanes will no longer find it.", "This cannot be undone."],
    no: "No, keep it",
    yes: "Yes, delete",
  }
}

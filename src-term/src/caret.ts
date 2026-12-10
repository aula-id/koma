/**
 * The daemon echoed a snapshot the user has already typed past.
 * An empty remote is a real clear, not a prefix, so it does not count.
 */
export function composerIsAhead(local: string, remote: string): boolean {
  return remote.length > 0 && local.length > remote.length && local.startsWith(remote)
}

/**
 * The part of an OpenTUI textarea the caret helpers read. Its `cursorOffset` is a
 * display offset: wide characters (CJK, emoji) count their cell width, and a line
 * break counts one. It is not a UTF-16 index and not a code point index.
 */
export interface CaretArea {
  cursorOffset: number
  readonly plainText: string
  getTextRange(startOffset: number, endOffset: number): string
  readonly editBuffer: { measureText(text: string): number }
}

/** The daemon's cursor unit (Unicode scalar values) for the textarea caret. */
export function charIndexOf(area: CaretArea): number {
  const offset = area.cursorOffset
  if (offset <= 0) return 0
  let chars = 0
  for (const _ of area.getTextRange(0, offset)) chars++
  return chars
}

/**
 * The textarea display offset before the first `n` Unicode scalars. Anything at or
 * past the end (Infinity included) is the end of the text. Setting `cursorOffset`
 * past the end clamps the caret to 0, so never use `plainText.length` for the end.
 */
export function offsetOfChar(area: CaretArea, n: number): number {
  const text = area.plainText
  if (n <= 0 || text.length === 0) return 0
  const end = utf16Offset(text, n)
  return area.editBuffer.measureText(end >= text.length ? text : text.slice(0, end))
}

/** Put the textarea caret before the first `n` Unicode scalars. */
export function setCaretChar(area: CaretArea, n: number): void {
  area.cursorOffset = offsetOfChar(area, n)
}

/** Daemon cursors are Unicode scalar indexes. JS string indexes are UTF-16. */

export function utf16Offset(text: string, charIndex: number): number {
  if (charIndex <= 0) return 0
  let chars = 0
  let index = 0
  while (index < text.length) {
    if (chars >= charIndex) return index
    const code = text.charCodeAt(index)
    index += code >= 0xd800 && code <= 0xdbff ? 2 : 1
    chars += 1
  }
  return text.length
}

/** Code points strictly before `utf16`. An offset at or past the end is the end. */
export function charIndexAt(text: string, utf16: number): number {
  if (utf16 >= text.length) {
    let chars = 0
    for (let index = 0; index < text.length; ) {
      const code = text.charCodeAt(index)
      index += code >= 0xd800 && code <= 0xdbff ? 2 : 1
      chars += 1
    }
    return chars
  }
  let chars = 0
  let index = 0
  const end = Math.max(0, utf16)
  while (index < end) {
    const code = text.charCodeAt(index)
    const width = code >= 0xd800 && code <= 0xdbff ? 2 : 1
    if (index + width > end) break
    index += width
    chars += 1
  }
  return chars
}

/** Rebase newer native typing onto a daemon paste/marker insertion. */
export function mergeComposerChange(base: string, local: string, remote: string): string {
  if (local === base) return remote
  let prefix = 0
  while (prefix < base.length && prefix < local.length && base[prefix] === local[prefix]) prefix++
  let suffix = 0
  while (suffix < base.length - prefix && suffix < local.length - prefix && base[base.length - 1 - suffix] === local[local.length - 1 - suffix]) suffix++
  let remotePrefix = 0
  while (remotePrefix < base.length && remotePrefix < remote.length && base[remotePrefix] === remote[remotePrefix]) remotePrefix++
  const delta = remote.length - base.length
  const start = prefix >= remotePrefix ? prefix + delta : prefix
  const end = base.length - suffix >= remotePrefix ? base.length - suffix + delta : base.length - suffix
  return remote.slice(0, Math.max(0, start)) + local.slice(prefix, local.length - suffix) + remote.slice(Math.max(0, end))
}

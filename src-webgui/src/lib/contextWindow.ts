// The per-model context window: preset choices and their labels. Mirrors the host's
// `model/context_window.rs`, which is the source of truth.

export const CONTEXT_PRESETS = [128_000, 256_000, 512_000, 1_000_000]

export function contextLabel(tokens: number): string {
  if (tokens >= 1_000_000 && tokens % 1_000_000 === 0) return `${tokens / 1_000_000}M`
  if (tokens >= 1_000) return `${Math.floor(tokens / 1_000)}k`
  return String(tokens)
}

/** The presets plus any other value (reported by the catalogue, or stored), ascending. */
export function contextChoices(...extra: (number | undefined)[]): number[] {
  const all = [...CONTEXT_PRESETS, ...extra.filter((n): n is number => n !== undefined && n > 0)]
  return [...new Set(all)].sort((a, b) => a - b)
}

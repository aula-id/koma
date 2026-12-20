import { describe, expect, it } from 'vitest'
import { CONTEXT_PRESETS, contextChoices, contextLabel } from './contextWindow'

describe('context window', () => {
  it('labels presets and other values', () => {
    expect(CONTEXT_PRESETS.map(contextLabel)).toEqual(['128k', '256k', '512k', '1M'])
    expect(contextLabel(200_000)).toBe('200k')
    expect(contextLabel(1_048_576)).toBe('1048k')
  })

  it('adds other values once, in order', () => {
    expect(contextChoices(undefined, 0)).toEqual(CONTEXT_PRESETS)
    expect(contextChoices(200_000, 128_000, 200_000)).toEqual([128_000, 200_000, 256_000, 512_000, 1_000_000])
  })
})

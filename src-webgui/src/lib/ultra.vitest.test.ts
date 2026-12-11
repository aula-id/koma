import { describe, expect, it } from 'vitest'
import { isUltraCommand, shouldInterceptUltra } from './ultra'

describe('shouldInterceptUltra', () => {
  it('intercepts /ultra, bare or with arguments', () => {
    expect(shouldInterceptUltra('/ultra', false)).toBe(true)
    expect(shouldInterceptUltra('/ultra security', false)).toBe(true)
  })
  it('does not intercept other text or staged pastes', () => {
    expect(shouldInterceptUltra('/ultrafoo', false)).toBe(false)
    expect(shouldInterceptUltra('hello /ultra', false)).toBe(false)
    expect(shouldInterceptUltra('/ultra', true)).toBe(false)
  })
  it('matches bare and argument forms', () => {
    expect(isUltraCommand('  /ultra  ')).toBe(true)
    expect(isUltraCommand('/ultra casual')).toBe(true)
  })
})

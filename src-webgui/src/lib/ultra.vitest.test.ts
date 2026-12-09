import { describe, expect, it } from 'vitest'
import { isUltraCommand, shouldInterceptUltra } from './ultra'

describe('shouldInterceptUltra', () => {
  it('intercepts /ultra only when the snapshot carries ultra', () => {
    expect(shouldInterceptUltra('casual', '/ultra', false)).toBe(true)
  })
  it('sends /ultra as a normal message without ultra', () => {
    expect(shouldInterceptUltra(null, '/ultra', false)).toBe(false)
    expect(shouldInterceptUltra(undefined, '/ultra security', false)).toBe(false)
  })
  it('does not intercept other text or staged pastes', () => {
    expect(shouldInterceptUltra('casual', '/ultrafoo', false)).toBe(false)
    expect(shouldInterceptUltra('casual', 'hello /ultra', false)).toBe(false)
    expect(shouldInterceptUltra('casual', '/ultra', true)).toBe(false)
  })
  it('matches bare and argument forms', () => {
    expect(isUltraCommand('  /ultra  ')).toBe(true)
    expect(isUltraCommand('/ultra casual')).toBe(true)
  })
})

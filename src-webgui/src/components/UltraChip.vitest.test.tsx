import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { useKoma } from '../store/koma'
import { isUltraCommand, ULTRA_WEB_REPLY, ultraPresetLabel } from '../lib/ultra'
import { UltraChip } from './UltraChip'

afterEach(() => {
  cleanup()
  useKoma.setState((s) => ({ session: { ...s.session, ultra: null } }))
})

it('renders nothing when the snapshot has no ultra field', () => {
  const { container } = render(<UltraChip />)
  expect(container.innerHTML).toBe('')
})

it('shows a read-only chip with the preset name when the snapshot has ultra', () => {
  useKoma.setState((s) => ({ session: { ...s.session, ultra: 'ultracode' } }))
  render(<UltraChip />)
  expect(screen.getByTestId('ultra-chip').textContent).toBe('Ultra · Ultracode')
})

it('adopts ultra from a Snapshot envelope and clears it when absent', () => {
  const base = {
    k: 'Snapshot', session: 'u1', state: 'idle', messages: [], title: '',
    subagents: [], bash: [], attachments: [], palette: useKoma.getState().palette,
  } as any
  useKoma.getState().push({ ...base, ultra: 'casual' })
  expect(useKoma.getState().session.ultra).toBe('casual')
  useKoma.getState().push(base)
  expect(useKoma.getState().session.ultra).toBeNull()
})

it('recognises the /ultra command and words its reply', () => {
  expect(isUltraCommand('/ultra')).toBe(true)
  expect(isUltraCommand('  /ultra casual ')).toBe(true)
  expect(isUltraCommand('/ultras')).toBe(false)
  expect(isUltraCommand('please /ultra')).toBe(false)
  expect(ULTRA_WEB_REPLY).toBe('/ultra opens in the terminal (koma).')
  expect(ultraPresetLabel('security')).toBe('Security')
})

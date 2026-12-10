import { expect, it } from 'vitest'
import { useKoma } from '../koma'

const base = { k: 'OAuthState' as const, url: null, userCode: null, verificationUrl: null, conns: [], providers: [] }

it('a success push with a note shows it once as an info toast (ClaudeAI (Plan) first use)', () => {
  const before = useKoma.getState().ui.toastSeq
  const note = 'Experimental: ClaudeAI (Plan) runs your own claude CLI with your own claude.ai login.'
  useKoma.getState().push({ ...base, phase: 'success', error: note })
  const { ui, oauth } = useKoma.getState()
  expect(oauth.phase).toBe('success')
  expect(ui.toastSeq).toBe(before + 1)
  expect(ui.toast).toMatchObject({ text: note, kind: 'info' })
})

it('a plain success push and a failure push do not add an info toast', () => {
  const before = useKoma.getState().ui.toastSeq
  useKoma.getState().push({ ...base, phase: 'success', error: null })
  useKoma.getState().push({ ...base, phase: 'failed', error: 'nope' })
  expect(useKoma.getState().ui.toastSeq).toBe(before)
})

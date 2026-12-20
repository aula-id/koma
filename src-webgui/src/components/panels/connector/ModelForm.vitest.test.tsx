import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { useKoma } from '../../../store/koma'
import type { Model } from '../../../types/config'
import { ModelForm } from './ModelForm'

const draft: Model = { id: 'm', name: 'Main', modelId: '', provider: 'p', route: '', roles: [], scope: 'global' }
const providers = [{ value: 'p', label: 'P' }]

const catalogue = (provider: string, lengths: Record<string, number>) =>
  act(() => useKoma.setState({ modelList: Object.keys(lengths), modelContexts: { provider, lengths }, req: () => {} }))

const save = () => screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement
const typeModel = (id: string) =>
  fireEvent.change(screen.getByPlaceholderText('Search or type a model id…'), { target: { value: id } })

describe('ModelForm context window', () => {
  afterEach(cleanup)

  it('takes the reported window, clears it for another model, and blocks Save while unset', () => {
    catalogue('p', { known: 200_000 })
    const onSave = vi.fn()
    render(<ModelForm draft={draft} providerOptions={providers} onSave={onSave} onCancel={() => {}} />)
    expect(save().disabled).toBe(true)

    typeModel('known')
    expect(screen.getByText('200k')).toBeTruthy()
    fireEvent.click(save())
    expect(onSave.mock.calls[0][0].contextWindow).toBe(200_000)

    typeModel('unknown')
    expect(screen.getByText('Choose a context window to save.')).toBeTruthy()
    expect(save().disabled).toBe(true)
  })

  it('prefills when the catalogue answers late, only from its own provider', () => {
    catalogue('other', { late: 64_000 })
    render(<ModelForm draft={draft} providerOptions={providers} onSave={() => {}} onCancel={() => {}} />)
    typeModel('late')
    expect(save().disabled).toBe(true)

    catalogue('p', { late: 200_000 })
    expect(screen.getByText('200k')).toBeTruthy()
    expect(save().disabled).toBe(false)
  })

  it('offers the reported window to a stored model saved without one', () => {
    catalogue('p', { known: 200_000 })
    const onSave = vi.fn()
    render(<ModelForm draft={{ ...draft, modelId: 'known' }} providerOptions={providers} onSave={onSave} onCancel={() => {}} />)
    fireEvent.click(save())
    expect(onSave.mock.calls[0][0].contextWindow).toBe(200_000)
  })

  it('keeps the stored window of an unchanged model, and onboarding may leave it unset', () => {
    catalogue('p', { known: 200_000 })
    const onSave = vi.fn()
    const view = render(
      <ModelForm draft={{ ...draft, modelId: 'known', contextWindow: 128_000 }} providerOptions={providers} onSave={onSave} onCancel={() => {}} />,
    )
    fireEvent.click(save())
    expect(onSave.mock.calls[0][0].contextWindow).toBe(128_000)
    view.unmount()

    render(<ModelForm draft={draft} providerOptions={providers} requireContext={false} onSave={() => {}} onCancel={() => {}} />)
    expect(save().disabled).toBe(false)
  })
})

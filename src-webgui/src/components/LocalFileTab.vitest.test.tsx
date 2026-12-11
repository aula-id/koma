import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import LocalFileTab from './LocalFileTab'

afterEach(cleanup)

const tab = (absPath: string) => ({ id: `file:${absPath}`, kind: 'localFile' as const, absPath, title: 'shot' })

it('shows the image of an attached image file', () => {
  const { container } = render(<LocalFileTab tab={tab('/tmp/att/shot.png')} />)
  const img = container.querySelector('img')
  expect(img).not.toBeNull()
  expect(img!.getAttribute('src')).toContain(encodeURIComponent('/tmp/att/shot.png'))
})

it('says a file type has no preview, with its path', () => {
  render(<LocalFileTab tab={tab('/tmp/att/data.bin')} />)
  expect(screen.getByText(/Preview for this file type is not available here/)).toBeTruthy()
  expect(screen.getAllByText(/\/tmp\/att\/data\.bin/).length).toBeGreaterThan(0)
})

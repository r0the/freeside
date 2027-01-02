import { afterEach, describe, expect, it, vi } from 'vitest'
import { request } from './api'

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('request', () => {
  it('sends same-origin JSON requests', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ({ value: 1 }),
    })
    vi.stubGlobal('fetch', fetchMock)
    await expect(request('/example', { method: 'POST', body: '{}' })).resolves.toEqual({ value: 1 })
    expect(fetchMock).toHaveBeenCalledWith('/example', expect.objectContaining({
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
    }))
  })

  it('uses backend error messages and status codes', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({
      ok: false,
      status: 400,
      json: async () => ({ error: { message: 'Invalid request' } }),
    }))
    await expect(request('/example')).rejects.toMatchObject({ message: 'Invalid request', status: 400 })
  })
})

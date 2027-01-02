import { beforeEach, describe, expect, it, vi } from 'vitest'
import { acceptConfirm, normalizeCatalog, openConfirm, showLogin, state } from './store'

beforeEach(() => {
  showLogin()
})

describe('store behavior', () => {
  it('normalizes array and object catalogs', () => {
    expect(normalizeCatalog([{ key: 'one', is_default: true }]).defaultModel).toBe('one')
    expect(normalizeCatalog({ models: [{ key: 'model-1' }], removed: [] }).models).toHaveLength(1)
  })

  it('maps the no-replacement select value back to an empty API value', async () => {
    const action = vi.fn().mockResolvedValue(undefined)
    openConfirm({ title: 'Remove', message: 'Remove?', models: [], onConfirm: action })
    expect(state.confirm.replacement).toBe('__none__')
    await acceptConfirm()
    expect(action).toHaveBeenCalledWith({ replacement: '' })
    expect(state.dialogs.confirm).toBe(false)
  })
})

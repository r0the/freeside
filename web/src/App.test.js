import { afterEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import App from './App.vue'
import { showLogin } from './store'

afterEach(() => {
  showLogin()
  vi.unstubAllGlobals()
})

describe('App', () => {
  it('shows the login view when the existing session is unavailable', async () => {
    vi.stubGlobal('fetch', vi.fn((path) => {
      if (path === '/api/version') {
        return Promise.resolve({ ok: true, status: 200, json: async () => ({ version: '0.3.0' }) })
      }
      return Promise.reject(new Error('No session'))
    }))
    const wrapper = mount(App)
    await flushPromises()
    expect(wrapper.find('#login-title').exists()).toBe(true)
    expect(wrapper.text()).toContain('v0.3.0')
  })

  it('mounts the authenticated views and reka-ui controls', async () => {
    vi.stubGlobal('fetch', vi.fn((path) => {
      const bodies = {
        '/api/version': { version: '0.3.0' },
        '/api/auth/me': { username: 'alice', roles: ['admin'] },
        '/api/admin/users': [],
        '/api/admin/api-keys': [],
      }
      return Promise.resolve({ ok: true, status: 200, json: async () => bodies[path] || {} })
    }))
    const wrapper = mount(App)
    await flushPromises()
    expect(wrapper.find('#app-section').exists()).toBe(true)
    expect(wrapper.find('#chat-title').exists()).toBe(true)
    expect(wrapper.find('.topbar').exists()).toBe(false)
    expect(wrapper.find('.sidebar-brand').exists()).toBe(true)
    expect(wrapper.find('.sidebar-footer .user-card').exists()).toBe(true)
    expect(wrapper.findAll('.select-trigger').length).toBeGreaterThan(0)
  })
})

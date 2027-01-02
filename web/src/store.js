import { reactive } from 'vue'
import { request } from './api'
import { isActiveModel, isDefaultModel, modelKey } from './model'

export const state = reactive({
  user: null,
  messages: [],
  view: 'chat',
  statusRange: 'session',
  statsRange: 'session',
  pollTimer: null,
  contextRequest: 0,
  contextLoading: false,
  catalog: null,
  publicModels: [],
  presets: [],
  logLines: [],
  logAfter: 0,
  logInstanceId: null,
  logInitialized: false,
  logLoading: false,
  logAutoScroll: true,
  logMeta: {},
  loraKey: null,
  loraData: null,
  status: null,
  statistics: null,
  lastStatus: null,
  users: [],
  apiKeys: [],
  newKey: null,
  version: null,
  statusMessage: '',
  chatPending: false,
  loginPending: false,
  dialogs: {
    confirm: false,
    addModel: false,
    editModel: false,
  },
  confirm: {
    title: '',
    message: '',
    models: null,
    requireKey: null,
    key: '',
    replacement: '',
    action: null,
    pending: false,
  },
  editingModel: null,
})

export function isAdmin() {
  return Boolean(state.user && Array.isArray(state.user.roles) && state.user.roles.includes('admin'))
}

export function setStatus(message) {
  state.statusMessage = message || ''
}

export function stopPolling() {
  if (state.pollTimer !== null) {
    clearInterval(state.pollTimer)
    state.pollTimer = null
  }
}

export function startPolling() {
  stopPolling()
  state.pollTimer = setInterval(() => {
    if (state.contextLoading) return
    if (state.view === 'models') {
      state.contextLoading = true
      const loader = isAdmin() ? loadCatalog : loadPublicModels
      loader()
        .catch((error) => {
          if (state.view === 'models') setStatus(error.message)
        })
        .finally(() => {
          state.contextLoading = false
        })
      return
    }
    if (state.view !== 'status' && state.view !== 'statistics') return
    refreshContext().catch((error) => {
      if (state.view === 'status' || state.view === 'statistics') setStatus(error.message)
    })
  }, 2000)
}

export function showLogin() {
  stopPolling()
  state.user = null
  state.messages = []
  state.catalog = null
  state.publicModels = []
  state.lastStatus = null
  state.status = null
  state.statistics = null
  state.users = []
  state.apiKeys = []
  state.newKey = null
  state.logLines = []
  state.logAfter = 0
  state.logInstanceId = null
  state.logInitialized = false
  state.logMeta = {}
  state.loraKey = null
  state.loraData = null
  state.view = 'chat'
  state.dialogs.confirm = false
  state.dialogs.addModel = false
  state.dialogs.editModel = false
  state.editingModel = null
  setStatus('')
}

export function showApp(user) {
  state.user = {
    ...user,
    name: user.name || user.username || 'User',
    roles: Array.isArray(user.roles) ? user.roles : [],
  }
  state.newKey = null
  showView('chat')
  setStatus('')
  if (isAdmin()) {
    loadAdmin().catch((error) => setStatus(error.message))
  }
}

export function showView(view) {
  if (view === 'admin' && !isAdmin()) view = 'chat'
  state.view = view
  state.contextRequest += 1
  state.contextLoading = false
  stopPolling()

  if (view === 'status' || view === 'statistics') {
    refreshContext().catch((error) => setStatus(error.message))
    startPolling()
  } else if (view === 'models') {
    loadModels().catch((error) => setStatus(error.message))
    startPolling()
  } else if (view === 'admin') {
    loadAdmin().catch((error) => setStatus(error.message))
  }
}

export async function refreshContext({ resetLog = false } = {}) {
  const view = state.view
  if (view !== 'status' && view !== 'statistics') return
  if (state.contextLoading) return

  const requestId = ++state.contextRequest
  state.contextLoading = true
  try {
    const requests = view === 'status'
      ? [loadStatus(), loadLog(resetLog)]
      : [loadStatistics(), loadStatus()]
    const results = await Promise.allSettled(requests)
    const failure = results.find((result) => result.status === 'rejected')
    if (failure && state.view === view && state.contextRequest === requestId) {
      setStatus(failure.reason.message)
    } else if (!failure && state.view === view && state.contextRequest === requestId) {
      setStatus('')
    }
  } finally {
    if (state.contextRequest === requestId) state.contextLoading = false
  }
}

export async function loadStatus() {
  const data = await request(`/status?format=json&range=${encodeURIComponent(state.statusRange)}`)
  state.status = data || {}
  state.lastStatus = data || {}
  // Older proxies include a log snapshot in the status response.
  if (!state.logInitialized && data?.splashLog) {
    const snapshot = Array.isArray(data.splashLog) ? data.splashLog : data.splashLog.lines
    if (Array.isArray(snapshot)) {
      state.logLines = snapshot
      state.logInitialized = true
      state.logMeta = Array.isArray(data.splashLog) ? {} : data.splashLog
    }
  }
}

export async function loadStatistics() {
  const data = await request(`/v1/proxy/stats?range=${encodeURIComponent(state.statsRange)}`)
  state.statistics = data || {}
}

export async function loadLog(reset = false) {
  if (state.logLoading) return
  state.logLoading = true
  try {
    const after = reset ? 0 : state.logAfter
    let data = await request(`/v1/proxy/log?after=${encodeURIComponent(after)}&limit=1000`)
    if (!reset && state.logInstanceId !== null && data?.instanceId !== state.logInstanceId) {
      state.logLines = []
      state.logAfter = 0
      state.logInstanceId = data?.instanceId ?? null
      data = await request('/v1/proxy/log?after=0&limit=1000')
      const incoming = Array.isArray(data?.lines) ? data.lines : []
      state.logLines = incoming
      state.logAfter = data?.nextAfter ?? incoming.length
    } else {
      if (state.logInstanceId === null) state.logInstanceId = data?.instanceId ?? null
      const incoming = Array.isArray(data?.lines) ? data.lines : []
      state.logLines = reset ? incoming : [...state.logLines, ...incoming]
      state.logAfter = data?.nextAfter ?? after + incoming.length
    }
    state.logInitialized = true
    state.logMeta = data || {}
  } finally {
    state.logLoading = false
  }
}

export async function loadAdmin() {
  const [usersResult, keysResult] = await Promise.allSettled([
    request('/api/admin/users'),
    request('/api/admin/api-keys'),
  ])
  if (usersResult.status === 'rejected') throw usersResult.reason
  if (keysResult.status === 'rejected') throw keysResult.reason
  state.users = Array.isArray(usersResult.value) ? usersResult.value : (usersResult.value?.users || [])
  state.apiKeys = Array.isArray(keysResult.value)
    ? keysResult.value
    : (keysResult.value?.apiKeys || keysResult.value?.keys || [])
}

export function normalizeCatalog(data) {
  if (Array.isArray(data)) {
    const models = data.map((model) => ({ ...model, default: isDefaultModel(model) }))
    return {
      object: 'model.catalog',
      defaultModel: models.find(isDefaultModel)?.key || null,
      models,
      removed: [],
    }
  }
  const models = (Array.isArray(data?.models) ? data.models : []).map((model) => ({
    ...model,
    default: isDefaultModel(model),
  }))
  return {
    ...(data || {}),
    defaultModel: data?.defaultModel || models.find(isDefaultModel)?.key || null,
    models,
    removed: Array.isArray(data?.removed) ? data.removed : [],
  }
}

async function getCatalog() {
  try {
    return await request('/api/admin/catalog')
  } catch (error) {
    if (error.status === 404) return request('/api/admin/models')
    throw error
  }
}

async function getPresets() {
  try {
    return await request('/api/admin/models/presets')
  } catch (error) {
    if (error.status === 404) return { models: [] }
    throw error
  }
}

export async function loadCatalog() {
  const data = await getCatalog()
  state.catalog = normalizeCatalog(data)
}

export async function loadPublicModels() {
  const data = await request('/v1/models')
  state.publicModels = Array.isArray(data?.data) ? data.data : []
}

export async function loadModels() {
  if (!isAdmin()) {
    await loadPublicModels()
    return
  }
  const [catalogResult, presetResult] = await Promise.allSettled([getCatalog(), getPresets()])
  if (catalogResult.status === 'rejected') throw catalogResult.reason
  state.catalog = normalizeCatalog(catalogResult.value)
  state.presets = presetResult.status === 'fulfilled' && Array.isArray(presetResult.value?.families)
    ? presetResult.value.families
    : []
  if (presetResult.status === 'rejected' && state.view === 'models') setStatus(presetResult.reason.message)
}

export async function loadVersion() {
  try {
    const data = await request('/api/version')
    state.version = data?.version || null
  } catch {
    state.version = null
  }
}

export async function login(username, password) {
  if (state.loginPending) return
  state.loginPending = true
  try {
    const user = await request('/api/auth/login', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
    })
    showApp(user)
  } catch (error) {
    setStatus(error.message)
    throw error
  } finally {
    state.loginPending = false
  }
}

export async function logout() {
  try {
    await request('/api/auth/logout', { method: 'POST' })
    showLogin()
  } catch (error) {
    setStatus(error.message)
    throw error
  }
}

export async function sendChat(prompt, model) {
  if (state.chatPending || !prompt) return false
  const messages = [...state.messages, { role: 'user', content: prompt }]
  const payload = { messages }
  if (model) payload.model = model
  state.messages = messages
  state.chatPending = true
  setStatus('Waiting for Splash…')
  try {
    const data = await request('/api/chat', {
      method: 'POST',
      body: JSON.stringify(payload),
    })
    const content = data?.choices?.[0]?.message?.content || data?.message?.content || 'No response'
    state.messages = [...messages, { role: 'assistant', content }]
    setStatus('')
    return true
  } catch (error) {
    setStatus(error.message)
    return false
  } finally {
    state.chatPending = false
  }
}

export async function createUser({ username, password, roles }) {
  await request('/api/admin/users', {
    method: 'POST',
    body: JSON.stringify({ username, password, roles }),
  })
  await loadAdmin()
  setStatus('User created')
}

export async function createApiKey({ name, roles }) {
  const key = await request('/api/admin/api-keys', {
    method: 'POST',
    body: JSON.stringify({ name, roles }),
  })
  await loadAdmin()
  // The raw key is shown once, as required by the existing create-key flow.
  state.newKey = `API key (copy now): ${key.key}`
  setStatus('API key created')
}

export async function updateUserRoles(user, roles) {
  try {
    await request(`/api/admin/users/${encodeURIComponent(user.id)}/roles`, {
      method: 'PUT',
      body: JSON.stringify({ roles }),
    })
    await loadAdmin()
    setStatus('User roles updated')
  } catch (error) {
    setStatus(error.message)
  }
}

export function findCatalogModel(key) {
  return state.catalog?.models.find((model) => modelKey(model) === key)
}

export async function modelRequestAction(key, action) {
  const model = findCatalogModel(key)
  if (!model) return
  const base = `/api/admin/models/${encodeURIComponent(key)}`
  if (action === 'toggle-active') {
    await request(base, {
      method: 'PATCH',
      body: JSON.stringify({ active: !isActiveModel(model) }),
    })
  } else if (action === 'default') {
    await request(`${base}/default`, { method: 'PUT', body: '{}' })
  } else if (action === 'download') {
    await request(`${base}/download`, { method: 'POST' })
  } else if (action === 'cancel') {
    await request(`${base}/download`, { method: 'DELETE' })
  } else if (action === 'switch') {
    await request(`${base}/switch`, { method: 'POST' })
  } else {
    return
  }
  await loadModels()
  let status = `${action} requested`
  if (action === 'default') status = 'default updated'
  if (action === 'cancel') status = 'download cancelled'
  if (action === 'toggle-active') status = isActiveModel(model) ? 'deactivated' : 'activated'
  setStatus(`Model ${status}`)
}

export async function addModel(payload) {
  await request('/api/admin/models', {
    method: 'POST',
    body: JSON.stringify(payload),
  })
  state.dialogs.addModel = false
  await loadModels()
  setStatus('Model added')
}

export async function updateModel(key, payload) {
  await request(`/api/admin/models/${encodeURIComponent(key)}`, {
    method: 'PATCH',
    body: JSON.stringify(payload),
  })
  state.dialogs.editModel = false
  state.editingModel = null
  await loadModels()
  setStatus('Model updated')
}

export async function removeModel(key, replacement) {
  await request(`/api/admin/models/${encodeURIComponent(key)}`, {
    method: 'DELETE',
    body: JSON.stringify(replacement ? { newDefault: replacement } : {}),
  })
  await loadModels()
  setStatus('Model removed')
}

export async function deleteModelWeights(model) {
  await request(`/api/admin/models/${encodeURIComponent(model.key)}/weights`, {
    method: 'DELETE',
    body: JSON.stringify({ confirm: model.key }),
  })
  await loadModels()
  setStatus('Model weights deleted')
}

export async function deleteApiKey(key) {
  await request(`/api/admin/api-keys/${encodeURIComponent(key.id)}`, { method: 'DELETE' })
  await loadAdmin()
  setStatus('API key deleted')
}

export async function loadLora(key) {
  const lora = await request(`/api/admin/models/${encodeURIComponent(key)}/lora`)
  state.loraKey = key
  state.loraData = lora
}

export async function downloadLora() {
  if (!state.loraKey) return
  try {
    const key = state.loraKey
    await request(`/api/admin/models/${encodeURIComponent(key)}/lora/download`, { method: 'POST' })
    state.loraData = await request(`/api/admin/models/${encodeURIComponent(key)}/lora`)
    await loadModels()
    setStatus('LoRA download requested')
  } catch (error) {
    setStatus(error.message)
    throw error
  }
}

export function openConfirm({ title, message, models = null, requireKey = null, onConfirm }) {
  state.confirm.title = title
  state.confirm.message = message
  state.confirm.models = models
  state.confirm.requireKey = requireKey
  state.confirm.key = ''
  state.confirm.replacement = models
    ? (models.length ? modelKey(models[0]) : '__none__')
    : ''
  state.confirm.action = onConfirm
  state.confirm.pending = false
  state.dialogs.confirm = true
}

export function closeConfirm() {
  state.dialogs.confirm = false
  state.confirm.action = null
  state.confirm.requireKey = null
  state.confirm.key = ''
}

export async function acceptConfirm() {
  const action = state.confirm.action
  if (!action || state.confirm.pending) return
  if (state.confirm.requireKey && state.confirm.key.trim() !== state.confirm.requireKey) {
    setStatus('Confirmation key does not match.')
    return
  }
  state.confirm.pending = true
  try {
    await action({ replacement: state.confirm.replacement === '__none__' ? '' : state.confirm.replacement })
    closeConfirm()
  } catch (error) {
    setStatus(error.message)
  } finally {
    state.confirm.pending = false
  }
}

export function openAddModel() {
  state.editingModel = null
  state.dialogs.editModel = false
  state.dialogs.addModel = true
}

export function openEditModel(model) {
  state.dialogs.addModel = false
  state.editingModel = model
  state.dialogs.editModel = true
}

export function closeModelDialogs() {
  state.dialogs.addModel = false
  state.dialogs.editModel = false
  state.editingModel = null
}

export async function request(path, options = {}) {
  const headers = { ...options.headers }
  if (options.body !== undefined && !headers['Content-Type']) {
    headers['Content-Type'] = 'application/json'
  }
  const response = await fetch(path, {
    ...options,
    credentials: 'same-origin',
    headers,
  })

  let data = null
  if (response.status !== 204) {
    try {
      data = await response.json()
    } catch {
      // Empty and non-JSON responses are valid for some admin endpoints.
    }
  }

  if (!response.ok) {
    const message = data?.error?.message || `Request failed (${response.status})`
    const error = new Error(message)
    error.status = response.status
    throw error
  }
  return data
}

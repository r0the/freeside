export function formatValue(value) {
  if (value === undefined || value === null || value === '') return '—'
  if (typeof value === 'string') return value
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  try {
    return JSON.stringify(value)
  } catch {
    return String(value)
  }
}

export function formatDate(value) {
  if (!value) return '—'
  const numeric = typeof value === 'number' && value > 0 && value < 1_000_000_000_000
  const date = new Date(numeric ? value * 1000 : value)
  return Number.isNaN(date.getTime()) ? String(value) : date.toLocaleString()
}

export function formatUptime(milliseconds) {
  if (milliseconds === undefined || milliseconds === null) return '—'
  const totalSeconds = Math.max(0, Math.floor(Number(milliseconds) / 1000))
  const days = Math.floor(totalSeconds / 86400)
  const hours = Math.floor((totalSeconds % 86400) / 3600)
  const minutes = Math.floor((totalSeconds % 3600) / 60)
  const seconds = totalSeconds % 60
  if (days) return `${days}d ${hours}h ${minutes}m`
  if (hours) return `${hours}h ${minutes}m ${seconds}s`
  if (minutes) return `${minutes}m ${seconds}s`
  return `${seconds}s`
}

export function formatDuration(milliseconds) {
  if (milliseconds === undefined || milliseconds === null || !Number.isFinite(Number(milliseconds))) return '—'
  const value = Math.max(0, Number(milliseconds))
  if (value < 1000) return `${Math.round(value)} ms`
  if (value < 60000) return `${(value / 1000).toFixed(value < 10000 ? 1 : 0)} s`
  if (value < 3600000) return `${Math.floor(value / 60000)} min ${Math.round((value % 60000) / 1000)} s`
  return `${Math.floor(value / 3600000)} h ${Math.floor((value % 3600000) / 60000)} min`
}

export function formatTokens(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return '—'
  return Number(value).toLocaleString('en-US', { maximumFractionDigits: 2 })
}

export function formatRate(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return '—'
  return `${Number(value).toFixed(1)} tok/s`
}

export function formatBytes(bytes) {
  if (bytes === undefined || bytes === null || !Number.isFinite(Number(bytes))) return '—'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let value = Math.max(0, Number(bytes))
  let index = 0
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024
    index += 1
  }
  return `${value.toFixed(index >= 3 ? 2 : index === 0 ? 0 : 1)} ${units[index]}`
}

export function formatDateTime(value) {
  if (!value) return '—'
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return String(value)
  return date.toLocaleString()
}

export function availabilityInfo(availability) {
  if (!availability) return { state: 'unknown', label: 'Unknown', tone: '' }
  if (typeof availability === 'string') return { state: availability, label: availability, tone: '' }
  const state = availability.state || 'unknown'
  const labels = {
    available: 'Available',
    missing: 'Not downloaded',
    checking: 'Checking',
    downloading: 'Downloading',
    finalizing: 'Finalizing',
    cancelling: 'Cancelling',
    failed: 'Error',
    unknown: 'Not checked',
  }
  const tones = {
    available: 'success',
    missing: 'danger',
    checking: 'warning',
    downloading: 'warning',
    finalizing: 'warning',
    cancelling: 'warning',
    failed: 'danger',
  }
  return {
    state,
    label: labels[state] || state,
    tone: tones[state] || '',
    download: availability.download || null,
    error: availability.error || null,
  }
}

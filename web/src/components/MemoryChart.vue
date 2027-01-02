<script setup>
import { computed } from 'vue'
import { formatBytes } from '../format'

const props = defineProps({
  memory: { type: Object, default: null },
})

function memoryNumber(value) {
  if (value === undefined || value === null || value === '' || !Number.isFinite(Number(value))) return null
  return Math.max(0, Number(value))
}

const samples = computed(() => Array.isArray(props.memory?.samples) ? props.memory.samples : [])
const latest = computed(() => samples.value[samples.value.length - 1] || {})
const summary = computed(() => {
  if (!samples.value.length) return ''
  const current = memoryNumber(latest.value.currentBytes) ?? 0
  const kvActive = memoryNumber(latest.value.kvActiveBytes)
  const kvAllocated = memoryNumber(latest.value.kvAllocatedBytes) ?? kvActive ?? 0
  const kv = Math.min(current, kvAllocated)
  const splashOther = Math.max(0, current - kv)
  const proxy = memoryNumber(latest.value.proxyRssBytes) ?? 0
  const physical = memoryNumber(latest.value.physicalMemoryBytes) ?? 0
  const host = latest.value.host && typeof latest.value.host === 'object' ? latest.value.host : null
  const hostReady = Boolean(host) && physical > 0 && [
    host.freeBytes,
    host.wiredBytes,
    host.compressedBytes,
    host.fileBackedBytes,
  ].every((value) => memoryNumber(value) !== null)
  const splashActual = memoryNumber(latest.value.splashFootprintBytes)
  let used
  if (hostReady && splashActual !== null) {
    const free = Math.min(physical, (memoryNumber(host.freeBytes) ?? 0) + (memoryNumber(host.speculativeBytes) ?? 0))
    const cache = Math.min(Math.max(0, physical - free), memoryNumber(host.fileBackedBytes) ?? 0)
    const memoryUsed = Math.max(0, physical - free - cache)
    const splash = Math.min(memoryUsed, splashActual)
    used = splash + Math.max(0, memoryUsed - splash)
  } else {
    used = splashOther + kv + proxy
  }
  const total = Math.max(physical, used, 1)
  return physical > 0
    ? `${((used / total) * 100).toFixed(1)} % used of ${formatBytes(physical)}`
    : `${formatBytes(used)} current`
})

const segments = computed(() => {
  if (!samples.value.length) return []
  const latestValue = latest.value
  const current = memoryNumber(latestValue.currentBytes) ?? 0
  const kvActive = memoryNumber(latestValue.kvActiveBytes)
  const kvAllocated = memoryNumber(latestValue.kvAllocatedBytes) ?? kvActive ?? 0
  const kv = Math.min(current, kvAllocated)
  const splashOther = Math.max(0, current - kv)
  const proxy = memoryNumber(latestValue.proxyRssBytes) ?? 0
  const physical = memoryNumber(latestValue.physicalMemoryBytes) ?? 0
  const host = latestValue.host && typeof latestValue.host === 'object' ? latestValue.host : null
  const hostReady = Boolean(host) && physical > 0 && [
    host.freeBytes,
    host.wiredBytes,
    host.compressedBytes,
    host.fileBackedBytes,
  ].every((value) => memoryNumber(value) !== null)
  const splashActual = memoryNumber(latestValue.splashFootprintBytes)
  if (hostReady && splashActual !== null) {
    const free = Math.min(physical, (memoryNumber(host.freeBytes) ?? 0) + (memoryNumber(host.speculativeBytes) ?? 0))
    const cache = Math.min(Math.max(0, physical - free), memoryNumber(host.fileBackedBytes) ?? 0)
    const memoryUsed = Math.max(0, physical - free - cache)
    const splash = Math.min(memoryUsed, splashActual)
    const rest = Math.max(0, memoryUsed - splash)
    return [
      { label: 'Other apps & system', value: rest, color: 'var(--mem-rest)' },
      { label: 'Splash', value: splash, color: 'var(--mem-splash)' },
      { label: 'Free', value: Math.max(0, physical - memoryUsed), color: 'var(--mem-free)' },
    ]
  }
  const used = splashOther + kv + proxy
  const total = Math.max(physical, used, 1)
  return [
    { label: 'Splash', value: splashOther, color: 'var(--mem-splash)' },
    { label: 'KV cache', value: kv, color: 'var(--mem-rest)' },
    { label: 'Proxy', value: proxy, color: 'var(--mem-rest)' },
    { label: 'Free', value: Math.max(0, total - used), color: 'var(--mem-free)' },
  ]
})

const total = computed(() => {
  const physical = memoryNumber(latest.value.physicalMemoryBytes) ?? 0
  const used = segments.value.reduce((sum, segment) => sum + segment.value, 0)
  return Math.max(physical, used, 1)
})

function percent(value) {
  return (value / total.value) * 100
}

const ariaLabel = computed(() => `Memory usage: ${segments.value.map((segment) => `${segment.label} ${formatBytes(segment.value)}`).join(', ')}`)
const meta = computed(() => {
  const items = []
  if (latest.value.peakBytes !== undefined && latest.value.peakBytes !== null) items.push(`Peak: ${formatBytes(latest.value.peakBytes)}`)
  if (latest.value.memoryPressure && String(latest.value.memoryPressure).toLowerCase() !== 'normal') items.push(`Memory pressure: ${latest.value.memoryPressure}`)
  if (samples.value.length > 1) items.push(`${samples.value.length} samples`)
  return items
})
</script>

<template>
  <div v-if="!samples.length" class="empty-state">No memory data yet (collected once Splash is ready).</div>
  <div v-else class="memory-view">
    <div class="memory-bar" role="img" :aria-label="ariaLabel">
      <span
        v-for="segment in segments"
        :key="segment.label"
        class="memory-seg"
        :style="{ flexBasis: `${percent(segment.value).toFixed(3)}%`, background: segment.color }"
        :title="`${segment.label}: ${formatBytes(segment.value)} (${percent(segment.value).toFixed(1)} %)`"
      />
    </div>
    <div class="memory-legend">
      <div v-for="segment in segments" :key="segment.label" class="memory-row">
        <i class="memory-dot" :style="{ background: segment.color }" />
        <span class="memory-label">{{ segment.label }}</span>
        <span class="memory-value" :title="`${Math.round(segment.value)} Bytes`">{{ formatBytes(segment.value) }}</span>
      </div>
    </div>
    <div class="memory-total">
      <span class="memory-total-label">Total</span>
      <strong>{{ formatBytes((memoryNumber(latest.physicalMemoryBytes) ?? 0) > 0 ? memoryNumber(latest.physicalMemoryBytes) : total) }}</strong>
    </div>
    <div v-if="meta.length" class="memory-meta">
      <span v-for="item in meta" :key="item">{{ item }}</span>
    </div>
    <span class="panel-caption">{{ summary }}</span>
  </div>
</template>

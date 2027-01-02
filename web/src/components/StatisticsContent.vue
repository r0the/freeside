<script setup>
import { computed } from 'vue'
import {
  formatBytes,
  formatDate,
  formatDuration,
  formatRate,
  formatTokens,
  formatUptime,
} from '../format'
import UiPanel from './UiPanel.vue'
import UiSummaryCard from './UiSummaryCard.vue'
import ModelStatsTable from './ModelStatsTable.vue'
import ModelStartsTable from './ModelStartsTable.vue'

const props = defineProps({
  data: { type: Object, default: () => ({}) },
  target: { type: String, default: 'statistics' },
  range: { type: String, default: 'session' },
  proxy: { type: Object, default: () => ({}) },
})

const isStatus = computed(() => props.target === 'status')
const stats = computed(() => {
  if (props.data?.stats && typeof props.data.stats === 'object') return props.data.stats
  if (props.data?.proxy?.stats && typeof props.data.proxy.stats === 'object') return props.data.proxy.stats
  return props.data || {}
})
const sessionTotals = computed(() => stats.value.session?.totals || {})
const rangeStats = computed(() => props.range === 'session' ? stats.value.session : stats.value.overall)
const rangeTotals = computed(() => rangeStats.value?.totals || {})
const last = computed(() => stats.value.lastGeneration)

function percentRatio(value) {
  if (value === undefined || value === null || !Number.isFinite(Number(value))) return '—'
  const number = Number(value)
  return `${(number <= 1 ? number * 100 : number).toFixed(1)} %`
}

const cards = computed(() => {
  const items = [
    { label: 'Requests (session)', value: sessionTotals.value.requests ?? 0 },
    { label: 'Tokens in / out (session)', value: `${formatTokens(sessionTotals.value.tokensIn)} / ${formatTokens(sessionTotals.value.tokensOut)}` },
    { label: 'TTFT avg (session)', value: formatDuration(sessionTotals.value.ttftAvgMs) },
    { label: 'Decode avg (session)', value: formatRate(sessionTotals.value.decodeTokPerSec) },
    { label: 'Requests (range)', value: rangeTotals.value.requests ?? 0, detail: props.range },
    { label: 'Tokens in / out (range)', value: `${formatTokens(rangeTotals.value.tokensIn)} / ${formatTokens(rangeTotals.value.tokensOut)}`, detail: props.range },
  ]
  if (last.value) {
    const details = []
    if (last.value.ttftMs != null) details.push(`${formatDuration(last.value.ttftMs)} TTFT`)
    if (last.value.tokensPerSecond != null) details.push(`${Number(last.value.tokensPerSecond).toFixed(1)} tok/s`)
    details.push(`${last.value.inputTokens ?? '–'} / ${last.value.outputTokens ?? '–'} tokens`)
    items.push({ label: 'Last generation', value: formatDuration(last.value.durationMs), detail: details.join(' · ') })
  } else {
    items.push({ label: 'Last generation', value: '—', detail: 'No completed generation' })
  }
  items.push({
    label: 'Uptime',
    value: formatUptime(props.proxy.uptimeMs),
    detail: props.proxy.proxyStartedAt ? `Started ${formatDate(props.proxy.proxyStartedAt)}` : '',
  })
  return items
})

const upstreamItems = computed(() => {
  const upstream = props.data?.upstream
  if (!upstream || typeof upstream !== 'object') return []
  const items = []
  const add = (label, value, formatter = (entry) => entry) => {
    if (value !== undefined && value !== null && value !== '') items.push({ label, value: formatter(value) })
  }
  const requests = upstream.requests
  if (requests && typeof requests === 'object') {
    add('Submitted to Splash', requests.submitted)
    add('Completed by Splash', requests.completed)
    add('Splash timeouts', requests.timed_out)
  }
  const metrics = upstream.metrics
  if (metrics && typeof metrics === 'object') {
    add('TTFT p50', metrics.ttft_ms?.p50, (value) => `${Number(value).toFixed(1)} ms`)
    add('TTFT p95', metrics.ttft_ms?.p95, (value) => `${Number(value).toFixed(1)} ms`)
    add('ITL p50', metrics.itl_ms?.p50, (value) => `${Number(value).toFixed(1)} ms`)
    add('Decode tok/s', metrics.decode_tokens_per_second, formatRate)
    add('Prefill tok/s', metrics.prefill_tokens_per_second, formatRate)
    add('Draft acceptance', metrics.draft_acceptance_rate, percentRatio)
  }
  const cache = upstream.cache
  if (cache && typeof cache === 'object') {
    add('Cache hit rate', cache.token_hit_rate, percentRatio)
    add('Cache hits', cache.hits, formatTokens)
  }
  const memory = upstream.memory_actual
  if (memory && typeof memory === 'object') {
    add('Memory current', memory.current_bytes, formatBytes)
    add('Memory peak', memory.peak_bytes, formatBytes)
  }
  add('KV active', upstream.kv?.active_bytes, formatBytes)
  add('Decoding', upstream.scheduler?.decoding)
  add('Prefilling', upstream.scheduler?.prefill)
  return items
})
</script>

<template>
  <div class="summary-grid">
    <UiSummaryCard v-for="card in cards" :key="card.label" v-bind="card" />
  </div>
  <UiPanel title="By model" caption="Selected range">
    <ModelStatsTable :by-model="rangeStats?.byModel" :totals="rangeTotals" />
  </UiPanel>
  <UiPanel title="Recent model starts" caption="Latest starts">
    <ModelStartsTable :starts="stats.modelStarts" :limit="isStatus ? 3 : 10" />
  </UiPanel>
  <details v-if="isStatus" class="upstream-details">
    <summary>Splash engine</summary>
    <div v-if="upstreamItems.length" class="summary-grid">
      <UiSummaryCard v-for="item in upstreamItems" :key="item.label" v-bind="item" />
    </div>
    <div v-else class="empty-state">No detailed Splash statistics available.</div>
  </details>
</template>

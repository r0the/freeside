<script setup>
import { computed } from 'vue'
import { formatDuration, formatRate, formatTokens } from '../format'
import UiProgress from './UiProgress.vue'

const props = defineProps({
  proxy: { type: Object, default: () => ({}) },
})
const active = computed(() => Array.isArray(props.proxy.active) ? props.proxy.active : [])
const queued = computed(() => Array.isArray(props.proxy.queued) ? props.proxy.queued : [])
const activeCount = computed(() => props.proxy.activeRequests ?? active.value.length)
const queuedCount = computed(() => props.proxy.queuedRequests ?? queued.value.reduce((sum, group) => sum + (Number(group.count) || 0), 0))

function percent(request) {
  const raw = Number(request.prefillPercent)
  if (request.prefillPercent !== undefined && request.prefillPercent !== null && Number.isFinite(raw)) {
    return Math.min(100, Math.max(0, raw))
  }
  return null
}
function prefillMeta(request) {
  const parts = []
  const value = percent(request)
  if (value !== null) parts.push(`${Math.round(value)} %`)
  if (request.prefillContextTokens != null) parts.push(`${request.prefillEstimated ? '≈' : ''}${formatTokens(request.prefillContextTokens)} tok`)
  if (request.prefillTokPerSec != null) parts.push(formatRate(request.prefillTokPerSec))
  if (value !== null && request.prefillEtaMs != null && request.prefillEtaMs > 0) parts.push(`ETA ${formatDuration(request.prefillEtaMs)}`)
  return parts.length ? parts.join(' · ') : 'Prefilling …'
}
function duration(request) {
  const startedMs = Date.parse(request.startedAt)
  return Number.isFinite(startedMs)
    ? Math.max(Number(request.durationMs) || 0, Date.now() - startedMs)
    : request.durationMs
}
</script>

<template>
  <div class="request-lists">
    <div v-if="!active.length" class="empty-state">No active queries.</div>
    <div v-else class="table-wrap">
      <table class="data-table query-table">
        <thead><tr><th>Request</th><th>Model</th><th>Path</th><th>Tokens in</th><th>Cached</th><th>Prefill</th><th>Effort</th><th>Duration</th></tr></thead>
        <tbody>
          <tr v-for="(request, index) in active" :key="request.splashRequest ?? request.id ?? index">
            <td>{{ (request.splashRequest ?? request.id) === undefined || (request.splashRequest ?? request.id) === null ? '—' : `#${request.splashRequest ?? request.id}` }}</td>
            <td>{{ request.model || request.modelKey || '—' }}</td>
            <td><code>{{ request.path || '/' }}</code></td>
            <td>{{ formatTokens(request.tokensIn) }}</td>
            <td>{{ formatTokens(request.cachedTokens) }}</td>
            <td class="prefill-cell">
              <small v-if="request.prefillStage === 'decoding'" class="prefill-meta">Decoding{{ request.ttftMs != null ? ` · TTFT ${formatDuration(request.ttftMs)}` : '' }}</small>
              <div v-else-if="request.prefillStage === 'prefilling'" class="prefill-content">
                <UiProgress :value="percent(request)" :label="request.prefillContextTokens != null ? 'Prefill progress' : 'Prefilling'" />
                <small class="prefill-meta">{{ prefillMeta(request) }}</small>
              </div>
              <span v-else>—</span>
            </td>
            <td>{{ request.effort && request.effort !== 'absent' ? request.effort : '—' }}</td>
            <td>{{ formatDuration(duration(request)) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <div v-if="queued.length" class="queued-queries">
      <strong>Queued</strong>
      <div v-for="(group, index) in queued" :key="index" class="queued-query">
        {{ Number(group.count) || 0 }}× {{ group.model || group.modelKey || '—' }}{{ group.oldestWaitMs ? ` · oldest ${formatDuration(group.oldestWaitMs)}` : '' }}
      </div>
    </div>
  </div>
</template>

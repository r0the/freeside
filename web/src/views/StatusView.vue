<script setup>
import { computed, watch } from 'vue'
import UiButton from '../components/UiButton.vue'
import UiSelect from '../components/UiSelect.vue'
import UiSummaryCard from '../components/UiSummaryCard.vue'
import MemoryChart from '../components/MemoryChart.vue'
import ActiveQueries from '../components/ActiveQueries.vue'
import StatisticsContent from '../components/StatisticsContent.vue'
import LogViewer from '../components/LogViewer.vue'
import { formatDate, formatUptime } from '../format'
import { loadLog, refreshContext, setStatus, state } from '../store'

const rangeOptions = [
  { value: 'session', label: 'Session' },
  { value: 'day', label: 'Day' },
  { value: 'week', label: 'Week' },
  { value: 'month', label: 'Month' },
  { value: 'all', label: 'All time' },
]
const proxy = computed(() => state.status?.proxy || {})
const memory = computed(() => state.status?.memory || proxy.value.memory)
const activeCount = computed(() => proxy.value.activeRequests ?? (Array.isArray(proxy.value.active) ? proxy.value.active.length : 0))
const queuedCount = computed(() => proxy.value.queuedRequests ?? (Array.isArray(proxy.value.queued) ? proxy.value.queued.length : 0))

async function refresh() {
  try {
    await refreshContext({ resetLog: true })
  } catch (error) {
    // refreshContext reports failures through the shared status message.
  }
}
async function refreshLog() {
  try {
    await loadLog(true)
    setStatus('')
  } catch (error) {
    setStatus(error.message)
  }
}

watch(() => state.statusRange, () => {
  refreshContext({ resetLog: true }).catch((error) => setStatus(error.message))
})
</script>

<template>
  <section class="view" aria-labelledby="status-title">
    <div class="view-header">
      <div>
        <p class="eyebrow">Observability</p>
        <h1 id="status-title">Status</h1>
        <p class="view-description">Live router, memory, statistics, and request information.</p>
      </div>
      <div class="header-controls">
        <UiSelect v-model="state.statusRange" label="Range" :options="rangeOptions" />
        <UiButton variant="secondary" @click="refresh">Refresh</UiButton>
      </div>
    </div>

    <div class="summary-grid">
      <UiSummaryCard label="Phase" :value="proxy.phase || 'Unknown'" :detail="proxy.version ? `Version ${proxy.version}` : ''" />
      <UiSummaryCard label="Current model" :value="proxy.currentModel || proxy.defaultModel || '—'" :detail="proxy.defaultModel ? `Default: ${proxy.defaultModel}` : ''" />
      <UiSummaryCard label="Active requests" :value="activeCount" :detail="`${queuedCount} queued`" :tone="activeCount ? 'warning' : 'success'" />
      <UiSummaryCard label="Uptime" :value="formatUptime(proxy.uptimeMs)" :detail="proxy.proxyStartedAt ? `Started ${formatDate(proxy.proxyStartedAt)}` : ''" />
    </div>

    <section class="panel" aria-labelledby="memory-title">
      <div class="panel-heading"><h2 id="memory-title">Memory usage</h2></div>
      <MemoryChart :memory="memory" />
    </section>

    <section class="panel" aria-labelledby="requests-title">
      <div class="panel-heading"><h2 id="requests-title">Active queries</h2><span class="panel-caption">Active &amp; queued</span></div>
      <ActiveQueries :proxy="proxy" />
    </section>

    <StatisticsContent :data="state.status || {}" target="status" :range="state.statusRange" :proxy="proxy" />

    <section class="panel log-panel" aria-labelledby="splash-log-title">
      <div class="panel-heading log-heading">
        <div><h2 id="splash-log-title">Splash log</h2><span class="panel-caption">Streaming process output</span></div>
        <div class="header-controls">
          <label class="checkbox-label" for="log-auto-scroll"><input id="log-auto-scroll" v-model="state.logAutoScroll" type="checkbox"> Auto-scroll</label>
          <UiButton size="small" variant="ghost" @click="refreshLog">Refresh</UiButton>
        </div>
      </div>
      <LogViewer :lines="state.logLines" :auto-scroll="state.logAutoScroll" :meta="state.logMeta" />
    </section>
  </section>
</template>

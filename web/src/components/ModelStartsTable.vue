<script setup>
import { computed } from 'vue'
import { formatDateTime, formatDuration } from '../format'
import UiBadge from './UiBadge.vue'

const props = defineProps({
  starts: { type: Array, default: () => [] },
  limit: { type: Number, default: 10 },
})
const list = computed(() => Array.isArray(props.starts) ? props.starts.slice(0, props.limit) : [])

function tone(start) {
  if (start.outcome === 'ready') return 'success'
  if (start.outcome === 'not_available') return 'warning'
  return 'danger'
}
function label(start) {
  if (start.outcome === 'ready') return 'Ready'
  if (start.outcome === 'not_available') return 'Not downloaded'
  return 'Error'
}
</script>

<template>
  <div class="table-wrap">
    <table class="data-table">
      <thead><tr><th>Time</th><th>Model</th><th>Result</th><th>Duration</th><th>Error</th></tr></thead>
      <tbody>
        <tr v-if="!list.length"><td colspan="5">No model starts recorded yet.</td></tr>
        <tr v-for="(start, index) in list" :key="`${start.startedAt}-${index}`">
          <td>{{ formatDateTime(start.startedAt) }}</td>
          <td>{{ start.model || start.modelKey || '—' }}</td>
          <td><UiBadge :text="label(start)" :tone="tone(start)" /></td>
          <td>{{ formatDuration(start.durationMs) }}</td>
          <td>{{ start.error || '—' }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

<script setup>
import { computed } from 'vue'
import { formatDuration, formatRate, formatTokens } from '../format'

const props = defineProps({
  byModel: { type: Object, default: null },
  totals: { type: Object, default: null },
})

const entries = computed(() => Object.entries(props.byModel && typeof props.byModel === 'object' ? props.byModel : {})
  .filter(([, aggregate]) => aggregate && typeof aggregate === 'object')
  .sort((left, right) => (Number(right[1].requests) || 0) - (Number(left[1].requests) || 0)))
</script>

<template>
  <div class="table-wrap">
    <table class="data-table">
      <thead>
        <tr>
          <th>Model</th><th>Requests</th><th>Tokens in</th><th>Tokens out</th>
          <th>TTFT avg</th><th>Prefill avg tok/s</th><th>Decode avg tok/s</th><th>Avg duration</th>
        </tr>
      </thead>
      <tbody>
        <tr v-if="!entries.length">
          <td colspan="8">No requests in this range yet.</td>
        </tr>
        <tr v-for="[name, aggregate] in entries" :key="name">
          <td>{{ name }}</td>
          <td>{{ formatTokens(aggregate.requests ?? 0) }}</td>
          <td>{{ formatTokens(aggregate.tokensIn) }}</td>
          <td>{{ formatTokens(aggregate.tokensOut) }}</td>
          <td>{{ formatDuration(aggregate.ttftAvgMs) }}</td>
          <td>{{ formatRate(aggregate.prefillTokPerSec) }}</td>
          <td>{{ formatRate(aggregate.decodeTokPerSec) }}</td>
          <td>{{ formatDuration(aggregate.avgDurationMs) }}</td>
        </tr>
        <tr v-if="totals && entries.length" class="total-row">
          <td>Total</td>
          <td>{{ formatTokens(totals.requests ?? 0) }}</td>
          <td>{{ formatTokens(totals.tokensIn) }}</td>
          <td>{{ formatTokens(totals.tokensOut) }}</td>
          <td>{{ formatDuration(totals.ttftAvgMs) }}</td>
          <td>{{ formatRate(totals.prefillTokPerSec) }}</td>
          <td>{{ formatRate(totals.decodeTokPerSec) }}</td>
          <td>{{ formatDuration(totals.avgDurationMs) }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</template>

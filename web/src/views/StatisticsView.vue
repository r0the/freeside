<script setup>
import { computed, watch } from 'vue'
import UiButton from '../components/UiButton.vue'
import UiSelect from '../components/UiSelect.vue'
import StatisticsContent from '../components/StatisticsContent.vue'
import { loadStatistics, refreshContext, setStatus, state } from '../store'

const rangeOptions = [
  { value: 'session', label: 'Session' },
  { value: 'day', label: 'Day' },
  { value: 'week', label: 'Week' },
  { value: 'month', label: 'Month' },
  { value: 'all', label: 'All time' },
]
const proxy = computed(() => state.lastStatus?.proxy || {})
async function refresh() {
  try {
    await refreshContext()
  } catch {
    // Errors are displayed in the top bar by the store.
  }
}

watch(() => state.statsRange, () => {
  loadStatistics().then(() => setStatus('')).catch((error) => setStatus(error.message))
})
</script>

<template>
  <section class="view" aria-labelledby="statistics-title">
    <div class="view-header">
      <div>
        <p class="eyebrow">Insights</p>
        <h1 id="statistics-title">Statistics</h1>
        <p class="view-description">Usage and generation metrics across your models.</p>
      </div>
      <div class="header-controls">
        <UiSelect v-model="state.statsRange" label="Range" :options="rangeOptions" />
        <UiButton variant="secondary" @click="refresh">Refresh</UiButton>
      </div>
    </div>
    <StatisticsContent :data="state.statistics || {}" target="statistics" :range="state.statsRange" :proxy="proxy" />
  </section>
</template>

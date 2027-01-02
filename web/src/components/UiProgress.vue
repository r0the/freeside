<script setup>
import { computed } from 'vue'

const props = defineProps({
  value: {
    type: Number,
    default: null,
  },
  label: {
    type: String,
    required: true,
  },
  detail: {
    type: String,
    default: '',
  },
})

const numericValue = computed(() => (
  typeof props.value === 'number' && Number.isFinite(props.value) ? props.value : null
))
const determinate = computed(() => numericValue.value !== null)
const percent = computed(() => (
  determinate.value ? Math.min(100, Math.max(0, numericValue.value)) : 0
))
const percentLabel = computed(() => `${Math.round(percent.value)} %`)
</script>

<template>
  <div
    class="download-progress"
    :class="{ 'download-progress-indeterminate': !determinate }"
  >
    <div class="download-progress-label">
      <span class="download-progress-file">{{ props.label }}</span>
      <span v-if="determinate">{{ percentLabel }}</span>
    </div>
    <div
      class="download-progress-track"
      role="progressbar"
      :aria-label="props.label"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-valuenow="determinate ? percent : undefined"
      :aria-valuetext="determinate ? percentLabel : 'In progress'"
    >
      <div
        class="download-progress-bar"
        :style="determinate ? { width: `${percent}%` } : undefined"
      />
    </div>
    <small v-if="props.detail" class="download-progress-detail">{{ props.detail }}</small>
  </div>
</template>

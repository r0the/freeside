<script setup>
import { computed } from 'vue'

const props = defineProps({
  label: {
    type: String,
    required: true,
  },
  value: {
    type: [String, Number],
    required: true,
  },
  detail: {
    type: [String, Number],
    default: '',
  },
  tone: {
    type: String,
    default: '',
    validator: (value) => ['', 'success', 'warning', 'danger', 'primary', 'neutral'].includes(value),
  },
})

const hasDetail = computed(() => props.detail !== '' && props.detail !== null && props.detail !== undefined)
const toneClass = computed(() => props.tone ? `tone-${props.tone}` : '')
</script>

<template>
  <article class="summary-card" :class="toneClass">
    <span class="summary-label">{{ props.label }}</span>
    <span class="summary-value">{{ props.value }}</span>
    <span v-if="hasDetail" class="summary-detail">{{ props.detail }}</span>
  </article>
</template>

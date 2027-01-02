<script setup>
import { computed } from 'vue'

const props = defineProps({
  kind: { type: String, default: 'context' },
  mode: { type: String, default: '' },
})

const icon = computed(() => {
  const mode = props.mode.toLowerCase()
  if (['text', 'image', 'audio', 'video'].includes(mode)) return mode
  return props.kind
})
</script>

<template>
  <svg
    class="capability-icon"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.7"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <template v-if="icon === 'input'">
      <path d="M4 12h11" />
      <path d="m11 8 4 4-4 4" />
      <path d="M20 5v14" />
    </template>
    <template v-else-if="icon === 'output'">
      <path d="M20 12H9" />
      <path d="m13 8-4 4 4 4" />
      <path d="M4 5v14" />
    </template>
    <template v-else-if="icon === 'context'">
      <path d="M5 7h14M5 12h14M5 17h14" />
      <path d="M8 4v3M8 9v3M8 14v3" />
    </template>
    <template v-else-if="icon === 'reasoning'">
      <path d="M12 3a4 4 0 0 0-4 4v1a4 4 0 0 0-2 7 4 4 0 0 0 6 4 4 4 0 0 0 6-4 4 4 0 0 0-2-7V7a4 4 0 0 0-4-4Z" />
      <path d="M12 7v10M9 10h6M9 14h6" />
    </template>
    <template v-else-if="icon === 'parameters'">
      <path d="M4 7h16M4 17h16" />
      <circle cx="9" cy="7" r="2" fill="var(--surface)" />
      <circle cx="15" cy="17" r="2" fill="var(--surface)" />
    </template>
    <template v-else-if="icon === 'completion'">
      <path d="M6 3h12v18H6z" />
      <path d="M9 8h6M9 12h6M9 16h4" />
    </template>
    <template v-else-if="icon === 'image'">
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <circle cx="8" cy="9" r="1.5" />
      <path d="m4 17 5-5 4 4 3-3 4 4" />
    </template>
    <template v-else-if="icon === 'audio'">
      <path d="M4 10v4M8 7v10M12 4v16M16 7v10M20 10v4" />
    </template>
    <template v-else-if="icon === 'video'">
      <rect x="3" y="5" width="14" height="14" rx="2" />
      <path d="m17 10 4-2v8l-4-2" />
    </template>
    <template v-else>
      <path d="M4 6h16M4 10h16M4 14h10M4 18h10" />
    </template>
  </svg>
</template>

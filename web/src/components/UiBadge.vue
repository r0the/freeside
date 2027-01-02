<script setup>
const props = defineProps({
  text: {
    type: String,
    required: true,
  },
  tone: {
    type: String,
    default: 'neutral',
    validator: (value) => ['success', 'warning', 'danger', 'primary', 'neutral'].includes(value),
  },
})
</script>

<template>
  <span
    class="badge"
    :class="props.tone === 'neutral' ? '' : `badge-${props.tone}`"
  >{{ props.text }}</span>
</template>

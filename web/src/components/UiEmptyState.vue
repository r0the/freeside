<script setup>
const props = defineProps({
  message: {
    type: String,
    required: true,
  },
})
</script>

<template>
  <div class="empty-state">{{ props.message }}</div>
</template>

<script setup>
const props = defineProps({
  title: {
    type: String,
    required: true,
  },
  caption: {
    type: String,
    default: '',
  },
})
</script>

<template>
  <section class="panel">
    <div class="panel-heading">
      <div>
        <h2>{{ props.title }}</h2>
        <p v-if="props.caption" class="panel-caption">{{ props.caption }}</p>
      </div>
      <slot name="actions" />
    </div>
    <slot />
  </section>
</template>

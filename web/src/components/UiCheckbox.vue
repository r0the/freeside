<script setup>
import { computed } from 'vue'
import { CheckboxIndicator, CheckboxRoot } from 'reka-ui'

const props = defineProps({
  modelValue: {
    type: Boolean,
    default: false,
  },
  label: {
    type: String,
    required: true,
  },
  disabled: {
    type: Boolean,
    default: false,
  },
})

const emit = defineEmits(['update:modelValue'])

const checkboxValue = computed({
  get: () => props.modelValue,
  set: (value) => emit('update:modelValue', value),
})
</script>

<template>
  <label class="checkbox-label">
    <CheckboxRoot
      v-model="checkboxValue"
      class="checkbox-root"
      :disabled="props.disabled"
      :aria-label="props.label"
    >
      <CheckboxIndicator class="checkbox-indicator">
        <span aria-hidden="true">✓</span>
      </CheckboxIndicator>
    </CheckboxRoot>
    <span>{{ props.label }}</span>
  </label>
</template>

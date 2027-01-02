<script setup>
import { computed } from 'vue'
import {
  SelectContent,
  SelectIcon,
  SelectItem,
  SelectItemIndicator,
  SelectItemText,
  SelectPortal,
  SelectRoot,
  SelectTrigger,
  SelectValue,
  SelectViewport,
} from 'reka-ui'

const props = defineProps({
  modelValue: { type: String, default: '' },
  options: {
    type: Array,
    default: () => [],
    validator: (options) => options.every((option) => option && typeof option.value === 'string' && typeof option.label === 'string'),
  },
  placeholder: { type: String, default: 'Choose…' },
  label: { type: String, default: '' },
  disabled: { type: Boolean, default: false },
  required: { type: Boolean, default: false },
  id: { type: String, default: undefined },
})
const emit = defineEmits(['update:modelValue'])
const selectValue = computed({
  get: () => props.modelValue,
  set: (value) => emit('update:modelValue', value),
})
</script>

<template>
  <div class="compact-label">
    <span v-if="props.label">{{ props.label }}</span>
    <SelectRoot v-model="selectValue" :disabled="props.disabled">
      <SelectTrigger
        :id="props.id"
        class="select-trigger"
        :aria-label="props.label || props.placeholder"
        :aria-required="props.required ? 'true' : undefined"
      >
        <SelectValue class="select-value" :placeholder="props.placeholder" />
        <SelectIcon class="select-icon" aria-hidden="true">▾</SelectIcon>
      </SelectTrigger>
      <SelectPortal>
        <SelectContent class="select-content" position="popper" :side-offset="4">
          <SelectViewport class="select-viewport">
            <SelectItem
              v-for="option in props.options"
              :key="option.value"
              class="select-item"
              :value="option.value"
              :disabled="option.disabled"
            >
              <SelectItemText>{{ option.label }}</SelectItemText>
              <SelectItemIndicator class="select-item-indicator" aria-hidden="true">✓</SelectItemIndicator>
            </SelectItem>
          </SelectViewport>
        </SelectContent>
      </SelectPortal>
    </SelectRoot>
  </div>
</template>

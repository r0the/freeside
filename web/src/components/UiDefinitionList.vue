<script setup>
import { computed } from 'vue'
import { formatValue } from '../format'

defineOptions({ name: 'UiDefinitionList' })
const props = defineProps({
  value: { type: null, default: null },
})
const isArray = computed(() => Array.isArray(props.value))
const isObject = computed(() => props.value !== null && typeof props.value === 'object' && !isArray.value)
const entries = computed(() => isObject.value ? Object.entries(props.value) : [])
const isEmpty = computed(() => props.value === undefined || props.value === null || props.value === '')
const isEmptyArray = computed(() => isArray.value && props.value.length === 0)
</script>

<template>
  <span v-if="isEmpty" class="value-value">—</span>
  <span v-else-if="isEmptyArray" class="value-value">None</span>
  <ul v-else-if="isArray" class="nested-list">
    <li v-for="(entry, index) in value" :key="index"><UiDefinitionList :value="entry" /></li>
  </ul>
  <dl v-else-if="isObject" class="value-list">
    <div v-for="[key, entry] in entries" :key="key" class="value-row">
      <dt class="value-key">{{ key }}</dt>
      <dd class="value-value"><UiDefinitionList :value="entry" /></dd>
    </div>
  </dl>
  <span v-else class="value-value">{{ formatValue(value) }}</span>
</template>

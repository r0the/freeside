<script setup>
import { computed, nextTick, ref, watch } from 'vue'
import { formatValue } from '../format'

const props = defineProps({
  lines: { type: Array, default: () => [] },
  autoScroll: { type: Boolean, default: true },
  meta: { type: Object, default: () => ({}) },
})
const container = ref(null)
const metaText = computed(() => {
  const parts = []
  if (props.meta.truncated) parts.push('Output truncated')
  if (props.meta.droppedLines) parts.push(`${props.meta.droppedLines} line(s) dropped`)
  if (props.meta.hasMore) parts.push('More output available')
  return parts.join(' · ')
})

function lineText(line) {
  if (typeof line === 'string') return line
  if (line && typeof line === 'object' && typeof line.line === 'string') {
    const sequence = line.seq === undefined ? '' : `[${line.seq}] `
    const timestamp = line.ts ? `${line.ts} ` : ''
    return `${sequence}${timestamp}${line.line}`
  }
  return formatValue(line)
}

async function scrollToBottom() {
  await nextTick()
  if (container.value && props.autoScroll) container.value.scrollTop = container.value.scrollHeight
}
watch(() => props.lines.length, scrollToBottom)
watch(() => props.autoScroll, scrollToBottom)
</script>

<template>
  <div ref="container" class="log-viewer" role="log" aria-live="off">
    <div v-if="!lines.length" class="log-line">Waiting for log output…</div>
    <div v-for="(line, index) in lines" v-else :key="index" class="log-line">{{ lineText(line) }}</div>
  </div>
  <p v-if="metaText" class="panel-caption log-meta">{{ metaText }}</p>
</template>

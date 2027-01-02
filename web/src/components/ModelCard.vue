<script setup>
import { computed } from 'vue'
import { availabilityInfo, formatValue } from '../format'
import { capabilityItems, isActiveModel, isDefaultModel, modelKey, modelName } from '../model'
import UiBadge from './UiBadge.vue'
import UiButton from './UiButton.vue'
import UiProgress from './UiProgress.vue'

const props = defineProps({
  model: { type: Object, required: true },
  admin: { type: Boolean, default: false },
})
const emit = defineEmits(['action'])
const key = computed(() => modelKey(props.model))
const availability = computed(() => availabilityInfo(props.model.availability))
const capabilities = computed(() => capabilityItems(props.model))
const progress = computed(() => {
  const download = props.model.availability?.download
  if (!download) return null
  const raw = Number(download.percent)
  if (Number.isFinite(raw)) return Math.min(100, Math.max(0, raw))
  if (Number.isFinite(Number(download.doneBytes)) && Number(download.totalBytes) > 0) {
    return (Number(download.doneBytes) / Number(download.totalBytes)) * 100
  }
  return null
})
const progressDetail = computed(() => {
  const download = props.model.availability?.download
  if (!download) return ''
  const parts = []
  if (download.doneBytes != null) parts.push(`${download.doneBytes} / ${download.totalBytes ?? '?'} bytes`)
  if (download.bytesPerSecond) parts.push(`${download.bytesPerSecond} bytes/s`)
  if (download.file && download.repo) parts.push(`Repo: ${download.repo}`)
  return parts.join(' · ')
})
const preparing = computed(() => ['checking', 'downloading', 'finalizing', 'cancelling'].includes(availability.value.state))
</script>

<template>
  <article class="model-card" :class="{ 'public-model-card': !admin }">
    <div class="model-card-header">
      <div>
        <h3>{{ modelName(model) }}</h3>
        <p v-if="admin">Key: {{ key }}</p>
        <p v-if="model.id">Model ID: {{ model.id }}</p>
        <p v-if="model.huggingFaceId">Hugging Face ID: {{ model.huggingFaceId }}</p>
      </div>
      <div class="model-badges">
        <UiBadge v-if="isDefaultModel(model)" text="Default" tone="success" />
        <UiBadge v-if="!isActiveModel(model)" text="Inactive" tone="warning" />
        <UiBadge :text="availability.label" :tone="availability.tone" />
        <UiBadge v-if="model.state" :text="formatValue(model.state)" tone="warning" />
        <small v-if="availability.error">{{ availability.error }}</small>
      </div>
    </div>
    <UiProgress
      v-if="availability.download"
      :value="progress"
      :label="availability.download.file || availability.download.repo || 'Downloading…'"
      :detail="progressDetail"
    />
    <div v-if="admin && (model.generationDefaults || model.lora)" class="model-meta">
      <div v-if="model.generationDefaults">Generation: {{ formatValue(model.generationDefaults) }}</div>
      <div v-if="model.lora">LoRA: {{ formatValue(model.lora) }}</div>
    </div>
    <section class="capabilities">
      <h4>Capabilities</h4>
      <div v-if="!capabilities.length" class="capability-empty">No capabilities reported.</div>
      <div v-else class="capability-grid">
        <div v-for="item in capabilities" :key="item.label" class="capability-item">
          <span class="capability-icon-wrap" aria-hidden="true">◇</span>
          <span class="capability-copy"><span class="capability-label">{{ item.label }}</span><span class="capability-value">{{ item.value }}</span></span>
        </div>
      </div>
    </section>
    <div v-if="admin" class="model-actions">
      <UiButton size="small" variant="secondary" @click="emit('action', 'edit', model)">Edit</UiButton>
      <UiButton size="small" variant="secondary" @click="emit('action', 'toggle-active', model)">{{ isActiveModel(model) ? 'Deactivate' : 'Activate' }}</UiButton>
      <UiButton v-if="!isDefaultModel(model)" size="small" variant="secondary" @click="emit('action', 'default', model)">Set default</UiButton>
      <UiButton v-if="preparing" size="small" variant="danger-soft" @click="emit('action', 'cancel', model)">Cancel</UiButton>
      <UiButton v-else-if="availability.state !== 'available'" size="small" variant="secondary" @click="emit('action', 'download', model)">Download</UiButton>
      <UiButton size="small" variant="secondary" :disabled="availability.state !== 'available' && !model.current" :title="availability.state !== 'available' && !model.current ? 'Download the model first' : 'Load this model in Splash'" @click="emit('action', 'switch', model)">Switch</UiButton>
      <UiButton v-if="model.lora" size="small" variant="secondary" @click="emit('action', 'lora', model)">LoRA</UiButton>
      <UiButton size="small" variant="danger-soft" @click="emit('action', 'remove', model)">Remove</UiButton>
    </div>
  </article>
</template>

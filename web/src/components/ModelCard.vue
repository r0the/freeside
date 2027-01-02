<script setup>
import { computed } from 'vue'
import { availabilityInfo } from '../format'
import {
  capabilityItems,
  generationDetails,
  isActiveModel,
  isDefaultModel,
  loraDetails,
  modelKey,
  modelName,
} from '../model'
import CapabilityIcon from './CapabilityIcon.vue'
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
const generation = computed(() => generationDetails(props.model))
const lora = computed(() => loraDetails(props.model))
const stateLabel = computed(() => {
  const value = props.model.state
  if (typeof value === 'string' || typeof value === 'number') return String(value)
  if (value && typeof value === 'object') {
    const label = value.label || value.state
    return typeof label === 'string' || typeof label === 'number' ? String(label) : 'Unknown'
  }
  return ''
})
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
      <div class="model-identity">
        <h3>{{ modelName(model) }}</h3>
        <div v-if="admin" class="model-identifiers">
          <span v-if="key" class="model-identifier"><span>Key</span><code>{{ key }}</code></span>
          <span v-if="model.id" class="model-identifier"><span>API ID</span><code>{{ model.id }}</code></span>
          <span v-if="model.huggingFaceId" class="model-identifier"><span>Hugging Face</span><code>{{ model.huggingFaceId }}</code></span>
        </div>
      </div>
      <div class="model-badges">
        <UiBadge v-if="isDefaultModel(model)" text="Default" tone="success" />
        <UiBadge v-if="!isActiveModel(model)" text="Inactive" tone="warning" />
        <UiBadge :text="availability.label" :tone="availability.tone" />
        <UiBadge v-if="stateLabel" :text="stateLabel" tone="warning" />
        <small v-if="availability.error">{{ availability.error }}</small>
      </div>
    </div>
    <UiProgress
      v-if="availability.download"
      :value="progress"
      :label="availability.download.file || availability.download.repo || 'Downloading…'"
      :detail="progressDetail"
    />
    <div v-if="admin && (generation.length || lora.length)" class="model-meta">
      <div v-if="generation.length" class="model-meta-item">
        <span class="model-meta-label">Generation</span>
        <span class="model-meta-values"><span v-for="detail in generation" :key="detail" class="model-meta-value">{{ detail }}</span></span>
      </div>
      <div v-if="lora.length" class="model-meta-item">
        <span class="model-meta-label">LoRA</span>
        <span class="model-meta-values"><span v-for="detail in lora" :key="detail" class="model-meta-value">{{ detail }}</span></span>
      </div>
    </div>
    <section class="capabilities" aria-label="Capabilities">
      <div v-if="!capabilities.length" class="capability-empty">No capabilities reported.</div>
      <div v-else class="capability-grid">
        <div v-for="item in capabilities" :key="item.label" class="capability-item" :class="`capability-${item.kind}`">
          <span class="capability-icon-wrap" aria-hidden="true"><CapabilityIcon :kind="item.kind" /></span>
          <span class="capability-copy">
            <span class="capability-label">{{ item.label }}</span>
            <span v-if="item.modes?.length" class="capability-modes">
              <span v-for="mode in item.modes" :key="mode" class="capability-mode">
                <CapabilityIcon :kind="item.kind" :mode="mode" />
                <span>{{ mode }}</span>
              </span>
            </span>
            <span v-else class="capability-value">{{ item.value }}</span>
          </span>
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

<script setup>
import { computed } from 'vue'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiDefinitionList from '../components/UiDefinitionList.vue'
import UiPanel from '../components/UiPanel.vue'
import ModelCard from '../components/ModelCard.vue'
import { modelKey, modelName } from '../model'
import {
  deleteModelWeights,
  downloadLora,
  isAdmin,
  loadLora,
  loadModels,
  modelRequestAction,
  openAddModel,
  openConfirm,
  openEditModel,
  removeModel,
  setStatus,
  state,
} from '../store'

const admin = computed(isAdmin)
const catalog = computed(() => state.catalog || { models: [], removed: [], defaultModel: null })
const models = computed(() => admin.value ? catalog.value.models : state.publicModels)
const catalogTitle = computed(() => admin.value ? 'Model catalog' : 'Available models')
const description = computed(() => admin.value
  ? 'Configure model IDs, generation defaults, downloads, and LoRAs.'
  : 'Locally available models and their capabilities from /v1/models.')
const catalogMeta = computed(() => admin.value
  ? `${catalog.value.models.length} model(s)${catalog.value.defaultModel ? ` · Default: ${catalog.value.defaultModel}` : ''}`
  : `${models.value.length} available model(s) · /v1/models`)

async function refresh() {
  try {
    await loadModels()
    setStatus('')
  } catch (error) {
    setStatus(error.message)
  }
}

async function handleAction(action, model) {
  try {
    if (action === 'edit') {
      openEditModel(model)
      return
    }
    if (action === 'remove') {
      const replacements = catalog.value.models.filter((candidate) => modelKey(candidate) !== modelKey(model))
      openConfirm({
        title: 'Remove model',
        message: `Remove “${modelName(model)}” from the catalog?`,
        models: replacements,
        onConfirm: ({ replacement }) => removeModel(modelKey(model), replacement),
      })
      return
    }
    if (action === 'lora') {
      await loadLora(modelKey(model))
      return
    }
    await modelRequestAction(modelKey(model), action)
  } catch (error) {
    setStatus(error.message)
  }
}

function deleteWeights(model) {
  openConfirm({
    title: 'Delete model weights',
    message: `Permanently delete the downloaded weights for “${modelName(model)}”? This cannot be undone.`,
    requireKey: model.key,
    onConfirm: () => deleteModelWeights(model),
  })
}

async function download() {
  try {
    await downloadLora()
  } catch {
    // The store already publishes the error.
  }
}

function closeLora() {
  state.loraKey = null
  state.loraData = null
}
</script>

<template>
  <section class="view" aria-labelledby="models-title">
    <div class="view-header">
      <div>
        <p class="eyebrow">Catalog</p>
        <h1 id="models-title">Models</h1>
        <p class="view-description">{{ description }}</p>
      </div>
      <div class="header-controls">
        <UiButton v-if="admin" variant="primary" @click="openAddModel">Add model</UiButton>
        <UiButton variant="secondary" @click="refresh">Refresh catalog</UiButton>
      </div>
    </div>

    <UiPanel :title="catalogTitle" :caption="catalogMeta">
      <div v-if="models.length" class="model-list">
        <ModelCard v-for="model in models" :key="modelKey(model) || model.id" :model="model" :admin="admin" @action="handleAction" />
      </div>
      <UiEmptyState v-else :message="admin ? 'No models in the catalog yet.' : 'No locally available models reported by /v1/models.'" />
    </UiPanel>

    <section v-if="admin" class="panel removed-models" aria-labelledby="removed-models-title">
      <div class="panel-heading"><h2 id="removed-models-title">Removed models</h2></div>
      <div v-if="catalog.removed.length" class="removed-model-list">
        <div v-for="model in catalog.removed" :key="modelKey(model)" class="removed-model-item">
          <h3>{{ modelName(model) }}</h3>
          <p>{{ [ `Key: ${modelKey(model)}`, model.id ? `Model ID: ${model.id}` : '', model.huggingFaceId ? `Hugging Face ID: ${model.huggingFaceId}` : '' ].filter(Boolean).join(' · ') }}</p>
          <UiButton size="small" variant="danger-soft" @click="deleteWeights(model)">Delete weights</UiButton>
        </div>
      </div>
      <p v-else class="panel-caption">No removed models.</p>
    </section>

    <section v-if="state.loraKey" class="panel" aria-labelledby="lora-title">
      <div class="panel-heading">
        <h2 id="lora-title">LoRA details</h2>
        <UiButton size="small" variant="ghost" @click="closeLora">Close</UiButton>
      </div>
      <UiDefinitionList :value="state.loraData" />
      <UiButton variant="secondary" @click="download">Download LoRA</UiButton>
    </section>
  </section>
</template>

<script setup>
import { computed, reactive, watch } from 'vue'
import { modelKey, modelParametersFrom } from '../model'
import {
  addModel,
  closeModelDialogs,
  setStatus,
  state,
  updateModel,
} from '../store'
import UiButton from './UiButton.vue'
import UiCheckbox from './UiCheckbox.vue'
import UiDialog from './UiDialog.vue'
import UiSelect from './UiSelect.vue'

function blankForm() {
  return {
    family: '',
    format: '',
    variant: '',
    id: '',
    name: '',
    temperature: '',
    topP: '',
    topK: '',
    maxCompletionTokens: '',
    loraId: '',
    loraRevision: '',
    loraPath: '',
    active: true,
    default: false,
  }
}

const form = reactive(blankForm())
const isEdit = computed(() => state.dialogs.editModel)
const dialogOpen = computed(() => state.dialogs.addModel || state.dialogs.editModel)
const families = computed(() => Array.isArray(state.presets) ? state.presets : [])
const familyOptions = computed(() => families.value.map((family, index) => ({
  value: String(index),
  label: family.family || `Model ${index + 1}`,
})))
const selectedFamily = computed(() => {
  if (form.family === '') return null
  const index = Number(form.family)
  return Number.isInteger(index) && index >= 0 ? families.value[index] || null : null
})
const formatOptions = computed(() => (selectedFamily.value?.formats || []).map((format, index) => ({
  value: String(index),
  label: format.format || `Format ${index + 1}`,
})))
const selectedFormat = computed(() => {
  if (!selectedFamily.value || form.format === '') return null
  const index = Number(form.format)
  return Number.isInteger(index) && index >= 0 ? selectedFamily.value.formats?.[index] || null : null
})
const variantOptions = computed(() => (selectedFormat.value?.variants || []).map((variant, index) => ({
  value: String(index),
  label: `${variant.kind ? `${variant.kind} · ` : ''}${variant.label || variant.name || `Variant ${index + 1}`}`,
})))
const selectedVariant = computed(() => {
  if (!selectedFormat.value || form.variant === '') return null
  const index = Number(form.variant)
  return Number.isInteger(index) && index >= 0 ? selectedFormat.value.variants?.[index] || null : null
})
const huggingFaceId = computed(() => isEdit.value
  ? state.editingModel?.huggingFaceId || '—'
  : selectedVariant.value?.huggingFaceId || '—')
const showFormat = computed(() => !isEdit.value && (selectedFamily.value?.formats || []).length > 1)

function applyPreset(preset) {
  if (!preset) return
  form.name = preset.name || ''
  const generation = preset.generationDefaults || {}
  form.temperature = generation.temperature ?? ''
  form.topP = generation.topP ?? ''
  form.topK = generation.topK ?? ''
  form.maxCompletionTokens = preset.maxCompletionTokens ?? ''
  const lora = preset.lora || {}
  form.loraId = lora.id || ''
  form.loraRevision = lora.revision || ''
  form.loraPath = lora.path || ''
  form.default = Boolean(preset.default)
}

function fillEdit(model) {
  if (!model) return
  Object.assign(form, blankForm())
  form.id = model.id || ''
  form.name = model.name || model.id || ''
  const generation = model.generationDefaults || {}
  form.temperature = generation.temperature ?? ''
  form.topP = generation.topP ?? ''
  form.topK = generation.topK ?? ''
  form.maxCompletionTokens = model.maxCompletionTokens ?? ''
  const lora = model.lora || {}
  form.loraId = lora.id || ''
  form.loraRevision = lora.revision || ''
  form.loraPath = lora.path || ''
  form.active = model.active !== false && model.isActive !== false && model.is_active !== false
  form.default = Boolean(model.default || model.is_default || model.isDefault)
}

watch([dialogOpen, isEdit], ([open, edit]) => {
  if (!open) return
  if (edit) fillEdit(state.editingModel)
  else Object.assign(form, blankForm())
})
watch(() => state.editingModel, (model) => {
  if (state.dialogs.editModel) fillEdit(model)
})

watch(() => form.family, () => {
  if (isEdit.value) return
  form.format = ''
  form.variant = ''
  const formats = selectedFamily.value?.formats || []
  if (formats.length === 1) form.format = '0'
})
watch(() => form.format, () => {
  if (isEdit.value) return
  form.variant = ''
})
watch(() => form.variant, () => {
  if (!isEdit.value) applyPreset(selectedVariant.value)
})

function openChange(open) {
  if (!open) closeModelDialogs()
}

async function submit() {
  try {
    const parameters = modelParametersFrom(form)
    const common = {
      name: form.name,
      generationDefaults: parameters.generationDefaults,
      lora: parameters.lora,
      maxCompletionTokens: parameters.maxCompletionTokens,
      active: form.active,
      default: form.default,
    }
    if (isEdit.value) {
      const key = modelKey(state.editingModel)
      if (!key) return
      await updateModel(key, { ...common, id: form.id.trim() })
    } else {
      const preset = selectedVariant.value
      if (!preset) throw new Error('Choose a curated model variant.')
      await addModel({
        ...common,
        preset: preset.huggingFaceId,
        id: form.id.trim() || undefined,
      })
    }
  } catch (error) {
    setStatus(error.message)
  }
}
</script>

<template>
  <UiDialog
    :open="dialogOpen"
    :title="isEdit ? 'Edit model' : 'Add a model'"
    description="Catalog entry"
    wide
    @update:open="openChange"
  >
    <form class="dialog-body stack-form" @submit.prevent="submit">
      <p class="eyebrow">Catalog entry</p>
      <div v-if="isEdit" class="form-grid">
        <span class="form-label">Key</span><code class="readonly-value">{{ modelKey(state.editingModel) || '—' }}</code>
        <span class="form-label">Hugging Face ID</span><code class="readonly-value">{{ huggingFaceId }}</code>
      </div>
      <div v-else class="form-grid">
        <label for="model-family">Model</label>
        <UiSelect id="model-family" v-model="form.family" :options="familyOptions" placeholder="Choose a model…" required />
        <template v-if="showFormat">
          <label for="model-format">Format</label>
          <UiSelect id="model-format" v-model="form.format" :options="formatOptions" placeholder="Choose a format…" required />
        </template>
        <label for="model-variant">Variant</label>
        <UiSelect id="model-variant" v-model="form.variant" :options="variantOptions" placeholder="Choose a variant…" required />
        <span class="form-label">Hugging Face ID</span><code class="readonly-value">{{ huggingFaceId }}</code>
      </div>
      <div class="form-grid">
        <label for="model-id">Model ID <span class="label-hint">{{ isEdit ? 'OpenAI API' : 'OpenAI API · defaults to Hugging Face ID' }}</span></label>
        <input id="model-id" v-model="form.id" name="id" :placeholder="isEdit ? 'OpenAI model id' : 'Optional'" :required="isEdit">
        <label for="model-name">Display name</label>
        <input id="model-name" v-model="form.name" name="name" placeholder="Model name" required>
        <label for="model-temperature">Temperature</label>
        <input id="model-temperature" v-model="form.temperature" name="temperature" type="number" step="any" min="0" max="2" placeholder="Default">
        <label for="model-top-p">Top P</label>
        <input id="model-top-p" v-model="form.topP" name="topP" type="number" step="any" min="0" max="1" placeholder="Default">
        <label for="model-top-k">Top K</label>
        <input id="model-top-k" v-model="form.topK" name="topK" type="number" step="1" min="0" placeholder="Default">
        <label for="model-max-completion-tokens">Max completion tokens <span class="label-hint">OpenAI API</span></label>
        <input id="model-max-completion-tokens" v-model="form.maxCompletionTokens" name="maxCompletionTokens" type="number" step="1" min="1" placeholder="Optional">
        <label for="model-lora-id">LoRA ID</label>
        <input id="model-lora-id" v-model="form.loraId" name="loraId" placeholder="Optional">
        <label for="model-lora-revision">LoRA revision</label>
        <input id="model-lora-revision" v-model="form.loraRevision" name="loraRevision" placeholder="Optional">
        <label for="model-lora-path">LoRA path</label>
        <input id="model-lora-path" v-model="form.loraPath" name="loraPath" placeholder="Optional">
      </div>
      <UiCheckbox v-model="form.active" label="Active (visible in /v1/models and accepted for chat)" />
      <UiCheckbox v-model="form.default" label="Make this the default model" />
      <div class="dialog-actions">
        <UiButton type="button" variant="secondary" @click="closeModelDialogs">Cancel</UiButton>
        <UiButton type="submit" variant="primary">{{ isEdit ? 'Save changes' : 'Add model' }}</UiButton>
      </div>
    </form>
  </UiDialog>
</template>

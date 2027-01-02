<script setup>
import { computed } from 'vue'
import { modelKey, modelName } from '../model'
import { acceptConfirm, closeConfirm, state } from '../store'
import UiButton from './UiButton.vue'
import UiDialog from './UiDialog.vue'
import UiSelect from './UiSelect.vue'

const replacementOptions = computed(() => [
  { value: '__none__', label: 'No replacement' },
  ...(state.confirm.models || []).map((model) => ({ value: modelKey(model), label: modelName(model) })),
])

function openChange(open) {
  if (!open) closeConfirm()
}
</script>

<template>
  <UiDialog
    :open="state.dialogs.confirm"
    :title="state.confirm.title"
    :description="state.confirm.message"
    @update:open="openChange"
  >
    <div class="dialog-body">
      <p class="eyebrow">Please confirm</p>
      <label v-if="state.confirm.requireKey" for="confirm-key">
        Type <code>{{ state.confirm.requireKey }}</code> to confirm
        <input id="confirm-key" v-model="state.confirm.key" autocomplete="off">
      </label>
      <label v-if="state.confirm.models" for="confirm-replacement">
        Replacement default model
        <UiSelect id="confirm-replacement" v-model="state.confirm.replacement" :options="replacementOptions" />
      </label>
      <div class="dialog-actions">
        <UiButton type="button" variant="secondary" @click="closeConfirm">Cancel</UiButton>
        <UiButton type="button" variant="danger" :disabled="state.confirm.pending" @click="acceptConfirm">Confirm</UiButton>
      </div>
    </div>
  </UiDialog>
</template>

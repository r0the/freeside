<script setup>
import { computed, nextTick, reactive, ref, watch } from 'vue'
import UiButton from '../components/UiButton.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import { isActiveModel, modelName } from '../model'
import { sendChat, state } from '../store'

const form = reactive({ model: '', prompt: '' })
const messages = ref(null)
const modelOptions = computed(() => {
  const models = state.user?.roles?.includes('admin')
    ? (state.catalog?.models || []).filter(isActiveModel)
    : state.publicModels
  const values = new Set()
  for (const model of models) {
    for (const value of [model.id, model.name].filter(Boolean)) values.add(value)
  }
  return [...values].map((value) => ({ value, label: modelName({ id: value, name: value }) }))
})

async function submit() {
  if (!form.prompt || state.chatPending) return
  const prompt = form.prompt
  const succeeded = await sendChat(prompt, form.model)
  if (succeeded) form.prompt = ''
}

watch(() => state.messages.length, async () => {
  await nextTick()
  if (messages.value) messages.value.scrollTop = messages.value.scrollHeight
})
</script>

<template>
  <section class="view" aria-labelledby="chat-title">
    <div class="view-header">
      <div>
        <p class="eyebrow">Workspace</p>
        <h1 id="chat-title">Chat</h1>
        <p class="view-description">Start a conversation with your configured model.</p>
      </div>
      <span class="view-badge">Splash</span>
    </div>
    <div class="chat-panel panel">
      <div ref="messages" class="messages" aria-live="polite">
        <UiEmptyState v-if="!state.messages.length" message="No messages yet. Write your first message below." />
        <div v-for="(message, index) in state.messages" v-else :key="index" class="message" :class="message.role === 'assistant' ? 'assistant' : 'user'">
          <strong>{{ message.role === 'assistant' ? 'assistant' : 'user' }}</strong>
          <p>{{ message.content || '' }}</p>
        </div>
      </div>
      <form class="chat-form" @submit.prevent="submit">
        <label for="chat-model">Model <span class="label-hint">optional</span></label>
        <input id="chat-model" v-model="form.model" name="model" list="chat-model-options" placeholder="Default model">
        <datalist id="chat-model-options">
          <option v-for="option in modelOptions" :key="option.value" :value="option.value" :label="option.label" />
        </datalist>
        <label for="chat-prompt">Message</label>
        <textarea id="chat-prompt" v-model="form.prompt" name="prompt" rows="4" placeholder="Write a message…" required />
        <div class="form-actions">
          <span class="form-hint">Messages stay in this tab.</span>
          <UiButton id="chat-send" type="submit" variant="primary" :disabled="state.chatPending">
            {{ state.chatPending ? 'Sending…' : 'Send message' }}
          </UiButton>
        </div>
      </form>
    </div>
  </section>
</template>

<script setup>
import { reactive } from 'vue'
import UiButton from '../components/UiButton.vue'
import { login, state } from '../store'

defineProps({
  version: { type: String, default: '' },
})

const form = reactive({ username: '', password: '' })

async function submit() {
  try {
    await login(form.username, form.password)
    form.password = ''
  } catch {
    // The shared status message contains the API error.
  }
}
</script>

<template>
  <section class="login-section" aria-labelledby="login-title">
    <div class="login-card">
      <div class="login-intro">
        <div class="brand login-brand" aria-label="Freeside">
          <span class="brand-mark" aria-hidden="true">F</span>
          <span class="brand-copy"><strong>Freeside</strong></span>
        </div>
        <h1 id="login-title">Sign in</h1>
        <span class="login-version">{{ version }}</span>
      </div>
      <form class="stack-form" @submit.prevent="submit">
        <label for="login-username">Username</label>
        <input id="login-username" v-model="form.username" name="username" autocomplete="username" required>
        <label for="login-password">Password</label>
        <input id="login-password" v-model="form.password" name="password" type="password" autocomplete="current-password" required>
        <UiButton type="submit" variant="primary" :disabled="state.loginPending">
          {{ state.loginPending ? 'Signing in…' : 'Sign in' }}
        </UiButton>
        <div class="status-message login-status" role="status" aria-live="polite">{{ state.statusMessage }}</div>
      </form>
    </div>
  </section>
</template>

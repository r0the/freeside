<script setup>
import { reactive } from 'vue'
import UiButton from '../components/UiButton.vue'
import { login, state } from '../store'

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
        <p class="eyebrow">Welcome back</p>
        <h1 id="login-title">Your models, in one place.</h1>
        <p>Sign in to chat, monitor the router, and manage your model catalog.</p>
      </div>
      <form class="stack-form" @submit.prevent="submit">
        <label for="login-username">Username</label>
        <input id="login-username" v-model="form.username" name="username" autocomplete="username" required>
        <label for="login-password">Password</label>
        <input id="login-password" v-model="form.password" name="password" type="password" autocomplete="current-password" required>
        <UiButton type="submit" variant="primary" :disabled="state.loginPending">
          {{ state.loginPending ? 'Signing in…' : 'Sign in' }}
        </UiButton>
      </form>
    </div>
  </section>
</template>

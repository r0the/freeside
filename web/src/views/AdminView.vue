<script setup>
import { reactive } from 'vue'
import UiButton from '../components/UiButton.vue'
import UiCheckbox from '../components/UiCheckbox.vue'
import UiEmptyState from '../components/UiEmptyState.vue'
import UiPanel from '../components/UiPanel.vue'
import RoleEditor from '../components/RoleEditor.vue'
import {
  createApiKey,
  createUser,
  deleteApiKey,
  loadAdmin,
  openConfirm,
  setStatus,
  state,
  updateUserRoles,
} from '../store'

const userForm = reactive({
  username: '',
  password: '',
  roles: { admin: false, api: false, chat: true },
})
const keyForm = reactive({
  name: '',
  roles: { admin: false, api: true, chat: false },
})
const roles = ['admin', 'api', 'chat']

function selectedRoles(selection) {
  return roles.filter((role) => selection[role])
}

async function refresh() {
  try {
    await loadAdmin()
    setStatus('')
  } catch (error) {
    setStatus(error.message)
  }
}

async function submitUser() {
  try {
    await createUser({
      username: userForm.username,
      password: userForm.password,
      roles: selectedRoles(userForm.roles),
    })
    Object.assign(userForm, { username: '', password: '', roles: { admin: false, api: false, chat: true } })
  } catch (error) {
    setStatus(error.message)
  }
}

async function submitKey() {
  try {
    await createApiKey({ name: keyForm.name, roles: selectedRoles(keyForm.roles) })
    Object.assign(keyForm, { name: '', roles: { admin: false, api: true, chat: false } })
  } catch (error) {
    setStatus(error.message)
  }
}

function deleteKey(key) {
  openConfirm({
    title: 'Delete API key',
    message: `Delete the API key “${key.name || key.id}”? This cannot be undone.`,
    onConfirm: () => deleteApiKey(key),
  })
}
</script>

<template>
  <section class="view" aria-labelledby="admin-title">
    <div class="view-header">
      <div>
        <p class="eyebrow">Access control</p>
        <h1 id="admin-title">Administration</h1>
        <p class="view-description">Manage users, roles, and API keys.</p>
      </div>
      <UiButton variant="secondary" @click="refresh">Refresh</UiButton>
    </div>

    <div class="admin-grid">
      <UiPanel title="Users" caption="Roles can be edited per user">
        <div v-if="state.users.length" class="list-container">
          <div v-for="user in state.users" :key="user.id" class="list-item">
            <div class="list-item-header">
              <div><h3>{{ user.username || user.name || `User ${user.id}` }}</h3><p>{{ (user.roles || []).join(', ') }}</p></div>
            </div>
            <RoleEditor :user="user" @save="roles => updateUserRoles(user, roles)" />
          </div>
        </div>
        <UiEmptyState v-else message="No users found." />
      </UiPanel>

      <UiPanel title="Create user">
        <form class="stack-form" @submit.prevent="submitUser">
          <label for="user-username">Username</label>
          <input id="user-username" v-model="userForm.username" placeholder="Username" autocomplete="off" required>
          <label for="user-password">Password</label>
          <input id="user-password" v-model="userForm.password" type="password" placeholder="At least 12 characters" autocomplete="new-password" required>
          <fieldset>
            <legend>Roles</legend>
            <UiCheckbox v-for="role in roles" :key="role" v-model="userForm.roles[role]" :label="role" />
          </fieldset>
          <UiButton type="submit" variant="primary">Create user</UiButton>
        </form>
      </UiPanel>
    </div>

    <div class="admin-grid">
      <UiPanel title="API keys" caption="Existing keys">
        <div v-if="state.apiKeys.length" class="list-container">
          <div v-for="key in state.apiKeys" :key="key.id" class="list-item">
            <div class="list-item-header">
              <div><h3>{{ key.name || `Key ${key.id}` }}</h3><p>{{ (key.roles || []).join(', ') }}</p></div>
              <UiButton size="small" variant="danger-soft" @click="deleteKey(key)">Delete</UiButton>
            </div>
          </div>
        </div>
        <UiEmptyState v-else message="No API keys found." />
      </UiPanel>

      <UiPanel title="Create API key">
        <form class="stack-form" @submit.prevent="submitKey">
          <label for="api-key-name">Name</label>
          <input id="api-key-name" v-model="keyForm.name" placeholder="Name" required>
          <fieldset>
            <legend>Roles</legend>
            <UiCheckbox v-for="role in roles" :key="role" v-model="keyForm.roles[role]" :label="role" />
          </fieldset>
          <UiButton type="submit" variant="primary">Create API key</UiButton>
        </form>
        <p v-if="state.newKey" class="new-key">{{ state.newKey }}</p>
      </UiPanel>
    </div>
  </section>
</template>

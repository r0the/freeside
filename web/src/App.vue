<script setup>
import { computed, onMounted } from 'vue'
import UiButton from './components/UiButton.vue'
import ConfirmDialog from './components/ConfirmDialog.vue'
import ModelFormDialog from './components/ModelFormDialog.vue'
import LoginView from './views/LoginView.vue'
import ChatView from './views/ChatView.vue'
import StatusView from './views/StatusView.vue'
import StatisticsView from './views/StatisticsView.vue'
import ModelsView from './views/ModelsView.vue'
import AdminView from './views/AdminView.vue'
import { request } from './api'
import { isAdmin, loadVersion, logout, showApp, showLogin, showView, state } from './store'

const admin = computed(isAdmin)
const versionLabel = computed(() => state.version ? `v${state.version}` : 'Version …')
const navItems = computed(() => [
  { value: 'chat', label: 'Chat', symbol: '◌' },
  { value: 'status', label: 'Status', symbol: '✓' },
  { value: 'statistics', label: 'Statistics', symbol: '▥' },
  { value: 'models', label: 'Models', symbol: '◇', hidden: false },
  { value: 'admin', label: 'Administration', symbol: '⚙', hidden: !admin.value },
])

async function signOut() {
  try {
    await logout()
  } catch {
    // The shared status message contains the API error.
  }
}

onMounted(() => {
  loadVersion()
  request('/api/auth/me').then(showApp).catch(showLogin)
})
</script>

<template>
  <div class="app-shell">
    <main>
      <LoginView v-if="!state.user" :version="versionLabel" />
      <section v-else id="app-section">
        <div class="app-layout">
          <aside class="sidebar">
            <div class="brand sidebar-brand" aria-label="Freeside">
              <span class="brand-mark" aria-hidden="true">F</span>
              <span class="brand-copy"><strong>Freeside</strong><small>{{ versionLabel }}</small></span>
            </div>
            <nav class="main-nav" aria-label="Main navigation">
              <button
                v-for="item in navItems"
                v-show="!item.hidden"
                :key="item.value"
                class="nav-button"
                :class="{ active: state.view === item.value }"
                type="button"
                :aria-current="state.view === item.value ? 'page' : undefined"
                @click="showView(item.value)"
              >
                <span class="nav-symbol" aria-hidden="true">{{ item.symbol }}</span>
                <span>{{ item.label }}</span>
              </button>
            </nav>
            <div class="sidebar-footer">
              <div class="user-card">
                <span class="user-card-label">Signed in as</span>
                <strong>{{ state.user.name }}</strong>
                <span class="user-roles">{{ state.user.roles.join(' · ') }}</span>
                <div class="user-card-footer">
                  <span class="session-status"><span class="session-dot" aria-hidden="true"></span>Secure session</span>
                  <UiButton id="logout-button" size="small" variant="ghost" @click="signOut">Sign out</UiButton>
                </div>
              </div>
            </div>
          </aside>

          <div class="workspace">
            <div class="status-message workspace-status" role="status" aria-live="polite">{{ state.statusMessage }}</div>
            <ChatView v-show="state.view === 'chat'" />
            <StatusView v-show="state.view === 'status'" />
            <StatisticsView v-show="state.view === 'statistics'" />
            <ModelsView v-show="state.view === 'models'" />
            <AdminView v-show="state.view === 'admin'" />
          </div>
        </div>
      </section>
    </main>

    <ConfirmDialog />
    <ModelFormDialog />
  </div>
</template>

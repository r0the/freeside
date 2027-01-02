<script setup>
import { reactive, watch } from 'vue'
import UiButton from './UiButton.vue'
import UiCheckbox from './UiCheckbox.vue'

const props = defineProps({
  user: { type: Object, required: true },
})
const emit = defineEmits(['save'])
const roles = ['admin', 'api', 'chat']
const draft = reactive({ admin: false, api: false, chat: false })

function reset() {
  for (const role of roles) draft[role] = (props.user.roles || []).includes(role)
}
watch(() => props.user.roles, reset, { immediate: true, deep: true })

function save() {
  emit('save', roles.filter((role) => draft[role]))
}
</script>

<template>
  <div class="role-editor">
    <fieldset>
      <legend>Roles</legend>
      <UiCheckbox v-for="role in roles" :key="role" v-model="draft[role]" :label="role" />
    </fieldset>
    <UiButton size="small" variant="secondary" @click="save">Save roles</UiButton>
  </div>
</template>

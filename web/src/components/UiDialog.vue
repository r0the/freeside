<script setup>
import {
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogOverlay,
  DialogPortal,
  DialogRoot,
  DialogTitle,
} from 'reka-ui'

const props = defineProps({
  open: {
    type: Boolean,
    default: false,
  },
  title: {
    type: String,
    required: true,
  },
  description: {
    type: String,
    default: '',
  },
  wide: {
    type: Boolean,
    default: false,
  },
})

const emit = defineEmits(['update:open', 'close'])

const overlayStyle = {
  position: 'fixed',
  inset: '0',
  zIndex: '50',
  background: 'rgba(23, 32, 51, 0.45)',
  backdropFilter: 'blur(3px)',
}

const contentStyle = {
  position: 'fixed',
  top: '50%',
  left: '50%',
  zIndex: '51',
  margin: '0',
  transform: 'translate(-50%, -50%)',
}

function handleOpenChange(open) {
  emit('update:open', open)
  if (!open) emit('close')
}
</script>

<template>
  <DialogRoot
    :open="props.open"
    v-slot="{ close: closeDialog }"
    @update:open="handleOpenChange"
  >
    <DialogPortal>
      <DialogOverlay :style="overlayStyle" aria-hidden="true" />
      <DialogContent
        class="dialog"
        :class="{ 'dialog-wide': props.wide }"
        :style="contentStyle"
        v-bind="props.description ? {} : { 'aria-describedby': undefined }"
      >
        <div class="dialog-header">
          <div class="dialog-heading">
            <DialogTitle class="dialog-title">{{ props.title }}</DialogTitle>
            <DialogDescription v-if="props.description" class="dialog-description">
              {{ props.description }}
            </DialogDescription>
          </div>
          <DialogClose
            class="dialog-close"
            type="button"
            aria-label="Close dialog"
          >
            <span aria-hidden="true">×</span>
          </DialogClose>
        </div>
        <div class="dialog-body">
          <slot />
          <div v-if="$slots.footer" class="dialog-actions">
            <slot name="footer" :close="closeDialog" />
          </div>
        </div>
      </DialogContent>
    </DialogPortal>
  </DialogRoot>
</template>

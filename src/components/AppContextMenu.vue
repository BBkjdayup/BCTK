<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import type { ContextMenuItem } from '../types/contextMenu'

const props = defineProps<{
  modelValue: boolean
  x: number
  y: number
  title?: string
  items: ContextMenuItem[]
}>()

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
  select: [item: ContextMenuItem]
}>()

const menu = ref<HTMLElement>()
const left = ref(0)
const top = ref(0)
const positionStyle = computed(() => ({ left: `${left.value}px`, top: `${top.value}px` }))

function close() {
  emit('update:modelValue', false)
}

function select(item: ContextMenuItem) {
  if (item.disabled) return
  close()
  emit('select', item)
}

function positionMenu() {
  left.value = Math.max(8, props.x)
  top.value = Math.max(8, props.y)
  void nextTick(() => {
    const rect = menu.value?.getBoundingClientRect()
    if (!rect) return
    left.value = Math.max(8, Math.min(props.x, window.innerWidth - rect.width - 8))
    top.value = Math.max(8, Math.min(props.y, window.innerHeight - rect.height - 8))
  })
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') close()
}

watch(
  () => props.modelValue,
  (open) => {
    if (!open) {
      window.removeEventListener('keydown', onKeydown)
      return
    }
    positionMenu()
    window.addEventListener('keydown', onKeydown)
  },
  { immediate: true },
)

watch(() => [props.x, props.y, props.items.length], () => {
  if (props.modelValue) positionMenu()
})

onBeforeUnmount(() => window.removeEventListener('keydown', onKeydown))
</script>

<template>
  <Teleport to="body">
    <div v-if="modelValue" class="context-menu-layer" @pointerdown.self="close" @contextmenu.prevent.self="close">
      <div
        ref="menu"
        class="app-context-menu"
        :style="positionStyle"
        role="menu"
        @contextmenu.prevent
      >
        <div v-if="title" class="app-context-menu__title">{{ title }}</div>
        <template v-for="item in items" :key="item.id">
          <div v-if="item.dividerBefore" class="app-context-menu__divider" />
          <button
            type="button"
            role="menuitem"
            class="app-context-menu__item"
            :class="{ 'is-danger': item.danger }"
            :disabled="item.disabled"
            :title="item.disabled ? item.hint : undefined"
            @click="select(item)"
          >
            <span>{{ item.label }}</span>
            <small v-if="item.hint">{{ item.hint }}</small>
          </button>
        </template>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
.context-menu-layer {
  position: fixed;
  inset: 0;
  z-index: 5000;
}

.app-context-menu {
  position: fixed;
  width: 248px;
  padding: 6px;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-surface);
  box-shadow: var(--tk-shadow-lg);
}

.app-context-menu__title {
  padding: 7px 10px 8px;
  overflow: hidden;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.app-context-menu__divider {
  height: 1px;
  margin: 5px 4px;
  background: var(--tk-border-subtle);
}

.app-context-menu__item {
  width: 100%;
  min-height: 34px;
  padding: 7px 10px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  border: 0;
  border-radius: var(--tk-radius-xs);
  background: transparent;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  text-align: left;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.app-context-menu__item:hover:not(:disabled),
.app-context-menu__item:focus-visible:not(:disabled) {
  outline: none;
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
}

.app-context-menu__item:disabled {
  color: var(--tk-ink-subtle);
  cursor: not-allowed;
}

.app-context-menu__item.is-danger {
  color: var(--tk-danger);
}

.app-context-menu__item.is-danger:hover:not(:disabled) {
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
}

.app-context-menu__item small {
  overflow: hidden;
  color: var(--tk-ink-subtle);
  font-size: var(--tk-text-xs);
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>

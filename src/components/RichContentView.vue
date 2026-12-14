<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { loadManagedImage } from '../services/managedImageCache'
import type { RichContent } from '../types/domain'
import { renderMathNodes } from '../utils/mathRendering'
import { normalizeManagedResourceId } from '../utils/resourceId'
import { sanitizeRichHtml } from '../utils/sanitizeRichHtml'

const props = defineProps<{ content: RichContent }>()
const safeHtml = computed(() => sanitizeRichHtml(props.content.html))
const root = ref<HTMLElement | null>(null)
const lifecycle = useLifecycleGuard()

async function hydrateContent() {
  await nextTick()
  const container = root.value
  if (!container || !lifecycle.isActive()) return
  renderMathNodes(container)
  const request = lifecycle.nextToken('hydrate')
  const images = [...container.querySelectorAll<HTMLImageElement>('img[data-resource-id]')]
  await Promise.all(images.map(async (image) => {
    const resourceId = normalizeManagedResourceId(image.dataset.resourceId)
    if (!resourceId) return
    try {
      const cached = await loadManagedImage(resourceId)
      if (!lifecycle.isCurrent(request, 'hydrate') || !root.value?.contains(image)) return
      image.src = cached.src
    } catch {
      if (!lifecycle.isCurrent(request, 'hydrate') || !root.value?.contains(image)) return
      image.removeAttribute('src')
      image.dataset.resourceLoadError = 'true'
      if (!image.alt) image.alt = '图片资源暂时无法读取'
    }
  }))
}

function onContentClick(event: MouseEvent) {
  // 禁止富文本内链接在无边框桌面主窗口直接跳转或拖拽导航（兼容直接拖拽链接内 Text 节点）
  const target = event.target instanceof Element
    ? event.target
    : event.target instanceof Node
      ? event.target.parentElement
      : null
  const anchor = target?.closest('a[href]') ?? null
  if (anchor) event.preventDefault()
}

watch(() => props.content.html, () => { void hydrateContent() })
onMounted(() => { void hydrateContent() })
</script>

<template>
  <div
    ref="root"
    class="rich-content-view"
    @click="onContentClick"
    @auxclick="onContentClick"
    @dragstart="onContentClick"
    v-html="safeHtml"
  />
</template>

<style scoped>
.rich-content-view :deep(p) { margin: 0 0 8px; }
.rich-content-view :deep(img) { max-width: 100%; height: auto; }
.rich-content-view :deep(img[data-resource-load-error='true']) {
  min-width: 140px;
  min-height: 44px;
  border: 1px dashed var(--tk-warning);
  background: var(--tk-warning-soft);
}
.rich-content-view :deep(.math-node) {
  display: inline-block;
  line-height: 1;
  vertical-align: -0.12em;
}
.rich-content-view { overflow-x: auto; }
.rich-content-view :deep(table) { width: 100%; max-width: 100%; border-collapse: collapse; table-layout: fixed; }
.rich-content-view :deep(td),
.rich-content-view :deep(th) { padding: 5px 7px; border: 1px solid var(--tk-border-strong); vertical-align: top; overflow-wrap: anywhere; }
.rich-content-view :deep(td p:last-child),
.rich-content-view :deep(th p:last-child) { margin-bottom: 0; }
</style>

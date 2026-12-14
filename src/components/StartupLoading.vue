<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { getActivePinia } from 'pinia'
import { ElMessage } from 'element-plus'
import { checkAndOfferAppUpdate } from '../services/appUpdateFlow'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { StartupProgress } from '../types/domain'

const desktopAvailable = isDesktopRuntime()
const progress = ref<StartupProgress | null>(null)
const elapsedSeconds = ref(0)
const checkingUpdate = ref(false)
const mountedAt = Date.now()
const appLogoPath = '/tk-logo.png'
let active = true
let pollTimer: ReturnType<typeof setTimeout> | undefined
let clockTimer: ReturnType<typeof setInterval> | undefined
let lastProgressAt = mountedAt

const message = computed(() => {
  if (progress.value?.finished && !progress.value.error) return '正在加载题库列表'
  return progress.value?.message || '正在准备题库'
})
const percentage = computed(() => {
  const current = progress.value
  if (!current || current.finished || current.completed === null || !current.total) return null
  return Math.min(100, Math.round(current.completed / current.total * 100))
})

async function handleFallbackUpdateCheck() {
  if (!desktopAvailable || checkingUpdate.value) return
  const appStore = getActivePinia() ? useAppStore() : null
  checkingUpdate.value = true
  if (appStore && 'checkingUpdate' in appStore) appStore.checkingUpdate = true
  try {
    const result = await checkAndOfferAppUpdate()
    if (result.outcome === 'current') {
      appStore?.setAvailableUpdate?.(null)
    } else if (result.update) {
      appStore?.setAvailableUpdate?.(result.update)
    }
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '更新检查失败，请稍后重试'))
  } finally {
    checkingUpdate.value = false
    if (appStore && 'checkingUpdate' in appStore) appStore.checkingUpdate = false
  }
}

async function poll() {
  try {
    const value = await backend.startupProgress()
    if (!active) return
    progress.value = value
    lastProgressAt = Date.now()
  } catch {
    // The bootstrap request owns error handling. A missed progress sample
    // must not hide an otherwise working upgrade or stop later samples.
  }
  if (active) pollTimer = setTimeout(() => { void poll() }, 1000)
}

onMounted(() => {
  void poll()
  clockTimer = setInterval(() => {
    const base = progress.value?.elapsedMs ?? lastProgressAt - mountedAt
    elapsedSeconds.value = Math.floor((base + Date.now() - lastProgressAt) / 1000)
  }, 1000)
})

onBeforeUnmount(() => {
  active = false
  clearTimeout(pollTimer)
  clearInterval(clockTimer)
})
</script>

<template>
  <section class="startup-loading surface" aria-busy="true">
    <div class="startup-loading__emblem">
      <img :src="appLogoPath" alt="" />
      <span class="startup-loading__spinner" aria-hidden="true" />
    </div>
    <h1>正在打开 TK试题题库</h1>
    <p class="startup-loading__status" role="status" aria-live="polite">{{ message }}</p>
    <template v-if="percentage !== null">
      <progress :value="progress?.completed ?? 0" :max="progress?.total ?? 1" aria-label="旧题库处理进度" />
      <p class="startup-loading__detail tabular-nums">已处理 {{ progress?.completed }} / {{ progress?.total }} 道题（{{ percentage }}%）</p>
    </template>
    <p class="startup-loading__detail tabular-nums">已用时 {{ elapsedSeconds }} 秒</p>
    <p class="startup-loading__hint">首次打开旧题库可能需要较长时间。你可以最小化窗口，完成后会自动进入题库。</p>
    <p v-if="elapsedSeconds >= 30" class="startup-loading__hint">正在保留原题库并完成检查，请等待当前步骤结束。</p>
    <div v-if="elapsedSeconds >= 15 && desktopAvailable" class="startup-loading__fallback">
      <el-button size="small" :loading="checkingUpdate" @click="handleFallbackUpdateCheck">检查软件更新</el-button>
    </div>
  </section>
</template>

<style scoped>
.startup-loading {
  width: min(560px, 100%);
  margin: 0 auto;
  padding: 40px 36px;
  border-radius: var(--tk-radius-lg);
  text-align: center;
  color: var(--tk-ink-secondary);
}

.startup-loading__emblem {
  position: relative;
  width: 68px;
  height: 68px;
  margin: 0 auto 18px;
  display: grid;
  place-items: center;
}

.startup-loading__emblem img {
  width: 40px;
  height: 40px;
  object-fit: contain;
}

.startup-loading__spinner {
  position: absolute;
  inset: 0;
  border: 3px solid var(--tk-brand-100);
  border-top-color: var(--tk-brand-600);
  border-radius: 50%;
  animation: startup-spin 0.9s linear infinite;
}

.startup-loading h1 {
  margin: 0 0 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-lg);
  font-weight: 700;
}

.startup-loading__status {
  margin: 0 0 12px;
  color: var(--tk-brand-600);
  font-size: var(--tk-text-base);
  font-weight: 600;
}

.startup-loading progress {
  display: block;
  width: 100%;
  height: 10px;
  margin: 18px 0 10px;
  appearance: none;
  border: 0;
  border-radius: var(--tk-radius-pill);
  overflow: hidden;
  background: var(--tk-bg-subtle);
  accent-color: var(--tk-brand-600);
}

.startup-loading progress::-webkit-progress-bar {
  background: var(--tk-bg-subtle);
  border-radius: var(--tk-radius-pill);
}

.startup-loading progress::-webkit-progress-value {
  background: linear-gradient(90deg, var(--tk-brand-600), var(--tk-brand-400));
  border-radius: var(--tk-radius-pill);
}

.startup-loading__detail {
  margin: 4px 0;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
}

.startup-loading__hint {
  margin: 12px 0 0;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  line-height: 1.7;
}

.startup-loading__fallback {
  margin-top: 16px;
}

@keyframes startup-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .startup-loading__spinner { animation: none; } }
</style>

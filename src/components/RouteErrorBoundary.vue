<script setup lang="ts">
import { computed, getCurrentInstance, onErrorCaptured, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage } from 'element-plus'
import { CopyDocument, Refresh, WarningFilled } from '@element-plus/icons-vue'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'

interface InternalComponentNode {
  isUnmounted?: boolean
  parent?: InternalComponentNode | null
}

const props = defineProps<{
  resetKey: string
}>()

const router = useRouter()
const appStore = useAppStore()
const boundaryInstance = getCurrentInstance()
const capturedError = ref<unknown>(null)
const retryNonce = ref(0)

// 剥离 AppShell 为同落点导航附加的 `::nonce` 后缀，保留真实路由地址用于判断与诊断复制
const currentRoutePath = computed(() => props.resetKey.replace(/::\d+$/u, ''))
const errorSummary = computed(() => errorMessage(capturedError.value, '页面渲染时发生意外错误'))
const errorDetails = computed(() => {
  const err = capturedError.value
  if (err instanceof Error) return err.stack || err.message
  if (typeof err === 'string') return err
  try {
    return JSON.stringify(err, null, 2)
  } catch {
    return String(err)
  }
})

onErrorCaptured((err, instance, info) => {
  // 卸载期钩子（兼容开发态明文与生产态缩写）异常仅拦截冒泡，不污染新页面
  if (
    typeof info === 'string'
    && (
      info === 'beforeUnmount hook'
      || info === 'unmounted hook'
      || info.endsWith('#runtime-bum')
      || info.endsWith('#runtime-um')
    )
  ) {
    return false
  }
  // 遍历组件内部实例链：若源自已切走旧路由或 retryPage 重建前的已卸载旧子树（如迟到的异步回调拒绝），静默忽略
  let cur: InternalComponentNode | null | undefined = (
    instance as { $?: InternalComponentNode } | null
  )?.$
  const boundaryNode = boundaryInstance as unknown as InternalComponentNode | null
  while (cur && cur !== boundaryNode) {
    if (cur.isUnmounted === true) {
      return false
    }
    cur = cur.parent
  }
  capturedError.value = err
  // 拦截渲染或生命周期异常，防止继续向上冒泡带崩 AppShell 和更新入口
  return false
})

watch(
  () => props.resetKey,
  () => {
    capturedError.value = null
  },
)

function retryPage() {
  capturedError.value = null
  retryNonce.value += 1
}

function goCheckUpdate() {
  if (currentRoutePath.value.split(/[?#]/u)[0] === '/settings/about') {
    retryPage()
    return
  }
  // 不在异步路由切换完成前同步清空 capturedError，避免原崩溃页被二次挂载并再次报错。
  void router.push('/settings/about')
}

async function copyErrorInfo() {
  const text = [
    '软件名称：TK试题题库',
    `软件版本：v${appStore.appVersion}`,
    `当前页面：${currentRoutePath.value}`,
    `错误摘要：${errorSummary.value}`,
    `错误详情：\n${errorDetails.value}`,
  ].join('\n')
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
    } else {
      throw new Error('当前环境不支持剪贴板写入')
    }
    ElMessage.success('错误信息已复制到剪贴板')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '复制错误信息失败'))
  }
}
</script>

<template>
  <div v-if="capturedError" class="route-error-boundary" role="alert">
    <div class="route-error-boundary__card surface">
      <div class="route-error-boundary__icon" aria-hidden="true">
        <el-icon><WarningFilled /></el-icon>
      </div>
      <h2>当前页面显示异常（不影响其他功能和软件更新）</h2>
      <p class="route-error-boundary__message">{{ errorSummary }}</p>
      <div class="route-error-boundary__actions">
        <el-button type="primary" :icon="Refresh" @click="retryPage">重试本页</el-button>
        <el-button @click="goCheckUpdate">前往检查更新</el-button>
        <el-button :icon="CopyDocument" @click="copyErrorInfo">复制错误信息</el-button>
      </div>
    </div>
  </div>
  <div v-else :key="retryNonce" class="route-error-boundary__host">
    <slot />
  </div>
</template>

<style scoped>
.route-error-boundary__host {
  width: 100%;
  height: 100%;
  min-width: 0;
  min-height: 0;
}

.route-error-boundary {
  width: 100%;
  height: 100%;
  min-height: 0;
  padding: 28px;
  overflow: auto;
  display: grid;
  place-items: center;
  background: var(--tk-bg-canvas);
}

.route-error-boundary__card {
  width: min(560px, 100%);
  padding: 36px 32px;
  border-radius: var(--tk-radius-lg);
  text-align: center;
}

.route-error-boundary__icon {
  width: 52px;
  height: 52px;
  margin: 0 auto 14px;
  display: grid;
  place-items: center;
  border: 1px solid var(--tk-warning-border);
  border-radius: 50%;
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
  font-size: 24px;
}

.route-error-boundary__card h2 {
  margin: 0 0 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
  font-weight: 700;
}

.route-error-boundary__message {
  margin: 0 0 22px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  line-height: 1.65;
  overflow-wrap: anywhere;
}

.route-error-boundary__actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 10px;
}

.route-error-boundary__actions :deep(.el-button + .el-button) {
  margin-left: 0;
}
</style>

<script setup lang="ts">
import { onMounted, onUnmounted, watch } from 'vue'
import { ElMessage } from 'element-plus'
import zhCn from 'element-plus/es/locale/lang/zh-cn'
import AppShell from './layouts/AppShell.vue'
import { backend, isDesktopRuntime } from './services/backend'
import { errorMessage } from './services/errors'
import { useAppStore } from './stores/app'
import { usePaperStore } from './stores/paper'
import { checkAndStageAppUpdate, checkOnlyAppUpdate } from './services/appUpdateFlow'

const appStore = useAppStore()
let appUpdateTimer: ReturnType<typeof setTimeout> | null = null
let appUpdateScheduled = false
let postDatabaseInitialized = false
let unmounted = false

/** 独立于 SQLite 状态的软件更新调度：异常态 1 秒轻量检查元数据不阻塞手动升级，健康态 8 秒静默预下载 */
function scheduleAppUpdateCheck(delayMs: number) {
  if (appUpdateScheduled || unmounted || !isDesktopRuntime()) return
  appUpdateScheduled = true
  appUpdateTimer = setTimeout(() => {
    appUpdateTimer = null
    if (unmounted) return
    const updateTask = appStore.databaseHealthy
      ? checkAndStageAppUpdate({
          onUpdateDetected: (update) => {
            if (!unmounted) appStore.setAvailableUpdate?.(update)
          },
        })
      : checkOnlyAppUpdate()
    void updateTask
      .then((result) => {
        if (unmounted || !result) return
        if (result.outcome === 'current') {
          appStore.setAvailableUpdate?.(null)
        } else if (result.update) {
          appStore.setAvailableUpdate?.(result.update)
        }
      })
      .catch(() => undefined)
  }, delayMs)
}

// 数据库首次健康或经“重新加载”恢复健康后，幂等执行一次依赖 SQLite 的后置初始化
async function runPostDatabaseInit() {
  if (postDatabaseInitialized || unmounted || !appStore.databaseHealthy) return
  postDatabaseInitialized = true
  await usePaperStore().initializeRecovery()
  if (unmounted || !isDesktopRuntime() || !appStore.databaseHealthy) return

  try {
    const result = await backend.runAutomaticBackup()
    if (unmounted) return
    if (result.outcome === 'created') {
      const prunedText = result.prunedCount > 0 ? `，并清理 ${result.prunedCount} 份过期自动备份` : ''
      ElMessage.success(`自动备份已完成${prunedText}`)
    }
    if (result.warnings.length > 0) {
      ElMessage.warning(result.warnings.join('；'))
    }
  } catch (reason) {
    if (!unmounted) {
      ElMessage.warning(errorMessage(reason, '自动备份未完成；软件可以继续使用，请稍后到“数据备份与恢复”检查'))
    }
  }
}

watch(
  () => appStore.databaseHealthy,
  (healthy) => {
    if (healthy) void runPostDatabaseInit()
  },
)

onMounted(async () => {
  await appStore.initialize()
  if (unmounted) return
  if (isDesktopRuntime()) {
    scheduleAppUpdateCheck(appStore.databaseHealthy ? 8_000 : 1_000)
  }
  if (appStore.databaseHealthy) await runPostDatabaseInit()
})

onUnmounted(() => {
  unmounted = true
  if (appUpdateTimer) {
    clearTimeout(appUpdateTimer)
    appUpdateTimer = null
  }
})
</script>

<template>
  <el-config-provider :locale="zhCn">
    <AppShell />
  </el-config-provider>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage } from 'element-plus'
import { InfoFilled, Refresh, RefreshLeft, WarningFilled } from '@element-plus/icons-vue'
import { checkAndOfferAppUpdate } from '../services/appUpdateFlow'
import { isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'

const router = useRouter()
const appStore = useAppStore()
const desktopAvailable = isDesktopRuntime()

const localChecking = ref(false)
const retrying = ref(false)

const summaryText = computed(
  () => appStore.databaseErrorSummary || '本地题库暂时无法打开，原数据已受保护不会丢失',
)
const availableUpdate = computed(() => appStore.availableUpdate ?? null)
const canRetry = computed(() => appStore.recoveryCapabilities?.canRetry ?? true)
const canRescueRestore = computed(() => appStore.recoveryCapabilities?.canRescueRestore ?? true)
const updateBusy = computed(() => localChecking.value || Boolean(appStore.checkingUpdate))

async function handleCheckUpdate() {
  if (!desktopAvailable || updateBusy.value) return
  localChecking.value = true
  if ('checkingUpdate' in appStore) appStore.checkingUpdate = true
  try {
    const result = await checkAndOfferAppUpdate()
    if (result.outcome === 'current') {
      appStore.setAvailableUpdate?.(null)
    } else if (result.update) {
      appStore.setAvailableUpdate?.(result.update)
    }
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '更新检查失败，请稍后重试'))
  } finally {
    localChecking.value = false
    if ('checkingUpdate' in appStore) appStore.checkingUpdate = false
  }
}

async function handleRetry() {
  if (!canRetry.value || Boolean(appStore.retrying) || retrying.value) return
  retrying.value = true
  try {
    await appStore.retryDatabase()
  } finally {
    retrying.value = false
  }
}

function goToBackupRestore() {
  if (!canRescueRestore.value) return
  void router.push('/settings/backup')
}

function openDiagnostic() {
  appStore.openDiagnosticDialog?.()
}
</script>

<template>
  <section class="db-unavailable" aria-live="polite">
    <div class="db-unavailable__card surface">
      <div class="db-unavailable__icon" aria-hidden="true">
        <el-icon><WarningFilled /></el-icon>
      </div>
      <h2>当前功能需要本地题库支持</h2>
      <p class="db-unavailable__summary">{{ summaryText }}</p>
      <p class="db-unavailable__note">
        软件已暂停所有本地写入操作，原有题库文件完整保留。您可以继续检查软件更新、从备份文件恢复，或切换至「小程序管理」「关于软件」等功能。
      </p>

      <div v-if="desktopAvailable && availableUpdate" class="db-unavailable__update-callout" role="status">
        <div class="db-unavailable__update-copy">
          <strong>发现新版本 v{{ availableUpdate.version }}（可能包含此问题修复）</strong>
          <span>建议先升级到最新版本，更新完成后软件会自动重启并重新加载本地题库。</span>
        </div>
        <el-button type="primary" :loading="updateBusy" @click="handleCheckUpdate">立即更新</el-button>
      </div>

      <div class="db-unavailable__actions">
        <el-button
          :type="desktopAvailable && !availableUpdate ? 'primary' : 'default'"
          :loading="updateBusy"
          :disabled="!desktopAvailable"
          @click="handleCheckUpdate"
        >
          检查更新
        </el-button>
        <el-button
          :icon="Refresh"
          :loading="Boolean(appStore.retrying) || retrying"
          :disabled="!canRetry"
          @click="handleRetry"
        >
          重新加载题库
        </el-button>
        <el-button
          :icon="RefreshLeft"
          :disabled="!canRescueRestore"
          @click="goToBackupRestore"
        >
          从备份文件恢复
        </el-button>
        <el-button :icon="InfoFilled" @click="openDiagnostic">查看详情与诊断</el-button>
      </div>
    </div>
  </section>
</template>

<style scoped>
.db-unavailable {
  width: 100%;
  height: 100%;
  min-height: 0;
  padding: 28px;
  overflow: auto;
  display: grid;
  place-items: center;
  background: var(--tk-bg-canvas);
}

.db-unavailable__card {
  width: min(620px, 100%);
  padding: 36px 36px 32px;
  border-radius: var(--tk-radius-lg);
  text-align: center;
}

.db-unavailable__icon {
  width: 56px;
  height: 56px;
  margin: 0 auto 16px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  border: 1px solid var(--tk-danger-border);
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
  font-size: 26px;
}

.db-unavailable__card h2 {
  margin: 0 0 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-lg);
  font-weight: 700;
}

.db-unavailable__summary {
  margin: 0 0 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
  font-weight: 500;
  line-height: 1.65;
}

.db-unavailable__note {
  max-width: 500px;
  margin: 0 auto 22px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  line-height: 1.7;
}

.db-unavailable__update-callout {
  margin-bottom: 22px;
  padding: 14px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border: 1px solid var(--tk-brand-200);
  border-radius: var(--tk-radius-md);
  background: var(--tk-brand-50);
  text-align: left;
}

.db-unavailable__update-copy {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
}

.db-unavailable__update-copy strong {
  color: var(--tk-brand-700);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.db-unavailable__update-copy span {
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  line-height: 1.55;
}

.db-unavailable__actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 10px;
}

.db-unavailable__actions :deep(.el-button + .el-button) {
  margin-left: 0;
}
</style>

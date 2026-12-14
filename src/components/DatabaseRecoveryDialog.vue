<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage } from 'element-plus'
import { CopyDocument, FolderOpened, Refresh, RefreshLeft, WarningFilled } from '@element-plus/icons-vue'
import { checkAndOfferAppUpdate } from '../services/appUpdateFlow'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import { buildDiagnosticInfoText, resolveDisplayDataRoot } from '../utils/diagnosticInfo'

const router = useRouter()
const appStore = useAppStore()
const desktopAvailable = isDesktopRuntime()

const localChecking = ref(false)
const retryingDatabase = ref(false)

const visible = computed(() => Boolean(appStore.diagnosticDialogOpen))
const summaryText = computed(
  () => appStore.databaseErrorSummary || '本地题库暂时无法打开，原数据已受保护不会丢失',
)
const availableUpdate = computed(() => appStore.availableUpdate ?? null)
const canRetry = computed(() => appStore.recoveryCapabilities?.canRetry ?? true)
const canOpenDataDir = computed(() => appStore.recoveryCapabilities?.canOpenDataDir ?? true)
const canRescueRestore = computed(() => appStore.recoveryCapabilities?.canRescueRestore ?? true)
const showOpenLogsButton = computed(
  () => desktopAvailable && (!appStore.databaseHealthy || Boolean(appStore.startupLogPath)),
)
const updateBusy = computed(() => localChecking.value || Boolean(appStore.checkingUpdate))
const updateButtonLabel = computed(() => (
  availableUpdate.value ? `立即更新至 v${availableUpdate.value.version}` : '检查更新'
))
const displayDataRoot = computed(() => resolveDisplayDataRoot({
  desktopAvailable,
  dataRoot: appStore.dataRoot,
  databaseHealthy: appStore.databaseHealthy,
  databaseErrorCode: appStore.databaseErrorCode,
  canOpenDataDir: canOpenDataDir.value,
  loadingFallback: '尚未读取到数据目录',
  browserFallback: '浏览器演示模式未绑定本地数据目录',
}))

function closeDialog() {
  appStore.closeDiagnosticDialog?.()
}

function handleDialogModelUpdate(nextOpen: boolean) {
  if (!nextOpen) closeDialog()
}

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
  if (!canRetry.value || Boolean(appStore.retrying) || retryingDatabase.value) return
  retryingDatabase.value = true
  try {
    await appStore.retryDatabase()
  } finally {
    retryingDatabase.value = false
  }
}

function goToBackupRescue() {
  if (!canRescueRestore.value) return
  closeDialog()
  void router.push('/settings/backup')
}

async function copyDiagnostics() {
  const text = buildDiagnosticInfoText({
    appVersion: appStore.appVersion,
    desktopAvailable,
    databaseHealthy: appStore.databaseHealthy,
    dataRoot: appStore.dataRoot,
    databaseErrorCode: appStore.databaseErrorCode,
    databaseErrorSummary: appStore.databaseErrorSummary,
    error: appStore.error,
    startupLogPath: appStore.startupLogPath,
    canOpenDataDir: canOpenDataDir.value,
  })
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
    } else {
      throw new Error('当前环境不支持剪贴板写入')
    }
    ElMessage.success('诊断信息已复制到剪贴板')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '复制诊断信息失败'))
  }
}

async function openDataDirectory() {
  if (!desktopAvailable || !canOpenDataDir.value) return
  try {
    await backend.openDataDirectory('root')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '无法打开数据目录'))
  }
}

/** 打开软件日志目录，不受 canOpenDataDir 限制，便于 LOCATION_UNCONFIRMED 下直接获取启动日志 */
async function openLogsDirectory() {
  if (!desktopAvailable) return
  try {
    await backend.openDataDirectory('logs')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '无法打开日志目录'))
  }
}
</script>

<template>
  <el-dialog
    :model-value="visible"
    title="题库异常诊断与修复"
    width="620px"
    :show-close="true"
    :close-on-click-modal="true"
    :close-on-press-escape="true"
    @update:model-value="handleDialogModelUpdate"
  >
    <div class="recovery-dialog">
      <div class="recovery-dialog__header">
        <div class="recovery-dialog__badge" aria-hidden="true">
          <el-icon><WarningFilled /></el-icon>
        </div>
        <div class="recovery-dialog__summary-wrap">
          <div class="recovery-dialog__title-row">
            <strong>本地题库加载遇到问题</strong>
            <span v-if="appStore.databaseErrorCode" class="recovery-dialog__code">{{ appStore.databaseErrorCode }}</span>
          </div>
          <p class="recovery-dialog__summary">{{ summaryText }}</p>
        </div>
      </div>

      <div class="recovery-dialog__safety" role="status">
        原有题库文件已保留未受损，软件已停止所有写入操作。您可以先关闭此窗口自由浏览主界面，或尝试以下修复方式：
      </div>

      <div v-if="desktopAvailable && availableUpdate" class="recovery-dialog__update-banner" role="status">
        <strong>发现新版本 v{{ availableUpdate.version }}（可能包含此问题修复）</strong>
        <span>点击下方「{{ updateButtonLabel }}」即可下载并安装新版。</span>
      </div>

      <div class="recovery-dialog__actions-grid">
        <div class="recovery-action-item">
          <div class="recovery-action-item__text">
            <strong>1. 检查并升级软件</strong>
            <span>若是旧版本兼容问题，升级至新版后通常可自动恢复正常。</span>
          </div>
          <el-button
            type="primary"
            :loading="updateBusy"
            :disabled="!desktopAvailable"
            @click="handleCheckUpdate"
          >
            {{ updateButtonLabel }}
          </el-button>
        </div>

        <div class="recovery-action-item">
          <div class="recovery-action-item__text">
            <strong>2. 重新加载题库</strong>
            <span>若文件被其他程序短暂占用或磁盘刚恢复连接，可重试加载。</span>
          </div>
          <el-button
            :icon="Refresh"
            :loading="Boolean(appStore.retrying) || retryingDatabase"
            :disabled="!canRetry"
            @click="handleRetry"
          >
            重新加载题库
          </el-button>
        </div>

        <div class="recovery-action-item">
          <div class="recovery-action-item__text">
            <strong>3. 前往备份与恢复（救援模式）</strong>
            <span>从已有的 `.tqb` 备份文件恢复，原损坏数据目录会先隔离保留。</span>
          </div>
          <el-button
            :icon="RefreshLeft"
            :disabled="!canRescueRestore"
            @click="goToBackupRescue"
          >
            前往备份与恢复（救援模式）
          </el-button>
        </div>

        <div class="recovery-action-item">
          <div class="recovery-action-item__text">
            <strong>4. 获取诊断信息与排查目录</strong>
            <span>复制完整诊断信息反馈排查，或直接打开本机日志与数据目录核对文件。</span>
          </div>
          <div class="recovery-action-item__group">
            <el-button :icon="CopyDocument" @click="copyDiagnostics">一键复制诊断信息</el-button>
            <el-button
              v-if="showOpenLogsButton"
              :icon="FolderOpened"
              @click="openLogsDirectory"
            >
              打开日志目录
            </el-button>
            <el-button
              :icon="FolderOpened"
              :disabled="!desktopAvailable || !canOpenDataDir"
              @click="openDataDirectory"
            >
              打开数据目录
            </el-button>
          </div>
        </div>
      </div>

      <details class="recovery-dialog__details">
        <summary>查看技术错误详情与启动日志路径</summary>
        <dl class="recovery-dialog__tech-list">
          <div v-if="appStore.databaseErrorCode">
            <dt>错误代码</dt>
            <dd>{{ appStore.databaseErrorCode }}</dd>
          </div>
          <div>
            <dt>数据目录</dt>
            <dd>{{ displayDataRoot }}</dd>
          </div>
          <div v-if="appStore.startupLogPath">
            <dt>启动日志</dt>
            <dd>{{ appStore.startupLogPath }}</dd>
          </div>
          <div>
            <dt>原始错误</dt>
            <dd>{{ appStore.error || '未返回额外技术错误详情' }}</dd>
          </div>
        </dl>
      </details>
    </div>

    <template #footer>
      <el-button @click="closeDialog">关闭，先浏览主界面</el-button>
    </template>
  </el-dialog>
</template>

<style scoped>
.recovery-dialog {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.recovery-dialog__header {
  display: flex;
  align-items: flex-start;
  gap: 14px;
}

.recovery-dialog__badge {
  width: 44px;
  height: 44px;
  flex: 0 0 44px;
  display: grid;
  place-items: center;
  border: 1px solid var(--tk-danger-border);
  border-radius: 50%;
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
  font-size: 22px;
}

.recovery-dialog__summary-wrap {
  min-width: 0;
  flex: 1;
}

.recovery-dialog__title-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.recovery-dialog__title-row strong {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
  font-weight: 700;
}

.recovery-dialog__code {
  padding: 2px 8px;
  border: 1px solid var(--tk-danger-border);
  border-radius: var(--tk-radius-pill);
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
  font-family: var(--tk-font-mono);
  font-size: 11px;
  font-weight: 600;
}

.recovery-dialog__summary {
  margin: 6px 0 0;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  line-height: 1.65;
}

.recovery-dialog__safety {
  padding: 10px 14px;
  border: 1px solid var(--tk-success-border);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-success-soft);
  color: var(--tk-success);
  font-size: var(--tk-text-xs);
  line-height: 1.6;
}

.recovery-dialog__update-banner {
  padding: 11px 14px;
  display: flex;
  flex-direction: column;
  gap: 3px;
  border: 1px solid var(--tk-brand-200);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-50);
}

.recovery-dialog__update-banner strong {
  color: var(--tk-brand-700);
  font-size: var(--tk-text-sm);
}

.recovery-dialog__update-banner span {
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
}

.recovery-dialog__actions-grid {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.recovery-action-item {
  padding: 12px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-sidebar);
}

.recovery-action-item__text {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
}

.recovery-action-item__text strong {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.recovery-action-item__text span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.5;
}

.recovery-action-item__group {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 8px;
  flex-shrink: 0;
}

.recovery-action-item__group :deep(.el-button + .el-button) {
  margin-left: 0;
}

.recovery-dialog__details {
  padding: 10px 14px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-subtle);
  font-size: var(--tk-text-xs);
}

.recovery-dialog__details summary {
  color: var(--tk-ink-secondary);
  font-weight: 600;
  cursor: pointer;
  user-select: none;
}

.recovery-dialog__tech-list {
  margin: 10px 0 0;
  display: flex;
  flex-direction: column;
  gap: 8px;
  user-select: text;
}

.recovery-dialog__tech-list > div {
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr);
  gap: 8px;
}

.recovery-dialog__tech-list dt {
  color: var(--tk-ink-muted);
}

.recovery-dialog__tech-list dd {
  margin: 0;
  color: var(--tk-ink-primary);
  font-family: var(--tk-font-mono);
  word-break: break-all;
  white-space: pre-wrap;
}
</style>

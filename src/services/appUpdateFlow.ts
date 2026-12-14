import { h } from 'vue'
import { ElLoading, ElMessage, ElMessageBox } from 'element-plus'
import {
  checkForAppUpdate,
  downloadPendingAppUpdate,
  hasDownloadedAppUpdate,
  installDownloadedAppUpdate,
  installPendingAppUpdate,
  type AppUpdateInfo,
} from './appUpdater'
import { canCloseApplication } from './closeProtection'
import { safeUpdateNotes } from '../utils/appUpdatePolicy'

export type AppUpdateFlowOutcome = 'current' | 'deferred' | 'staged' | 'installing'

export interface AppUpdateFlowResult {
  outcome: AppUpdateFlowOutcome
  update: AppUpdateInfo | null
}
let backgroundFlowInFlight: Promise<AppUpdateFlowResult> | null = null
let manualFlowInFlight: Promise<AppUpdateFlowResult> | null = null

function updateMessage(update: AppUpdateInfo) {
  const notes = safeUpdateNotes(update.notes)
  return h('div', { class: 'app-update-prompt' }, [
    h('p', `当前版本 ${update.currentVersion}，发现新版本 ${update.version}。`),
    h('p', '确认后将下载并校验安装包。安装时软件会自动关闭并重新启动，请先保存正在编辑的内容。'),
    notes
      ? h('div', {
          style: 'margin-top: 12px; padding: 10px 12px; white-space: pre-wrap; border-radius: 6px; background: #f6f8fa; color: #475569;',
        }, notes)
      : null,
  ])
}

async function runManualUpdateFlow(): Promise<AppUpdateFlowResult> {
  const update = await checkForAppUpdate()
  if (!update) {
    ElMessage.success('当前已是最新版本')
    return { outcome: 'current', update: null }
  }

  try {
    await ElMessageBox.confirm(updateMessage(update), `发现新版本 ${update.version}`, {
      type: 'info',
      confirmButtonText: '下载并安装',
      cancelButtonText: '稍后提醒',
      closeOnClickModal: false,
    })
  } catch {
    return { outcome: 'deferred', update }
  }

  const loading = ElLoading.service({
    lock: true,
    text: '正在准备下载更新…',
    background: 'rgba(15, 23, 42, 0.35)',
  })
  try {
    if (!(await canCloseApplication())) return { outcome: 'deferred', update }
    await installPendingAppUpdate((progress) => {
      if (progress.phase === 'installing') {
        loading.setText('下载完成，正在校验签名并启动安装…')
      } else if (progress.percent == null) {
        loading.setText('正在下载更新…')
      } else {
        loading.setText(`正在下载更新… ${progress.percent}%`)
      }
    })
    return { outcome: 'installing', update }
  } finally {
    loading.close()
  }
}

export interface CheckAndStageAppUpdateOptions {
  /** 远端版本元数据检查完成瞬间（静默整包下载开始前）触发的回调 */
  onUpdateDetected?: (update: AppUpdateInfo | null) => void
}

async function runBackgroundUpdateFlow(
  onUpdateDetected?: (update: AppUpdateInfo | null) => void,
): Promise<AppUpdateFlowResult> {
  let update: AppUpdateInfo | null = null
  try {
    update = await checkForAppUpdate()
    try {
      onUpdateDetected?.(update)
    } catch {
      // 外部状态同步异常不影响后台更新主流程
    }
    if (!update) return { outcome: 'current', update: null }
    await downloadPendingAppUpdate()
    return { outcome: 'staged', update }
  } catch {
    // 后台更新失败绝不能影响日常离线使用或正常退出流程
    return { outcome: 'deferred', update }
  }
}

/** 异常降级态专用的轻量元数据检查：仅查询是否有新版本，不发起静默整包下载，零阻塞手动检查更新 */
export async function checkOnlyAppUpdate(): Promise<AppUpdateFlowResult> {
  if (manualFlowInFlight) {
    return manualFlowInFlight.catch(() => ({ outcome: 'deferred' as const, update: null }))
  }
  try {
    const update = await checkForAppUpdate()
    return { outcome: update ? 'deferred' : 'current', update }
  } catch {
    return { outcome: 'deferred', update: null }
  }
}

/** 启动后静默检查并后台下载校验安装包，仅在本次会话正常退出时自动安装 */
export function checkAndStageAppUpdate(
  options?: CheckAndStageAppUpdateOptions,
): Promise<AppUpdateFlowResult> {
  if (manualFlowInFlight) {
    return manualFlowInFlight.catch(() => ({ outcome: 'deferred', update: null }))
  }
  if (backgroundFlowInFlight) {
    if (options?.onUpdateDetected) {
      void backgroundFlowInFlight.then((result) => {
        try {
          options.onUpdateDetected?.(result.update)
        } catch {
          // 忽略回调异常
        }
      })
    }
    return backgroundFlowInFlight
  }
  const task = Promise.resolve().then(() => runBackgroundUpdateFlow(options?.onUpdateDetected))
  backgroundFlowInFlight = task
  const clear = () => {
    if (backgroundFlowInFlight === task) backgroundFlowInFlight = null
  }
  void task.then(clear, clear)
  return task
}

/** 设置页或异常横幅显式触发的手动检查更新与立即安装流程 */
export function checkAndOfferAppUpdate(): Promise<AppUpdateFlowResult> {
  if (manualFlowInFlight) return manualFlowInFlight
  const background = backgroundFlowInFlight
  const syncLoading = background
    ? ElLoading.service({
        lock: true,
        text: '正在同步后台更新进度…',
        background: 'rgba(15, 23, 42, 0.35)',
      })
    : null
  const task = Promise.resolve().then(async () => {
    // 若健康态后台预下载仍在进行，立即展示同步进度提示并在收束后弹出手动确认框
    if (background) {
      try {
        await background
      } finally {
        syncLoading?.close()
      }
    }
    return runManualUpdateFlow()
  })
  manualFlowInFlight = task
  const clear = () => {
    if (manualFlowInFlight === task) manualFlowInFlight = null
  }
  void task.then(clear, clear)
  return task
}

/** 仅在所有编辑器通过正常关闭保护后调用，尝试启动已下载好的安装包 */
export async function installStagedAppUpdateOnClose(): Promise<boolean> {
  if (!hasDownloadedAppUpdate()) return false
  try {
    await installDownloadedAppUpdate()
    return true
  } catch {
    // 安装程序无法启动时保留常规退出链路
    return false
  }
}

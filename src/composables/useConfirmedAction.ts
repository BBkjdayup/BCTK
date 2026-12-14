import { ref, type Ref } from 'vue'
import { ElMessage, ElMessageBox, type ElMessageBoxOptions } from 'element-plus'
import { errorMessage } from '../services/errors'
import { useLifecycleGuard, type LifecycleGuard } from './useLifecycleGuard'

export interface UseConfirmedActionOptions {
  /** 外部共享的忙碌态 Ref；省略时内部创建独立状态 */
  busy?: Ref<boolean>
  /** 外部共享的生命周期守卫；省略时自动绑定当前组件生命周期 */
  lifecycle?: LifecycleGuard
}

export interface ConfirmedActionParams {
  message: string
  title: string
  confirmOptions?: ElMessageBoxOptions
  /** 确认弹窗通过后、正式执行前的二次校验（如账号未切换、前置状态仍满足） */
  beforeExecute?: () => boolean
  /** 用户确认后执行的实际业务动作 */
  action: () => unknown | Promise<unknown>
  /** 执行成功后展示的提示文案；省略时不自动提示 */
  successMessage?: string
  /** 执行成功后的收尾回调（仅组件存活时调用） */
  onSuccess?: () => void
  /** 执行失败时的兜底错误文案 */
  errorFallback?: string
  /** 自定义错误处理（仅组件存活时调用）；提供后替代默认错误提示 */
  onError?: (reason: unknown) => void
}

/**
 * 统一封装破坏性确认动作：
 * - 在确认弹窗期间与异步执行期间自动防重入；
 * - 取消/关闭确认框时静默返回 `false`；
 * - 确认后与执行后自动检查组件存活状态，避免卸载后误触发修改或弹出过期提示。
 */
export function useConfirmedAction(options: UseConfirmedActionOptions = {}) {
  const lifecycle = options.lifecycle ?? useLifecycleGuard()
  const busy = options.busy ?? ref(false)
  const confirming = ref(false)

  async function runConfirmed(params: ConfirmedActionParams): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value || confirming.value) return false
    confirming.value = true
    try {
      await ElMessageBox.confirm(
        params.message,
        params.title,
        params.confirmOptions ?? { type: 'warning' },
      )
    } catch {
      return false
    } finally {
      confirming.value = false
    }

    if (!lifecycle.isActive() || busy.value) return false
    if (params.beforeExecute && !params.beforeExecute()) return false

    busy.value = true
    try {
      await params.action()
      if (!lifecycle.isActive()) return false
      params.onSuccess?.()
      if (params.successMessage) ElMessage.success(params.successMessage)
      return true
    } catch (reason) {
      if (lifecycle.isActive()) {
        if (params.onError) {
          params.onError(reason)
        } else {
          ElMessage.error(errorMessage(reason, params.errorFallback ?? '操作未完成'))
        }
      }
      return false
    } finally {
      busy.value = false
    }
  }

  return {
    busy,
    confirming,
    runConfirmed,
  }
}

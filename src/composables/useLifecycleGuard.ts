import { getCurrentScope, onBeforeUnmount } from 'vue'

export interface LifecycleGuard {
  /** 当前组件是否仍处于挂载活跃状态 */
  isActive: () => boolean
  /** 递增并返回指定命名空间的请求代际令牌 */
  nextToken: (key?: string) => number
  /** 使指定命名空间的当前代际令牌立即失效 */
  invalidate: (key?: string) => void
  /** 判断令牌是否仍为指定命名空间的最新代际且组件未卸载 */
  isCurrent: (token: number, key?: string) => boolean
}

const DEFAULT_TOKEN_KEY = '__default__'

/**
 * 统一的组件生命周期与异步请求代际守卫：
 * - 自动在 `onBeforeUnmount` 置位失活并推进全部代际令牌，防止卸载后晚到回调写回状态或误弹提示；
 * - 支持多命名空间 `nextToken(key)` / `isCurrent(token, key)`，替代零散手写的 `unmounted` / `pageActive` / `sequence`。
 */
export function useLifecycleGuard(): LifecycleGuard {
  let active = true
  const sequences = new Map<string, number>()

  const nextToken = (key = DEFAULT_TOKEN_KEY): number => {
    const next = (sequences.get(key) ?? 0) + 1
    sequences.set(key, next)
    return next
  }

  const invalidate = (key = DEFAULT_TOKEN_KEY): void => {
    nextToken(key)
  }

  const isActive = (): boolean => active

  const isCurrent = (token: number, key = DEFAULT_TOKEN_KEY): boolean => (
    active && sequences.get(key) === token
  )

  if (getCurrentScope()) {
    onBeforeUnmount(() => {
      active = false
      for (const key of sequences.keys()) {
        sequences.set(key, (sequences.get(key) ?? 0) + 1)
      }
    })
  }

  return {
    isActive,
    nextToken,
    invalidate,
    isCurrent,
  }
}

const MODAL_SELECTOR = '.el-overlay, .el-dialog, .el-drawer, .el-message-box'
const POPPER_SELECTOR = '.el-popper, .el-select-dropdown'

/** 将事件目标（含 Text 节点）安全规范化为最近的 Element */
export function resolveEventTargetElement(target: EventTarget | null): Element | null {
  if (target instanceof Element) return target
  if (target instanceof Node) return target.parentElement
  return null
}

/**
 * 沿 DOM 父链至 `document.body` 检查元素及其祖先是否可见，
 * 兼容 jsdom 与 Element Plus `:modal="false"` 弹窗/抽屉场景。
 */
export function isElementVisible(node: HTMLElement): boolean {
  let current: HTMLElement | null = node
  while (current) {
    if (
      current.hasAttribute('hidden')
      || current.getAttribute('aria-hidden') === 'true'
      || current.style.display === 'none'
      || current.style.visibility === 'hidden'
    ) {
      return false
    }
    if (typeof window !== 'undefined' && typeof window.getComputedStyle === 'function') {
      const computed = window.getComputedStyle(current)
      if (computed.display === 'none' || computed.visibility === 'hidden') {
        return false
      }
    }
    if (current === document.body) break
    current = current.parentElement
  }
  return true
}

/** 判断当前文档中是否存在任意可见模态遮罩、弹窗、抽屉或消息框 */
export function hasVisibleModalOverlay(): boolean {
  if (typeof document === 'undefined') return false
  const modals = document.querySelectorAll<HTMLElement>(MODAL_SELECTOR)
  return Array.from(modals).some((el) => isElementVisible(el))
}

/** 判断事件目标是否位于模态遮罩、弹窗、抽屉或消息框内部 */
export function isEventInsideModal(target: EventTarget | null): boolean {
  const element = resolveEventTargetElement(target)
  if (!element) return false
  return Boolean(element.closest(MODAL_SELECTOR))
}

/** 判断当前文档中是否存在可见的 Element Plus 下拉/弹出层 */
export function hasVisiblePopper(): boolean {
  if (typeof document === 'undefined') return false
  const poppers = document.querySelectorAll<HTMLElement>(POPPER_SELECTOR)
  return Array.from(poppers).some((el) => isElementVisible(el))
}

import { describe, expect, it } from 'vitest'
import {
  hasVisibleModalOverlay,
  hasVisiblePopper,
  isElementVisible,
  isEventInsideModal,
  resolveEventTargetElement,
} from './modalGuard'

describe('modalGuard', () => {
  it('detects visible modal overlays, dialogs, drawers and message boxes including non-modal dialogs', () => {
    expect(hasVisibleModalOverlay()).toBe(false)

    // 1. 常规带遮罩 .el-overlay > .el-dialog，且父级隐藏时视为不可见
    const overlay = document.createElement('div')
    overlay.className = 'el-overlay'
    const dialog = document.createElement('div')
    dialog.className = 'el-dialog'
    const innerInput = document.createElement('input')
    dialog.appendChild(innerInput)
    overlay.appendChild(dialog)
    document.body.appendChild(overlay)
    try {
      expect(hasVisibleModalOverlay()).toBe(true)
      expect(isEventInsideModal(innerInput)).toBe(true)

      const textNode = document.createTextNode('模态文字')
      dialog.appendChild(textNode)
      expect(resolveEventTargetElement(textNode)).toBe(dialog)
      expect(isEventInsideModal(textNode)).toBe(true)

      // 父级祖先 display: none 隐藏后，子 .el-dialog 也应判定为不可见
      overlay.style.display = 'none'
      expect(isElementVisible(dialog)).toBe(false)
      expect(hasVisibleModalOverlay()).toBe(false)
    } finally {
      overlay.remove()
    }

    // 2. :modal="false" 场景：无 .el-overlay，仅存在独立可见的 .el-drawer
    const drawerHost = document.createElement('div')
    const drawer = document.createElement('div')
    drawer.className = 'el-drawer'
    drawerHost.appendChild(drawer)
    document.body.appendChild(drawerHost)
    try {
      expect(hasVisibleModalOverlay()).toBe(true)

      drawer.setAttribute('aria-hidden', 'true')
      expect(hasVisibleModalOverlay()).toBe(false)

      drawer.removeAttribute('aria-hidden')
      drawerHost.style.visibility = 'hidden'
      expect(hasVisibleModalOverlay()).toBe(false)
    } finally {
      drawerHost.remove()
    }
  })

  it('detects visible Element Plus poppers', () => {
    expect(hasVisiblePopper()).toBe(false)
    const popper = document.createElement('div')
    popper.className = 'el-popper'
    document.body.appendChild(popper)
    try {
      expect(hasVisiblePopper()).toBe(true)
      popper.style.display = 'none'
      expect(hasVisiblePopper()).toBe(false)
    } finally {
      popper.remove()
    }
  })
})

import { describe, expect, it, vi } from 'vitest'
import type { Editor } from '@tiptap/core'
import { createEditorImageNodeView } from './editorImageNodeView'

function createMockNodeView(isEditable: boolean) {
  const node = {
    type: { name: 'image' },
    attrs: {
      src: 'data:image/png;base64,AA==',
      width: 200,
      height: 100,
      alt: '图示',
      title: '',
    },
  }
  const dispatch = vi.fn()
  const setNodeMarkup = vi.fn(() => ({ type: 'setNodeMarkup' }))
  const setNodeSelection = vi.fn()
  const viewDom = document.createElement('div')
  Object.defineProperty(viewDom, 'clientWidth', { value: 800, configurable: true })
  Object.defineProperty(viewDom, 'offsetWidth', { value: 800, configurable: true })

  const editor = {
    isEditable,
    isDestroyed: false,
    view: {
      dom: viewDom,
      dispatch,
    },
    state: {
      doc: {
        nodeAt: vi.fn(() => node),
      },
      tr: {
        setNodeMarkup,
      },
    },
    commands: {
      setNodeSelection,
    },
  }

  const renderer = createEditorImageNodeView({
    cached: () => undefined,
    load: () => Promise.resolve({ src: 'data:image/png;base64,AA==', width: 200, height: 100 }),
  })
  const view = renderer({
    node: node as never,
    editor: editor as unknown as Editor,
    getPos: () => 0,
    HTMLAttributes: {},
    decorations: [] as never,
    innerDecorations: [] as never,
    extension: {} as never,
    view: editor.view as never,
  })
  viewDom.appendChild(view.dom)
  const handle = view.dom.querySelector('.rich-editor-image-node__handle') as HTMLElement
  return { editor, view, handle, dispatch, setNodeMarkup, setNodeSelection }
}

describe('editorImageNodeView editable guard', () => {
  it('blocks pointer drag, keyboard resize and commitSize when editor.isEditable is false', () => {
    const { editor, view, handle, dispatch, setNodeSelection } = createMockNodeView(false)
    try {
      // 1. 只读态 pointerdown 不进入拖拽也不选中节点
      const pointerDown = new Event('pointerdown', { bubbles: true, cancelable: true }) as PointerEvent
      Object.defineProperty(pointerDown, 'button', { value: 0 })
      Object.defineProperty(pointerDown, 'isPrimary', { value: true })
      Object.defineProperty(pointerDown, 'pointerId', { value: 1 })
      Object.defineProperty(pointerDown, 'clientX', { value: 100 })
      handle.dispatchEvent(pointerDown)
      expect(view.dom.classList.contains('is-resizing')).toBe(false)
      expect(setNodeSelection).not.toHaveBeenCalled()
      expect(dispatch).not.toHaveBeenCalled()

      // 2. 只读态方向键不调整图片尺寸
      const keyDown = new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true })
      handle.dispatchEvent(keyDown)
      expect(dispatch).not.toHaveBeenCalled()
    } finally {
      view.destroy?.()
      expect(editor.isEditable).toBe(false)
    }
  })

  it('guards commitSize if editor becomes read-only mid-drag and allows resizing while editable', () => {
    const { editor, view, handle, dispatch, setNodeMarkup } = createMockNodeView(true)
    try {
      // 1. 可编辑态开启拖拽，但松手前切换为只读态，commitSize 必须拦截写入
      const pointerDown = new Event('pointerdown', { bubbles: true, cancelable: true }) as PointerEvent
      Object.defineProperty(pointerDown, 'button', { value: 0 })
      Object.defineProperty(pointerDown, 'isPrimary', { value: true })
      Object.defineProperty(pointerDown, 'pointerId', { value: 7 })
      Object.defineProperty(pointerDown, 'clientX', { value: 100 })
      handle.dispatchEvent(pointerDown)
      expect(view.dom.classList.contains('is-resizing')).toBe(true)

      const pointerMove = new Event('pointermove', { bubbles: true, cancelable: true }) as PointerEvent
      Object.defineProperty(pointerMove, 'pointerId', { value: 7 })
      Object.defineProperty(pointerMove, 'clientX', { value: 160 })
      window.dispatchEvent(pointerMove)

      editor.isEditable = false
      const pointerUp = new Event('pointerup', { bubbles: true, cancelable: true }) as PointerEvent
      Object.defineProperty(pointerUp, 'pointerId', { value: 7 })
      window.dispatchEvent(pointerUp)
      expect(dispatch).not.toHaveBeenCalled()

      // 2. 恢复可编辑态后方向键可正常提交新尺寸
      editor.isEditable = true
      const keyDown = new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true })
      handle.dispatchEvent(keyDown)
      expect(setNodeMarkup).toHaveBeenCalledTimes(1)
      expect(dispatch).toHaveBeenCalledTimes(1)
    } finally {
      view.destroy?.()
    }
  })
})

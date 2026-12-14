import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import DocumentQuestionEditorView from './DocumentQuestionEditorView.vue'
import { plainTextRichContent } from '../utils/richContent'

const mocks = vi.hoisted(() => ({
  confirm: vi.fn().mockResolvedValue(undefined),
  warning: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
  listDocumentEntryTemplates: vi.fn().mockResolvedValue([]),
  getDocumentQuestionDraft: vi.fn().mockResolvedValue(null),
  saveDocumentQuestionDraft: vi.fn().mockResolvedValue({ autosavedAt: 1 }),
  deleteDocumentQuestionDraft: vi.fn().mockResolvedValue(undefined),
  getWordImportDraft: vi.fn().mockResolvedValue(null),
  saveWordImportDraft: vi.fn().mockResolvedValue({ autosavedAt: 2 }),
  deleteWordImportDraft: vi.fn().mockResolvedValue(undefined),
}))

const appStore = reactive({
  subjects: [{
    id: 'subject-1',
    name: '数学',
    sortOrder: 1024,
    questionCount: 0,
    createdAt: 1,
    updatedAt: 1,
    chapters: [{
      id: 'chapter-1',
      name: '第一章',
      units: [],
      sortOrder: 1024,
      questionCount: 0,
      lastAccessedAt: null,
      createdAt: 1,
      updatedAt: 1,
    }],
  }],
  questionTypes: [{
    code: 'single_choice',
    name: '单选题',
    behavior: 'single_choice' as const,
    sortOrder: 1024,
    isBuiltin: true,
    isEnabled: true,
    defaultOptions: [],
  }],
  pendingDraftCount: 0,
})

vi.mock('../stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('../stores/questionBank', () => ({ useQuestionBankStore: () => ({ filters: {} }) }))
vi.mock('../services/backend', () => ({
  backend: {
    listDocumentEntryTemplates: mocks.listDocumentEntryTemplates,
    getDocumentQuestionDraft: mocks.getDocumentQuestionDraft,
    saveDocumentQuestionDraft: mocks.saveDocumentQuestionDraft,
    deleteDocumentQuestionDraft: mocks.deleteDocumentQuestionDraft,
    getWordImportDraft: mocks.getWordImportDraft,
    saveWordImportDraft: mocks.saveWordImportDraft,
    deleteWordImportDraft: mocks.deleteWordImportDraft,
  },
}))
vi.mock('element-plus', async (original) => ({
  ...(await original<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
    warning: mocks.warning,
  },
  ElMessageBox: { confirm: mocks.confirm },
}))

const EditorStub = defineComponent({
  name: 'RichTextEditor',
  props: ['modelValue'],
  emits: ['update:modelValue'],
  template: '<div class="rich-text-editor-stub" />',
})

const WordImportStub = defineComponent({
  name: 'WordImportStub',
  template: '<div class="word-import-stub">识别结果审查页</div>',
})

const HostApp = defineComponent({
  components: { RouterView },
  template: '<RouterView />',
})

async function mountWithRealRouter() {
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/questions/document', component: DocumentQuestionEditorView },
      { path: '/word-import', component: WordImportStub },
    ],
  })
  await router.push('/questions/document')
  await router.isReady()

  const wrapper = mount(HostApp, {
    global: {
      plugins: [router],
      stubs: {
        RichTextEditor: EditorStub,
        DocumentEntryTemplateDialog: true,
        FormulaCompatibilityNotice: true,
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
        ElIcon: true,
        ElSelect: true,
        ElOption: true,
        ElTooltip: { template: '<div><slot /></div>' },
        ElInput: true,
        ElInputNumber: true,
      },
    },
  })
  await flushPromises()
  return { router, wrapper }
}

beforeEach(() => {
  vi.clearAllMocks()
  appStore.pendingDraftCount = 0
  mocks.confirm.mockResolvedValue(undefined)
  mocks.listDocumentEntryTemplates.mockResolvedValue([])
  mocks.getDocumentQuestionDraft.mockResolvedValue(null)
  mocks.saveDocumentQuestionDraft.mockResolvedValue({ autosavedAt: 1 })
  mocks.deleteDocumentQuestionDraft.mockResolvedValue(undefined)
  mocks.getWordImportDraft.mockResolvedValue(null)
  mocks.saveWordImportDraft.mockResolvedValue({ autosavedAt: 2 })
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('DocumentQuestionEditorView 真实路由识别转入审查页回归测试 (H2)', () => {
  it('确认转入审查页后放行真实 onBeforeRouteLeave 跳转到 /word-import，且绝不再调用 autosave 重写已删草稿', async () => {
    const { router, wrapper } = await mountWithRealRouter()
    try {
      wrapper.getComponent(EditorStub).vm.$emit(
        'update:modelValue',
        plainTextRichContent('题型：单选题\n题目：1+1等于几？\nA. 1\nB. 2\n答案：B'),
      )
      await flushPromises()

      const callOrder: string[] = []
      mocks.saveDocumentQuestionDraft.mockImplementation(async () => {
        callOrder.push('saveDocumentQuestionDraft')
        return { autosavedAt: 10 }
      })
      mocks.saveWordImportDraft.mockImplementation(async () => {
        callOrder.push('saveWordImportDraft')
        return { autosavedAt: 20 }
      })
      mocks.deleteDocumentQuestionDraft.mockImplementation(async () => {
        callOrder.push('deleteDocumentQuestionDraft')
      })

      const startBtn = wrapper.findAll('button').find((btn) => btn.text().includes('开始识别'))!
      await startBtn.trigger('click')
      await flushPromises()

      expect(router.currentRoute.value.path).toBe('/word-import')
      expect(router.currentRoute.value.query).toEqual({ source: 'document-entry' })
      expect(wrapper.find('.word-import-stub').exists()).toBe(true)
      expect(mocks.warning).not.toHaveBeenCalled()
      // 验证删草稿之后绝无再次 saveDocumentQuestionDraft（不会被 confirmSaveAndLeave 写回）
      const deleteIndex = callOrder.indexOf('deleteDocumentQuestionDraft')
      expect(deleteIndex).toBeGreaterThan(-1)
      expect(callOrder.slice(deleteIndex + 1)).not.toContain('saveDocumentQuestionDraft')
    } finally {
      wrapper.unmount()
    }
  })

  it('转入审查页跳转挂起期间按钮禁用并阻止 beginRecognition 重入，导航取消后复位状态', async () => {
    const { router, wrapper } = await mountWithRealRouter()
    try {
      let releaseGuard!: (allow: boolean) => void
      const removeGuard = router.beforeEach((to) => {
        if (to.path === '/word-import') {
          return new Promise<boolean>((resolve) => {
            releaseGuard = resolve
          })
        }
        return true
      })

      wrapper.getComponent(EditorStub).vm.$emit(
        'update:modelValue',
        plainTextRichContent('题型：单选题\n题目：防重入测试题\nA. 1\nB. 2\n答案：A'),
      )
      await flushPromises()

      const view = wrapper.getComponent(DocumentQuestionEditorView)
      const state = (view.vm as unknown as {
        $: { setupState: { beginRecognition: () => Promise<void> } }
      }).$.setupState

      const startBtn = wrapper.findAll('button').find((btn) => btn.text().includes('开始识别'))!
      const recognitionTask = state.beginRecognition()
      await flushPromises()

      // 此时 recognizing 已复位，leavingToReview 为 true：按钮禁用且重入被忽略
      expect(startBtn.attributes('disabled')).toBeDefined()
      await state.beginRecognition()
      expect(mocks.saveWordImportDraft).toHaveBeenCalledTimes(1)

      // 取消路由后状态复位，按钮恢复可用
      releaseGuard(false)
      await recognitionTask
      await flushPromises()
      removeGuard()

      expect(router.currentRoute.value.path).toBe('/questions/document')
      expect(startBtn.attributes('disabled')).toBeUndefined()
    } finally {
      wrapper.unmount()
    }
  })

  it('清理旧草稿窗口内拦截 Ctrl+S 与 60 秒自动保存，并阻断未清理完成时的手动离页 (L4)', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const { router, wrapper } = await mountWithRealRouter()
    try {
      wrapper.getComponent(EditorStub).vm.$emit(
        'update:modelValue',
        plainTextRichContent('题型：单选题\n题目：草稿清理窗口测试\nA. 1\nB. 2\n答案：A'),
      )
      await flushPromises()

      let finishDelete!: () => void
      mocks.deleteDocumentQuestionDraft.mockImplementationOnce(() => new Promise<void>((resolve) => {
        finishDelete = resolve
      }))

      const view = wrapper.getComponent(DocumentQuestionEditorView)
      const state = (view.vm as unknown as {
        $: { setupState: { beginRecognition: () => Promise<void>; dirty: boolean } }
      }).$.setupState

      const recognitionTask = state.beginRecognition()
      await flushPromises()
      expect(mocks.deleteDocumentQuestionDraft).toHaveBeenCalledTimes(1)
      const savesBeforeDelete = mocks.saveDocumentQuestionDraft.mock.calls.length

      // 清理窗口内即使发生编辑，Ctrl+S 与 60s 定时器均不得重新触发 saveDocumentQuestionDraft
      state.dirty = true
      const ctrlS = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true })
      window.dispatchEvent(ctrlS)
      await vi.advanceTimersByTimeAsync(60_000)
      await flushPromises()
      expect(ctrlS.defaultPrevented).toBe(true)
      expect(mocks.saveDocumentQuestionDraft).toHaveBeenCalledTimes(savesBeforeDelete)

      // 清理尚未完成时，尝试手动切换路由仍应被 recognizing 守卫拦截
      await router.push('/word-import')
      expect(router.currentRoute.value.path).toBe('/questions/document')
      expect(mocks.warning).toHaveBeenCalledWith('正在保存文档识别结果，请等待完成后再离开。')

      // 释放删除后顺利跳转至审查页，期间无二次草稿写回
      finishDelete()
      await recognitionTask
      await flushPromises()

      expect(router.currentRoute.value.path).toBe('/word-import')
      expect(mocks.saveDocumentQuestionDraft).toHaveBeenCalledTimes(savesBeforeDelete)
    } finally {
      vi.useRealTimers()
      wrapper.unmount()
    }
  })
})

import { flushPromises, mount } from '@vue/test-utils'
import { reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import QuestionBankView from './QuestionBankView.vue'

const mocks = vi.hoisted(() => ({
  confirm: vi.fn(),
  load: vi.fn().mockResolvedValue(undefined),
  moveToRecycle: vi.fn().mockResolvedValue(undefined),
}))

const appStore = reactive({
  subjects: [],
  tags: [],
  questionTypes: [],
  refreshTaxonomy: vi.fn().mockResolvedValue(undefined),
})

const bankStore = reactive({
  loading: false,
  error: '',
  total: 1,
  previewQuestion: null,
  questions: [{
    id: 'q-1',
    type: 'single_choice',
    stem: { schemaVersion: 1, html: '<p>测试题</p>', plainText: '测试题' },
    subjectId: 's-1',
    chapterId: 'c-1',
    subjectName: '数学',
    chapterName: '第一章',
    tags: [],
    usageCount: 0,
    lastUsedAt: null,
    createdAt: 1,
    updatedAt: 1,
  }],
  selectedIds: ['q-1'] as string[],
  filters: {
    deleted: false,
    keyword: '',
    subjectId: undefined as string | undefined,
    chapterId: undefined as string | undefined,
    unitId: undefined as string | undefined,
    unassignedUnit: false,
    type: undefined as string | undefined,
    usage: 'all',
    tagIds: [] as string[],
    page: 1,
    pageSize: 100,
  },
  initializeFilters: vi.fn().mockReturnValue(false),
  resetFilters: vi.fn(),
  load: mocks.load,
  moveToRecycle: mocks.moveToRecycle,
})

vi.mock('vue-router', () => ({
  useRouter: () => ({ push: vi.fn() }),
}))
vi.mock('../stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('../stores/questionBank', () => ({ useQuestionBankStore: () => bankStore }))
vi.mock('../stores/paper', () => ({ usePaperStore: () => ({ addQuestion: vi.fn() }) }))
vi.mock('../services/backend', () => ({
  isDesktopRuntime: () => true,
  backend: {
    getSettings: vi.fn().mockResolvedValue({ recycleRetentionDays: 30 }),
  },
}))
vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
  ElMessageBox: { confirm: mocks.confirm },
}))

function mountView() {
  return mount(QuestionBankView, {
    attachTo: document.body,
    global: {
      directives: {
        loading: () => undefined,
      },
      stubs: {
        AppContextMenu: true,
        QuestionLibraryTools: true,
        QuestionHistoryDialog: true,
        QuestionPreviewDrawer: true,
        QuestionBatchEditDialog: true,
        QuestionStemSummary: true,
        ElInput: true,
        ElSelect: true,
        ElOption: true,
        ElButton: { template: '<button><slot /></button>' },
        ElAlert: true,
        ElTable: { template: '<div class="el-table-stub" />' },
        ElTableColumn: true,
        ElPagination: true,
        ElIcon: true,
        ElTooltip: { template: '<span><slot /></span>' },
      },
    },
  })
}

beforeEach(() => {
  mocks.confirm.mockReset().mockRejectedValue('cancel')
  bankStore.selectedIds = ['q-1']
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('QuestionBankView Delete shortcut modal and IME guards', () => {
  it('blocks Delete during IME composition or when child/global dialogs, drawers, or message boxes are visible', async () => {
    const wrapper = mountView()
    try {
      await flushPromises()

      // 1. 输入法组字态不触发删除
      const composingDelete = new KeyboardEvent('keydown', { key: 'Delete', isComposing: true, cancelable: true })
      window.dispatchEvent(composingDelete)
      await flushPromises()
      expect(composingDelete.defaultPrevented).toBe(false)
      expect(mocks.confirm).not.toHaveBeenCalled()

      // 2. 子组件（如 QuestionLibraryTools）或 AppShell 打开可见 .el-dialog / .el-overlay 时拦截 Delete
      const overlay = document.createElement('div')
      overlay.className = 'el-overlay'
      const dialog = document.createElement('div')
      dialog.className = 'el-dialog'
      overlay.appendChild(dialog)
      document.body.appendChild(overlay)
      try {
        const blockedDelete = new KeyboardEvent('keydown', { key: 'Delete', cancelable: true })
        window.dispatchEvent(blockedDelete)
        await flushPromises()
        expect(blockedDelete.defaultPrevented).toBe(false)
        expect(mocks.confirm).not.toHaveBeenCalled()

        // 遮罩隐藏后，正常触发移入回收站确认弹窗
        overlay.style.display = 'none'
        const allowedDelete = new KeyboardEvent('keydown', { key: 'Delete', cancelable: true })
        window.dispatchEvent(allowedDelete)
        await flushPromises()
        expect(allowedDelete.defaultPrevented).toBe(true)
        expect(mocks.confirm).toHaveBeenCalledOnce()
      } finally {
        overlay.remove()
      }
    } finally {
      wrapper.unmount()
    }
  })

  it('reloads question list when clicking reset under default filters (M3)', async () => {
    bankStore.resetFilters.mockImplementation(() => {
      bankStore.questions = []
      bankStore.total = 0
    })

    const wrapper = mountView()
    try {
      await flushPromises()
      mocks.load.mockClear()
      bankStore.resetFilters.mockClear()

      const resetBtn = wrapper.findAll('button').find((btn) => btn.text().trim() === '重置')!
      await resetBtn.trigger('click')
      await flushPromises()

      expect(bankStore.resetFilters).toHaveBeenCalledTimes(1)
      expect(mocks.load).toHaveBeenCalledTimes(1)
    } finally {
      wrapper.unmount()
    }
  })

  it('aborts destructive moveToRecycle when confirm dialog resolves after unmount (P2-6)', async () => {
    bankStore.questions = [{
      id: 'q-1',
      type: 'single_choice',
      stem: { schemaVersion: 1, html: '<p>测试题</p>', plainText: '测试题' },
      subjectId: 's-1',
      chapterId: 'c-1',
      subjectName: '数学',
      chapterName: '第一章',
      tags: [],
      usageCount: 0,
      lastUsedAt: null,
      createdAt: 1,
      updatedAt: 1,
    }]
    let resolveConfirm!: () => void
    mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))

    const wrapper = mountView()
    await flushPromises()
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Delete', cancelable: true }))
    await flushPromises()
    expect(mocks.confirm).toHaveBeenCalledTimes(1)

    wrapper.unmount()
    resolveConfirm()
    await flushPromises()
    expect(mocks.moveToRecycle).not.toHaveBeenCalled()
  })
})

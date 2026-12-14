import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import QuestionEditorView from './QuestionEditorView.vue'
import { plainTextRichContent } from '../utils/richContent'
import type { QuestionDraft } from '../types/domain'

const mocks = vi.hoisted(() => ({
  confirm: vi.fn().mockResolvedValue(undefined),
  warning: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
  info: vi.fn(),
  getQuestionDraft: vi.fn().mockResolvedValue(null),
  saveQuestionDraft: vi.fn().mockResolvedValue({ autosavedAt: 1 }),
  deleteQuestionDraft: vi.fn().mockResolvedValue(undefined),
  checkQuestionDuplicate: vi.fn().mockResolvedValue({
    status: 'none',
    candidate: null,
    evaluatedCandidateCount: 0,
    suspectedThresholdPercent: 90,
    similarityMethod: 'nfkc_char_bigram_dice_v1',
  }),
}))

const appStore = reactive({
  subjects: [
    {
      id: 'subject-1',
      name: '数学',
      sortOrder: 1024,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [{
        id: 'chapter-1',
        name: '第一章',
        units: [{ id: 'unit-1', chapterId: 'chapter-1', name: '单元一', sortOrder: 1, questionCount: 0 }],
        sortOrder: 1024,
        questionCount: 0,
        lastAccessedAt: null,
        createdAt: 1,
        updatedAt: 1,
      }, {
        id: 'chapter-1b',
        name: '第二章',
        units: [{ id: 'unit-1b', chapterId: 'chapter-1b', name: '单元二', sortOrder: 1, questionCount: 0 }],
        sortOrder: 2048,
        questionCount: 0,
        lastAccessedAt: null,
        createdAt: 1,
        updatedAt: 1,
      }],
    },
    {
      id: 'subject-2',
      name: '语文',
      sortOrder: 2048,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [{
        id: 'chapter-2',
        name: '现代文',
        units: [],
        sortOrder: 1024,
        questionCount: 0,
        lastAccessedAt: null,
        createdAt: 1,
        updatedAt: 1,
      }],
    },
  ],
  tags: [],
  questionTypes: [{
    code: 'short_answer',
    name: '简答题',
    behavior: 'open_response' as const,
    sortOrder: 1024,
    isBuiltin: true,
    isEnabled: true,
    defaultOptions: [],
  }],
  pendingDraftCount: 0,
  createTag: vi.fn(),
})

const bankStore = reactive({
  filters: {
    subjectId: 'subject-1' as string | undefined,
    chapterId: 'chapter-1' as string | undefined,
    unitId: undefined as string | undefined,
    unassignedUnit: false,
    page: 1,
  },
  getById: vi.fn(),
  save: vi.fn(),
})

vi.mock('../stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('../stores/questionBank', () => ({ useQuestionBankStore: () => bankStore }))
vi.mock('../services/backend', () => ({
  backend: {
    getQuestionDraft: mocks.getQuestionDraft,
    saveQuestionDraft: mocks.saveQuestionDraft,
    deleteQuestionDraft: mocks.deleteQuestionDraft,
    checkQuestionDuplicate: mocks.checkQuestionDuplicate,
  },
}))
vi.mock('sortablejs', () => ({
  default: class SortableMock {
    destroy() {}
  },
}))
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({
    onCloseRequested: vi.fn(),
    destroy: vi.fn(),
  }),
}))
vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
    warning: mocks.warning,
    info: mocks.info,
  },
  ElMessageBox: { confirm: mocks.confirm },
}))

const RichTextEditorStub = defineComponent({
  name: 'RichTextEditor',
  props: ['modelValue'],
  emits: ['update:modelValue'],
  template: '<div class="rich-text-editor-stub" />',
})

const QuestionsPageStub = defineComponent({
  name: 'QuestionsPageStub',
  template: '<div class="questions-page-stub">题库列表</div>',
})

const HostApp = defineComponent({
  components: { RouterView },
  template: '<RouterView />',
})

async function mountWithRealRouter(initialPath = '/questions/new') {
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/questions', component: QuestionsPageStub },
      { path: '/questions/new', component: QuestionEditorView },
      { path: '/questions/:id/edit', component: QuestionEditorView },
    ],
  })
  await router.push(initialPath)
  await router.isReady()

  const wrapper = mount(HostApp, {
    global: {
      plugins: [router],
      stubs: {
        RichTextEditor: RichTextEditorStub,
        QuestionStemSummary: true,
        FormulaCompatibilityNotice: true,
        UnitSelect: true,
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
        ElDialog: { template: '<div><slot /><slot name="footer" /></div>' },
        ElFormItem: { template: '<label><slot /></label>' },
        ElIcon: { template: '<i><slot /></i>' },
        ElOption: true,
        ElSelect: { template: '<div><slot /></div>' },
      },
    },
  })
  await flushPromises()
  return { router, wrapper }
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.getQuestionDraft.mockResolvedValue(null)
  mocks.saveQuestionDraft.mockResolvedValue({ autosavedAt: 1 })
  mocks.deleteQuestionDraft.mockResolvedValue(undefined)
  mocks.checkQuestionDuplicate.mockResolvedValue({
    status: 'none',
    candidate: null,
    evaluatedCandidateCount: 0,
    suspectedThresholdPercent: 90,
    similarityMethod: 'nfkc_char_bigram_dice_v1',
  })
  bankStore.save.mockResolvedValue({ id: 'q-saved', contentVersion: 1 })
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('QuestionEditorView 真实路由保存跳转回归测试 (H1)', () => {
  it('保存中拦截手动离页，保存并清理草稿后释放 saving 并通过真实 onBeforeRouteLeave 跳转至 /questions', async () => {
    let resolveSave!: (value: { id: string; contentVersion: number }) => void
    bankStore.save.mockImplementationOnce(() => new Promise((resolve) => {
      resolveSave = resolve
    }))

    const { router, wrapper } = await mountWithRealRouter()
    try {
      const editorView = wrapper.getComponent(QuestionEditorView)
      const state = (editorView.vm as unknown as {
        $: { setupState: { draft: QuestionDraft; save: () => Promise<void> } }
      }).$.setupState
      state.draft.type = 'short_answer'
      state.draft.subjectId = 'subject-1'
      state.draft.chapterId = 'chapter-1'
      state.draft.stem = plainTextRichContent('请简述勾股定理')
      state.draft.answer = plainTextRichContent('a² + b² = c²')

      const saveBtn = wrapper.findAll('button').find((btn) => btn.text().includes('保存题目'))!
      const savePromise = saveBtn.trigger('click')
      await flushPromises()

      // 保存尚未完成时按钮禁用，且真实路由尝试离开会被 onBeforeRouteLeave 拦截
      expect(saveBtn.attributes('disabled')).toBeDefined()
      await router.push('/questions')
      expect(router.currentRoute.value.path).toBe('/questions/new')
      expect(mocks.warning).toHaveBeenCalledWith('正在保存题目，请等待保存完成后再离开页面。')
      mocks.warning.mockClear()

      // 保存落库完成后，saving 已复位，真实 router.push('/questions') 经 onBeforeRouteLeave 放行
      resolveSave({ id: 'q-1', contentVersion: 1 })
      await savePromise
      await flushPromises()

      expect(mocks.deleteQuestionDraft).toHaveBeenCalledOnce()
      expect(mocks.warning).not.toHaveBeenCalled()
      expect(mocks.confirm).not.toHaveBeenCalled()
      expect(router.currentRoute.value.path).toBe('/questions')
      expect(wrapper.find('.questions-page-stub').exists()).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })

  it('保存成功后路由跳转期间禁止二次提交，若路由被外部守卫取消则复位 leavingAfterSave', async () => {
    const { router, wrapper } = await mountWithRealRouter()
    try {
      let releaseGuard!: (allow: boolean) => void
      const removeGuard = router.beforeEach((to) => {
        if (to.path === '/questions') {
          return new Promise<boolean>((resolve) => {
            releaseGuard = resolve
          })
        }
        return true
      })

      const editorView = wrapper.getComponent(QuestionEditorView)
      const state = (editorView.vm as unknown as {
        $: { setupState: { draft: QuestionDraft; save: () => Promise<void> } }
      }).$.setupState
      state.draft.type = 'short_answer'
      state.draft.subjectId = 'subject-1'
      state.draft.chapterId = 'chapter-1'
      state.draft.stem = plainTextRichContent('重复提交防护题干')
      state.draft.answer = plainTextRichContent('答案内容')

      const saveBtn = wrapper.findAll('button').find((btn) => btn.text().includes('保存题目'))!
      const savingTask = state.save()
      await flushPromises()

      // 此时 saving 已在 finally 中复位，但正处于 leavingAfterSave 跳转中，按钮仍禁用且再次 save 被拦截
      expect(saveBtn.attributes('disabled')).toBeDefined()
      await state.save()
      expect(bankStore.save).toHaveBeenCalledTimes(1)

      // 模拟外部守卫取消本次导航，leavingAfterSave 应在 finally 中复位，按钮恢复可用
      releaseGuard(false)
      await savingTask
      await flushPromises()
      removeGuard()

      expect(router.currentRoute.value.path).toBe('/questions/new')
      expect(saveBtn.attributes('disabled')).toBeUndefined()
    } finally {
      wrapper.unmount()
    }
  })

  it('新增题表单内改学科、章节和单元时同步 route.query，保留已录题干并允许从左侧树切回原分类 (L7)', async () => {
    const { router, wrapper } = await mountWithRealRouter(
      '/questions/new?subjectId=subject-1&chapterId=chapter-1&unitId=unit-1&unassignedUnit=1',
    )
    try {
      const editorView = wrapper.getComponent(QuestionEditorView)
      const state = (editorView.vm as unknown as {
        $: {
          setupState: {
            draft: QuestionDraft
            onSubjectChanged: () => void
            onChapterChanged: () => void
            syncSidebarSelection: () => void
          }
        }
      }).$.setupState

      // 初始加载已同步清理残留的 unassignedUnit
      expect(router.currentRoute.value.query).toEqual({
        subjectId: 'subject-1',
        chapterId: 'chapter-1',
        unitId: 'unit-1',
      })

      // 先输入题干，验证后续分类路由同步不会重置表单内容
      state.draft.stem = plainTextRichContent('保留不丢失的题干')

      // 1. 表单内改学科到 subject-2，route.query 立即同步更新且清除旧 unitId
      state.draft.subjectId = 'subject-2'
      state.onSubjectChanged()
      await flushPromises()

      expect(state.draft.chapterId).toBe('chapter-2')
      expect(state.draft.unitId).toBeUndefined()
      expect(state.draft.stem.plainText).toBe('保留不丢失的题干')
      expect(router.currentRoute.value.query).toEqual({
        subjectId: 'subject-2',
        chapterId: 'chapter-2',
      })

      // 2. 模拟用户从左侧分类树点回原分类 subject-1 / chapter-1 / unit-1，query 变化后 watch 正常切回
      await router.replace({
        path: '/questions/new',
        query: { subjectId: 'subject-1', chapterId: 'chapter-1', unitId: 'unit-1' },
      })
      await flushPromises()

      expect(state.draft.subjectId).toBe('subject-1')
      expect(state.draft.chapterId).toBe('chapter-1')
      expect(state.draft.unitId).toBe('unit-1')
      expect(state.draft.stem.plainText).toBe('保留不丢失的题干')

      // 3. 表单内切换章节及选择单元，route.query 同步更新
      state.draft.chapterId = 'chapter-1b'
      state.onChapterChanged()
      await flushPromises()
      expect(router.currentRoute.value.query).toEqual({
        subjectId: 'subject-1',
        chapterId: 'chapter-1b',
      })

      state.draft.unitId = 'unit-1b'
      state.syncSidebarSelection()
      await flushPromises()
      expect(router.currentRoute.value.query).toEqual({
        subjectId: 'subject-1',
        chapterId: 'chapter-1b',
        unitId: 'unit-1b',
      })
    } finally {
      wrapper.unmount()
    }
  })
})

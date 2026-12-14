import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ElMessage } from 'element-plus'
import QuestionEditorView from './QuestionEditorView.vue'
import { plainTextRichContent } from '../utils/richContent'
import type { QuestionDraft } from '../types/domain'

const mocks = vi.hoisted(() => ({
  leaveGuard: undefined as undefined | (() => Promise<boolean>),
  push: vi.fn(),
  replace: vi.fn(),
  confirm: vi.fn().mockResolvedValue(undefined),
  getQuestionDraft: vi.fn().mockResolvedValue(null),
  saveQuestionDraft: vi.fn(),
  deleteQuestionDraft: vi.fn().mockResolvedValue(undefined),
}))

const route = reactive({
  params: {} as Record<string, string>,
  query: {} as Record<string, string>,
})

const appStore = reactive({
  subjects: [
    {
      id: 'subject-1',
      name: '学科一',
      sortOrder: 1024,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [{
        id: 'chapter-1',
        name: '章节一',
        units: [{ id: 'unit-1', chapterId: 'chapter-1', name: '单元一', sortOrder: 1, questionCount: 0 }],
        sortOrder: 1024,
        questionCount: 0,
        lastAccessedAt: null,
        createdAt: 1,
        updatedAt: 1,
      }],
    },
    {
      id: 'subject-2',
      name: '学科二',
      sortOrder: 2048,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [{
        id: 'chapter-2',
        name: '章节二',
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
    code: 'single_choice',
    name: '单选题',
    sortOrder: 1024,
    isBuiltin: true,
    isEnabled: true,
    defaultOptions: [],
  }],
  pendingDraftCount: 0,
})

const bankStore = reactive({
  filters: {
    subjectId: undefined as string | undefined,
    chapterId: undefined as string | undefined,
    unitId: undefined as string | undefined,
    page: 1,
  },
  getById: vi.fn(),
  save: vi.fn(),
})

vi.mock('vue-router', () => ({
  useRoute: () => route,
  useRouter: () => ({ push: mocks.push, replace: mocks.replace }),
  onBeforeRouteLeave: (guard: () => Promise<boolean>) => {
    mocks.leaveGuard = guard
  },
}))

vi.mock('../stores/app', () => ({
  useAppStore: () => appStore,
}))

vi.mock('../stores/questionBank', () => ({
  useQuestionBankStore: () => bankStore,
}))

vi.mock('../services/backend', () => ({
  backend: {
    getQuestionDraft: mocks.getQuestionDraft,
    saveQuestionDraft: mocks.saveQuestionDraft,
    deleteQuestionDraft: mocks.deleteQuestionDraft,
    checkQuestionDuplicate: vi.fn(),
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
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
  ElMessageBox: { confirm: mocks.confirm },
}))

const RichTextEditorStub = defineComponent({
  name: 'RichTextEditor',
  props: ['modelValue'],
  emits: ['update:modelValue'],
  template: '<div class="rich-text-editor-stub" />',
})

function mountView() {
  return mount(QuestionEditorView, {
    global: {
      stubs: {
        RichTextEditor: RichTextEditorStub,
        QuestionStemSummary: true,
        ElButton: { template: '<button><slot /></button>' },
        ElDialog: { template: '<div><slot /><slot name="footer" /></div>' },
        ElFormItem: { template: '<label><slot /></label>' },
        ElIcon: { template: '<i><slot /></i>' },
        ElOption: true,
        ElSelect: { template: '<div><slot /></div>' },
      },
    },
  })
}

beforeEach(() => {
  mocks.leaveGuard = undefined
  mocks.push.mockReset().mockResolvedValue(undefined)
  mocks.replace.mockReset().mockResolvedValue(undefined)
  mocks.confirm.mockResolvedValue(undefined)
  mocks.getQuestionDraft.mockResolvedValue(null)
  mocks.saveQuestionDraft.mockResolvedValue({ autosavedAt: 1 })
  bankStore.getById.mockReset()
  appStore.pendingDraftCount = 0
  bankStore.filters.subjectId = undefined
  bankStore.filters.chapterId = undefined
  bankStore.filters.unitId = undefined
  bankStore.filters.page = 1
  route.params = {}
  route.query = {}
})

afterEach(() => {
  vi.useRealTimers()
  vi.clearAllMocks()
})

describe('new question classification', () => {
  beforeEach(() => {
    Object.assign(bankStore.filters, { subjectId: 'subject-1', chapterId: 'chapter-1', unitId: 'unit-1' })
  })

  it('opens a chapter without inheriting its previously selected unit', async () => {
    route.query = { subjectId: 'subject-1', chapterId: 'chapter-1' }
    const wrapper = mountView()
    try {
      await flushPromises()
      const field = () => wrapper.getComponent({ name: 'UnitSelect' }).props('modelValue')
      expect(field()).toBeFalsy()
      route.query = { ...route.query, unitId: 'unit-1' }
      await flushPromises()
      expect(field()).toBe('unit-1')
      route.query = { subjectId: 'subject-1', chapterId: 'chapter-1' }
      await flushPromises()
      expect(field()).toBeFalsy()
    } finally { wrapper.unmount() }
  })

  it('retains the selected unit through the general new-question entry', async () => {
    const wrapper = mountView()
    try {
      await flushPromises()
      expect(wrapper.getComponent({ name: 'UnitSelect' }).props('modelValue')).toBe('unit-1')
    } finally { wrapper.unmount() }
  })
})

describe('QuestionEditorView unsaved-change detection', () => {
  it('restores an outstanding answer review instead of silently clearing it', async () => {
    mocks.getQuestionDraft.mockResolvedValueOnce({
      payload: { type: 'single_choice', stem: plainTextRichContent('题干'), options: [],
        answer: plainTextRichContent('A，因为原选项正确'), explanation: plainTextRichContent(''),
        subjectId: 'subject-1', chapterId: 'chapter-1', tagIds: [], answerReviewRequired: true },
      autosavedAt: 1, stale: false,
    })
    const wrapper = mountView()
    await flushPromises()
    expect(wrapper.get('.answer-review').text()).toContain('已核对答案')
    wrapper.unmount()
  })
  it('keeps correct option identity when moved and persists the review flag after deletion', async () => {
    const wrapper = mountView()
    await flushPromises()
    const state = (wrapper.vm as unknown as { $: { setupState: {
      draft: QuestionDraft; moveOption: (a: number, b: number) => void;
      removeOption: (index: number) => void; autosave: () => Promise<boolean>
    } } }).$.setupState
    state.draft.stem = plainTextRichContent('请选择正确答案')
    state.draft.options = ['正确', '错误', '另一错误'].map((text, position) => ({
      id: `option-${position}`, position, content: plainTextRichContent(text),
    }))
    state.draft.answer = plainTextRichContent('A')
    state.moveOption(0, 1)
    expect(state.draft.answer.plainText).toBe('B')
    state.removeOption(1)
    expect(state.draft.answerReviewRequired).toBe(true)
    expect(state.draft.answer.plainText).toBe('')
    await state.autosave()
    expect(mocks.saveQuestionDraft.mock.calls.at(-1)?.[0].answerReviewRequired).toBe(true)
    wrapper.unmount()
  })
  it('waits for an in-flight autosave and then persists edits made during that write', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    let finishFirst!: (value: { autosavedAt: number }) => void
    let finishSecond!: (value: { autosavedAt: number }) => void
    mocks.saveQuestionDraft
      .mockImplementationOnce(() => new Promise((resolve) => { finishFirst = resolve }))
      .mockImplementationOnce(() => new Promise((resolve) => { finishSecond = resolve }))

    const wrapper = mountView()
    await flushPromises()
    const stemEditor = wrapper.findAllComponents(RichTextEditorStub)[0]!
    const editStem = async (text: string) => {
      stemEditor.vm.$emit('update:modelValue', {
        schemaVersion: 2,
        editor: 'tiptap',
        editorVersion: '3.31.0',
        document: {
          type: 'doc',
          content: [{ type: 'paragraph', content: [{ type: 'text', text }] }],
        },
        html: `<p>${text}</p>`,
        plainText: text,
      })
      await wrapper.get('.editor-page').trigger('input')
      await flushPromises()
    }

    await editStem('定时保存开始前的内容')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(mocks.saveQuestionDraft).toHaveBeenCalledOnce()

    await editStem('保存过程中继续输入的最新内容')
    let leaveCompleted = false
    const leaving = mocks.leaveGuard!().then((allowed) => {
      leaveCompleted = true
      return allowed
    })
    await flushPromises()
    expect(leaveCompleted).toBe(false)

    finishFirst({ autosavedAt: 1 })
    await flushPromises()
    expect(mocks.saveQuestionDraft).toHaveBeenCalledTimes(2)
    expect(mocks.saveQuestionDraft.mock.calls[1]?.[0].stem.plainText).toBe('保存过程中继续输入的最新内容')
    expect(leaveCompleted).toBe(false)

    finishSecond({ autosavedAt: 2 })
    await expect(leaving).resolves.toBe(true)
    wrapper.unmount()
  })

  it('does not treat an input event from an otherwise unchanged empty editor as unsaved content', async () => {
    const wrapper = mountView()
    await flushPromises()

    await wrapper.get('.editor-page').trigger('input')
    await flushPromises()

    await expect(mocks.leaveGuard?.()).resolves.toBe(true)
    expect(mocks.confirm).not.toHaveBeenCalled()
    expect(mocks.saveQuestionDraft).not.toHaveBeenCalled()

    wrapper.unmount()
  })

  it('still protects a real user edit after ignoring no-op input events', async () => {
    const wrapper = mountView()
    await flushPromises()

    const stemEditor = wrapper.findAllComponents(RichTextEditorStub)[0]!
    stemEditor.vm.$emit('update:modelValue', {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [{ type: 'paragraph', content: [{ type: 'text', text: '真实题干' }] }],
      },
      html: '<p>真实题干</p>',
      plainText: '真实题干',
    })
    await wrapper.get('.editor-page').trigger('input')
    await flushPromises()

    await expect(mocks.leaveGuard?.()).resolves.toBe(true)
    expect(mocks.confirm).toHaveBeenCalledOnce()
    expect(mocks.saveQuestionDraft).toHaveBeenCalledOnce()

    wrapper.unmount()
  })

  it('does not protect classification-only changes while all question content is blank', async () => {
    const wrapper = mountView()
    await flushPromises()

    route.query = { subjectId: 'subject-2', chapterId: 'chapter-2' }
    await flushPromises()

    expect(bankStore.filters.subjectId).toBe('subject-2')
    expect(bankStore.filters.chapterId).toBe('chapter-2')
    await expect(mocks.leaveGuard?.()).resolves.toBe(true)
    expect(mocks.confirm).not.toHaveBeenCalled()
    expect(mocks.saveQuestionDraft).not.toHaveBeenCalled()

    wrapper.unmount()
  })

  it('silently removes an old blank draft even when only classification metadata differs', async () => {
    const emptyContent = () => ({
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: { type: 'doc', content: [{ type: 'paragraph' }] },
      html: '',
      plainText: '',
    })
    mocks.getQuestionDraft.mockResolvedValueOnce({
      payload: {
        type: 'short_answer',
        stem: emptyContent(),
        options: [],
        answer: emptyContent(),
        explanation: emptyContent(),
        subjectId: 'subject-2',
        chapterId: 'chapter-2',
        tagIds: ['tag-1'],
        resourceRefs: [],
      },
      autosavedAt: 1,
      stale: false,
    })

    const wrapper = mountView()
    await flushPromises()

    expect(mocks.deleteQuestionDraft).toHaveBeenCalledWith(null)
    expect(mocks.confirm).not.toHaveBeenCalled()
    await expect(mocks.leaveGuard?.()).resolves.toBe(true)

    wrapper.unmount()
  })

  it('places FormulaCompatibilityNotice after the sticky editor actions bar instead of above it', async () => {
    const wrapper = mount(QuestionEditorView, {
      global: {
        stubs: {
          RichTextEditor: RichTextEditorStub,
          QuestionStemSummary: true,
          FormulaCompatibilityNotice: { template: '<aside class="formula-compatibility-notice-stub" />' },
          ElButton: { template: '<button><slot /></button>' },
          ElDialog: { template: '<div><slot /><slot name="footer" /></div>' },
          ElFormItem: { template: '<label><slot /></label>' },
          ElIcon: { template: '<i><slot /></i>' },
          ElOption: true,
          ElSelect: { template: '<div><slot /></div>' },
        },
      },
    })
    try {
      await flushPromises()
      const children = Array.from(wrapper.get('.editor-page').element.children)
      const actionsIndex = children.findIndex((el) => el.classList.contains('editor-actions-bar'))
      const noticeIndex = children.findIndex((el) => el.classList.contains('formula-compatibility-notice-stub'))
      const cardIndex = children.findIndex((el) => el.classList.contains('editor-card'))
      expect(actionsIndex).toBe(0)
      expect(noticeIndex).toBeGreaterThan(actionsIndex)
      expect(cardIndex).toBeGreaterThan(noticeIndex)
    } finally {
      wrapper.unmount()
    }
  })

  it('guards Ctrl+S against IME composition, extra modifiers, and visible modal overlays or drawers', async () => {
    const wrapper = mountView()
    try {
      await flushPromises()
      bankStore.save.mockClear()

      // 1. IME 组字态、Ctrl+Shift+S、Ctrl+Alt+S 均不触发保存
      for (const init of [
        { key: 's', ctrlKey: true, isComposing: true, cancelable: true },
        { key: 's', ctrlKey: true, shiftKey: true, cancelable: true },
        { key: 's', ctrlKey: true, altKey: true, cancelable: true },
      ]) {
        const event = new KeyboardEvent('keydown', init)
        window.dispatchEvent(event)
        expect(event.defaultPrevented).toBe(false)
      }

      // 2. 存在可见弹窗/抽屉时阻断 Ctrl+S；隐藏后恢复
      const drawer = document.createElement('div')
      drawer.className = 'el-drawer'
      document.body.appendChild(drawer)
      try {
        const blocked = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true })
        window.dispatchEvent(blocked)
        await flushPromises()
        expect(blocked.defaultPrevented).toBe(false)

        drawer.style.display = 'none'
        const allowed = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true })
        window.dispatchEvent(allowed)
        await flushPromises()
        expect(allowed.defaultPrevented).toBe(true)
      } finally {
        drawer.remove()
      }
    } finally {
      wrapper.unmount()
    }
  })

  it.each([
    ['编辑模式', { params: { id: 'q-edit' }, query: {} }],
    ['复制模式', { params: {}, query: { copy: 'q-copy' } }],
  ])('catches getById failure in %s, shows error and redirects back to questions (P1-6)', async (_label, targetRoute) => {
    route.params = targetRoute.params
    route.query = targetRoute.query
    bankStore.getById.mockRejectedValueOnce(new Error('SQLite 读取异常'))

    const wrapper = mountView()
    try {
      await flushPromises()
      expect(ElMessage.error).toHaveBeenCalledWith('SQLite 读取异常')
      expect(mocks.replace).toHaveBeenCalledWith('/questions')
      expect(mocks.getQuestionDraft).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
    }
  })

  it('ignores getQuestionDraft result when component unmounts before recovery query resolves (P1-6)', async () => {
    let resolveDraft!: (value: unknown) => void
    mocks.getQuestionDraft.mockImplementationOnce(() => new Promise((resolve) => { resolveDraft = resolve }))

    const wrapper = mountView()
    await flushPromises()
    wrapper.unmount()

    resolveDraft({
      payload: {
        type: 'single_choice',
        stem: plainTextRichContent('延迟返回的草稿'),
        options: [],
        answer: plainTextRichContent('A'),
        explanation: plainTextRichContent(''),
        subjectId: 'subject-1',
        chapterId: 'chapter-1',
        tagIds: [],
      },
      autosavedAt: 1,
      stale: false,
    })
    await flushPromises()

    expect(mocks.confirm).not.toHaveBeenCalled()
    expect(mocks.deleteQuestionDraft).not.toHaveBeenCalled()
  })
})

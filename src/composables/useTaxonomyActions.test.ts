import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { Chapter } from '../types/domain'
import { useTaxonomyActions } from './useTaxonomyActions'

const mocks = vi.hoisted(() => ({
  prompt: vi.fn(),
  confirm: vi.fn(),
  alert: vi.fn(),
  success: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
  createUnit: vi.fn(),
  updateUnit: vi.fn(),
  deleteUnit: vi.fn(),
}))

const chapterFixture: Chapter = {
  id: 'chap-1',
  subjectId: 'sub-1',
  name: '函数',
  sortOrder: 1024,
  questionCount: 0,
  lastAccessedAt: null,
  units: [
    { id: 'unit-1', chapterId: 'chap-1', name: '一次函数', sortOrder: 1024, questionCount: 0 },
    { id: 'unit-2', chapterId: 'chap-1', name: '二次函数', sortOrder: 2048, questionCount: 0 },
  ],
}

const appStore = reactive({
  subjects: [
    {
      id: 'sub-1',
      name: '数学',
      sortOrder: 1024,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [chapterFixture],
    },
  ],
  createSubject: vi.fn(),
  updateSubject: vi.fn(),
  deleteSubject: vi.fn(),
  createChapter: vi.fn(),
  updateChapter: vi.fn(),
  deleteChapter: vi.fn(),
  createUnit: mocks.createUnit,
  updateUnit: mocks.updateUnit,
  deleteUnit: mocks.deleteUnit,
})

vi.mock('../stores/app', () => ({
  useAppStore: () => appStore,
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    warning: mocks.warning,
    error: mocks.error,
  },
  ElMessageBox: {
    prompt: mocks.prompt,
    confirm: mocks.confirm,
    alert: mocks.alert,
  },
}))

beforeEach(() => {
  vi.clearAllMocks()
  mocks.createUnit.mockResolvedValue('unit-3')
  mocks.updateUnit.mockResolvedValue(undefined)
  mocks.deleteUnit.mockResolvedValue(undefined)
})

describe('useTaxonomyActions', () => {
  it('blocks duplicate unit names even against filtered chapter snapshots', async () => {
    mocks.prompt.mockResolvedValueOnce({ value: '一次函数' })

    let actions!: ReturnType<typeof useTaxonomyActions>
    const Host = defineComponent({
      setup() {
        actions = useTaxonomyActions()
        return {}
      },
      template: '<div />',
    })
    const wrapper = mount(Host)

    // 传入仅含部分过滤单元的副本，也应依据 appStore.subjects 中的完整章节拦截同名单元
    const filteredChapter: Chapter = {
      ...chapterFixture,
      units: [chapterFixture.units![1]!],
    }
    await expect(actions.promptCreateUnit(filteredChapter)).resolves.toBe(false)
    expect(mocks.warning).toHaveBeenCalledWith('该章节已经存在同名单元')
    expect(mocks.createUnit).not.toHaveBeenCalled()

    // 重命名单元为同章已有单元同样拦截
    mocks.prompt.mockResolvedValueOnce({ value: '二次函数' })
    await expect(actions.promptRenameUnit(filteredChapter, chapterFixture.units![0]!)).resolves.toBe(false)
    expect(mocks.updateUnit).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('guards unit deletion against late confirmation after unmount', async () => {
    let resolveConfirm!: () => void
    mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))

    let actions!: ReturnType<typeof useTaxonomyActions>
    const Host = defineComponent({
      setup() {
        actions = useTaxonomyActions()
        return {}
      },
      template: '<div />',
    })
    const wrapper = mount(Host)

    const deleting = actions.confirmDeleteUnit(chapterFixture.units![0]!)
    await flushPromises()
    wrapper.unmount()
    resolveConfirm()

    await expect(deleting).resolves.toBe(false)
    expect(mocks.deleteUnit).not.toHaveBeenCalled()
  })

  it('allows case-only renames for subjects, chapters, and units while still rejecting true duplicates and no-op edits (R-17)', async () => {
    const englishChapter: Chapter = {
      id: 'chap-case',
      subjectId: 'sub-case',
      name: 'chapter one',
      sortOrder: 1024,
      questionCount: 0,
      lastAccessedAt: null,
      units: [
        { id: 'unit-case-1', chapterId: 'chap-case', name: 'unit alpha', sortOrder: 1024, questionCount: 0 },
        { id: 'unit-case-2', chapterId: 'chap-case', name: 'unit beta', sortOrder: 2048, questionCount: 0 },
      ],
    }
    const englishSubject = {
      id: 'sub-case',
      name: 'python',
      sortOrder: 2048,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [englishChapter],
    }
    const otherSubject = {
      id: 'sub-other',
      name: 'java',
      sortOrder: 3072,
      questionCount: 0,
      createdAt: 1,
      updatedAt: 1,
      chapters: [],
    }
    appStore.subjects.push(englishSubject, otherSubject)
    appStore.updateSubject.mockResolvedValue(undefined)
    appStore.updateChapter.mockResolvedValue(undefined)

    let actions!: ReturnType<typeof useTaxonomyActions>
    const Host = defineComponent({
      setup() {
        actions = useTaxonomyActions()
        return {}
      },
      template: '<div />',
    })
    const wrapper = mount(Host)
    try {
      // 1. 学科仅改大小写：python -> Python，允许提交
      mocks.prompt.mockResolvedValueOnce({ value: 'Python' })
      await expect(actions.promptRenameSubject(englishSubject)).resolves.toBe(true)
      expect(appStore.updateSubject).toHaveBeenCalledWith('sub-case', 'Python')

      // 2. 学科完全未改（含仅首尾空格）：静默跳过不提交
      appStore.updateSubject.mockClear()
      mocks.prompt.mockResolvedValueOnce({ value: '  python  ' })
      await expect(actions.promptRenameSubject(englishSubject)).resolves.toBe(false)
      expect(appStore.updateSubject).not.toHaveBeenCalled()

      // 3. 学科与其他学科大小写不敏感冲突（JAVA vs java）：依然拦截
      mocks.prompt.mockResolvedValueOnce({ value: 'JAVA' })
      await expect(actions.promptRenameSubject(englishSubject)).resolves.toBe(false)
      expect(mocks.warning).toHaveBeenCalledWith('已经存在同名学科，请换一个名称')
      expect(appStore.updateSubject).not.toHaveBeenCalled()

      // 4. 章节仅改大小写：chapter one -> Chapter One，允许提交
      mocks.prompt.mockResolvedValueOnce({ value: 'Chapter One' })
      await expect(actions.promptRenameChapter(englishSubject, englishChapter)).resolves.toBe(true)
      expect(appStore.updateChapter).toHaveBeenCalledWith('chap-case', 'Chapter One')

      // 5. 单元仅改大小写：unit alpha -> Unit Alpha，允许提交；与同章另一单元大小写冲突仍拦截
      mocks.prompt.mockResolvedValueOnce({ value: 'Unit Alpha' })
      await expect(actions.promptRenameUnit(englishChapter, englishChapter.units![0]!)).resolves.toBe(true)
      expect(mocks.updateUnit).toHaveBeenCalledWith('unit-case-1', 'Unit Alpha')

      mocks.updateUnit.mockClear()
      mocks.prompt.mockResolvedValueOnce({ value: 'UNIT BETA' })
      await expect(actions.promptRenameUnit(englishChapter, englishChapter.units![0]!)).resolves.toBe(false)
      expect(mocks.warning).toHaveBeenCalledWith('该章节已经存在同名单元')
      expect(mocks.updateUnit).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
      appStore.subjects.splice(1)
    }
  })
})

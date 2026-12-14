import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { nextTick } from 'vue'
import { backend } from '../services/backend'
import type { BootstrapData, PageResult, Question, QuestionDraft } from '../types/domain'
import { useAppStore } from './app'
import { createQuestionFilters, useQuestionBankStore } from './questionBank'

const refreshedBootstrap: BootstrapData = {
  initialized: true,
  dataRoot: 'C:\\TeacherData',
  subjects: [{
    id: 'subject-1',
    name: '计算机网络',
    sortOrder: 1,
    questionCount: 1,
    chapters: [{
      id: 'chapter-1',
      subjectId: 'subject-1',
      name: '第一章',
      sortOrder: 1,
      questionCount: 1,
    }],
  }],
      tags: [],
      questionTypes: [],
  pendingDraftCount: 0,
  databaseHealthy: true,
  appVersion: '0.1.0',
}

describe('question bank filter isolation', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('replaces every shared filter when entering a page', () => {
    const store = useQuestionBankStore()
    store.filters.keyword = '上一页关键字'
    store.filters.subjectId = 'old-subject'
    store.filters.chapterId = 'old-chapter'
    store.filters.type = 'case_analysis'
    store.filters.tagIds = ['old-tag']
    store.filters.usage = 'never'
    store.filters.deleted = false
    store.filters.page = 9
    store.filters.pageSize = 100
    store.selectedIds = ['old-selection']

    const incomingTags = ['recycle-tag']
    store.initializeFilters({ deleted: true, pageSize: 20, tagIds: incomingTags })
    incomingTags.push('later-mutation')

    expect({ ...store.filters, tagIds: [...store.filters.tagIds] }).toEqual(createQuestionFilters({
      deleted: true,
      pageSize: 20,
      tagIds: ['recycle-tag'],
    }))
    expect(store.selectedIds).toEqual([])
    expect(store.questions).toEqual([])
    expect(store.total).toBe(0)
  })

  it('resets all criteria while retaining only the page deleted mode', () => {
    const store = useQuestionBankStore()
    store.initializeFilters({
      keyword: '待清除',
      subjectId: 'subject',
      chapterId: 'chapter',
      type: 'single_choice',
      tagIds: ['tag'],
      usage: 'unused_this_semester',
      deleted: true,
      page: 4,
      pageSize: 100,
    })

    store.resetFilters()

    expect({ ...store.filters, tagIds: [...store.filters.tagIds] }).toEqual(createQuestionFilters({ deleted: true }))
  })

  it('ignores a previous page response that finishes after the new page query', async () => {
    const store = useQuestionBankStore()
    let finishOldRequest!: (page: PageResult<Question>) => void
    const oldRequest = new Promise<PageResult<Question>>((resolve) => {
      finishOldRequest = resolve
    })
    vi.spyOn(backend, 'listQuestionSummaries')
      .mockImplementationOnce(() => oldRequest)
      .mockResolvedValueOnce({ items: [], total: 2, page: 1, pageSize: 20 })

    const pendingOldLoad = store.load()
    store.initializeFilters({ deleted: true })
    await store.load()
    finishOldRequest({ items: [], total: 99, page: 1, pageSize: 20 })
    await pendingOldLoad

    expect(store.filters.deleted).toBe(true)
    expect(store.total).toBe(2)
    expect(store.loading).toBe(false)
  })

  it('refreshes the question page and taxonomy snapshot after every question mutation', async () => {
    const store = useQuestionBankStore()
    const appStore = useAppStore()
    const savedQuestion = { id: 'question-1' } as Question
    vi.spyOn(backend, 'saveQuestion').mockResolvedValue(savedQuestion)
    vi.spyOn(backend, 'moveQuestionsToRecycle').mockResolvedValue()
    vi.spyOn(backend, 'batchEditQuestions').mockResolvedValue({ updatedCount: 1, questions: [] })
    vi.spyOn(backend, 'restoreQuestions').mockResolvedValue()
    vi.spyOn(backend, 'permanentlyDeleteQuestions').mockResolvedValue()
    const listQuestions = vi.spyOn(backend, 'listQuestionSummaries')
      .mockResolvedValue({ items: [], total: 1, page: 1, pageSize: 20 })
    const initialize = vi.spyOn(backend, 'initialize').mockResolvedValue(refreshedBootstrap)

    await expect(store.save({} as QuestionDraft)).resolves.toBe(savedQuestion)
    await store.moveToRecycle(['question-1'])
    await store.batchEdit({
      questions: [],
      classification: null,
      usageOperation: 'keep',
      tagOperation: { mode: 'keep', tagIds: [] },
    })
    await store.restore(['question-1'])
    await store.permanentlyDelete(['question-1'])

    expect(listQuestions).toHaveBeenCalledTimes(5)
    expect(initialize).toHaveBeenCalledTimes(5)
    expect(appStore.questionCount).toBe(1)
    expect(appStore.subjects[0]?.chapters[0]?.questionCount).toBe(1)
  })

  it('does not turn a successful save into a failure when the count refresh fails', async () => {
    const store = useQuestionBankStore()
    const savedQuestion = { id: 'question-1' } as Question
    vi.spyOn(backend, 'saveQuestion').mockResolvedValue(savedQuestion)
    vi.spyOn(backend, 'listQuestionSummaries')
      .mockResolvedValue({ items: [], total: 1, page: 1, pageSize: 20 })
    vi.spyOn(backend, 'initialize').mockRejectedValue(new Error('temporary failure'))

    await expect(store.save({} as QuestionDraft)).resolves.toBe(savedQuestion)
  })

  it('falls back to the chapter after deleting the selected unit and preserves other filters', async () => {
    const store = useQuestionBankStore()
    const appStore = useAppStore()
    const bootstrap = structuredClone(refreshedBootstrap)
    bootstrap.subjects[0]!.chapters[0]!.units = [{
      id: 'unit-1', chapterId: 'chapter-1', name: '单元', sortOrder: 1, questionCount: 0,
    }]
    const initialize = vi.spyOn(backend, 'initialize').mockResolvedValue(bootstrap)
    const list = vi.spyOn(backend, 'listQuestionSummaries')
      .mockResolvedValue({ items: [], total: 1, page: 1, pageSize: 20 })
    await appStore.initialize()
    const savedPreset = {
      subjectId: 'subject-1', chapterId: 'chapter-1', unitId: 'unit-1',
      keyword: '关键字', tagIds: ['tag-1'], tagMatchMode: 'any' as const, page: 3,
    }
    expect(store.initializeFilters(savedPreset)).toBe(false)

    // Renaming and a failed refresh must preserve the selected unit.
    initialize.mockResolvedValueOnce(structuredClone(bootstrap))
    await appStore.refreshTaxonomy()
    expect(store.filters.unitId).toBe('unit-1')
    initialize.mockRejectedValueOnce(new Error('temporary failure'))
    await appStore.refreshTaxonomy()
    expect(store.filters.unitId).toBe('unit-1')
    expect(list).not.toHaveBeenCalled()

    vi.spyOn(backend, 'deleteUnit').mockResolvedValue()
    initialize.mockResolvedValueOnce(structuredClone(refreshedBootstrap))
    await appStore.deleteUnit('unit-1')
    await nextTick()
    expect(store.filters).toMatchObject({
      subjectId: 'subject-1', chapterId: 'chapter-1', unitId: undefined,
      unassignedUnit: false, keyword: '关键字', tagIds: ['tag-1'], tagMatchMode: 'any', page: 1,
    })
    expect(list).toHaveBeenCalledWith(expect.objectContaining({ chapterId: 'chapter-1', unitId: undefined }))
    expect(store.total).toBe(1)

    // A saved preset still contains the old ID after the unit has been removed.
    store.resetFilters()
    expect(store.initializeFilters(savedPreset)).toBe(true)
    await store.load()
    expect(list).toHaveBeenLastCalledWith(expect.objectContaining({
      subjectId: 'subject-1', chapterId: 'chapter-1', unitId: undefined, page: 1,
      keyword: '关键字', tagIds: ['tag-1'], tagMatchMode: 'any', unassignedUnit: false,
    }))
    expect(store.total).toBe(1)
    expect(savedPreset.unitId).toBe('unit-1')
  })

  it('preserves mutation errors and does not refresh after a failed write', async () => {
    const store = useQuestionBankStore()
    const failure = new Error('write failed')
    vi.spyOn(backend, 'saveQuestion').mockRejectedValue(failure)
    const listQuestions = vi.spyOn(backend, 'listQuestionSummaries')
    const initialize = vi.spyOn(backend, 'initialize')

    await expect(store.save({} as QuestionDraft)).rejects.toBe(failure)

    expect(listQuestions).not.toHaveBeenCalled()
    expect(initialize).not.toHaveBeenCalled()
  })

  it('clears dangling subject/chapter/unit filters after deleting the last empty subject (P0-5)', async () => {
    const store = useQuestionBankStore()
    const appStore = useAppStore()
    const withUnit = structuredClone(refreshedBootstrap)
    withUnit.subjects[0]!.chapters[0]!.units = [{
      id: 'unit-1', chapterId: 'chapter-1', name: '第一单元', sortOrder: 1, questionCount: 0,
    }]
    const emptyLibrary: BootstrapData = {
      ...structuredClone(refreshedBootstrap),
      initialized: false,
      subjects: [],
    }
    const initialize = vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce(withUnit)
      .mockResolvedValueOnce(emptyLibrary)
    vi.spyOn(backend, 'deleteSubject').mockResolvedValueOnce()
    const list = vi.spyOn(backend, 'listQuestionSummaries')
      .mockResolvedValue({ items: [], total: 0, page: 1, pageSize: 100 })

    await appStore.initialize()
    store.initializeFilters({
      subjectId: 'subject-1',
      chapterId: 'chapter-1',
      unitId: 'unit-1',
      unassignedUnit: true,
      page: 2,
    })

    await appStore.deleteSubject('subject-1')
    await nextTick()

    expect(appStore.initialized).toBe(false)
    expect(appStore.bootstrapped).toBe(true)
    expect(store.filters.subjectId).toBeUndefined()
    expect(store.filters.chapterId).toBeUndefined()
    expect(store.filters.unitId).toBeUndefined()
    expect(store.filters.unassignedUnit).toBe(false)
    expect(store.filters.page).toBe(1)
    expect(initialize).toHaveBeenCalledTimes(2)
    expect(list).toHaveBeenCalledWith(expect.objectContaining({
      subjectId: undefined,
      chapterId: undefined,
      unitId: undefined,
      unassignedUnit: false,
      page: 1,
    }))
  })
})

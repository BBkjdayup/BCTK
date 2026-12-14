import { defineStore } from 'pinia'
import { computed, reactive, ref, watch } from 'vue'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from './app'
import type {
  Question,
  QuestionSummary,
  QuestionBatchEditRequest,
  QuestionDraft,
  QuestionFilters,
} from '../types/domain'

export function createQuestionFilters(overrides: Partial<QuestionFilters> = {}): QuestionFilters {
  const { tagIds = [], tagMatchMode = 'all', ...filterOverrides } = overrides
  return {
    keyword: '',
    subjectId: undefined,
    chapterId: undefined,
    unitId: undefined,
    unassignedUnit: false,
    type: undefined,
    usage: 'all',
    deleted: false,
    page: 1,
    pageSize: 100,
    ...filterOverrides,
    tagIds: [...tagIds],
    tagMatchMode,
  }
}

function filterSignature(filters: QuestionFilters) {
  return JSON.stringify([
    filters.keyword,
    filters.subjectId ?? null,
    filters.chapterId ?? null,
    filters.unitId ?? null,
    filters.unassignedUnit ?? false,
    filters.type ?? null,
    filters.tagIds,
    filters.tagMatchMode,
    filters.usage,
    filters.deleted,
    filters.page,
    filters.pageSize,
  ])
}

export const useQuestionBankStore = defineStore('questionBank', () => {
  const appStore = useAppStore()
  const filters = reactive<QuestionFilters>(createQuestionFilters())
  const questions = ref<QuestionSummary[]>([])
  const total = ref(0)
  const loading = ref(false)
  const selectedIds = ref<string[]>([])
  const previewQuestion = ref<Question | null>(null)
  const error = ref<string | null>(null)
  let loadSequence = 0

  const hasSelection = computed(() => selectedIds.value.length > 0)

  // 清理已删除的科目、章节、单元、标签或题型筛选，避免题库页或组卷页停留在无效的不可见筛选状态。
  function clearMissingTaxonomyFilters(forceTagCheck = false, forceTypeCheck = false) {
    if (!appStore.bootstrapped || !appStore.databaseHealthy) return false
    let changed = false
    if (filters.subjectId) {
      const subject = appStore.subjects.find((item) => item.id === filters.subjectId)
      if (!subject) {
        filters.subjectId = undefined
        filters.chapterId = undefined
        filters.unitId = undefined
        filters.unassignedUnit = false
        changed = true
      } else if (filters.chapterId) {
        const chapter = subject.chapters.find((item) => item.id === filters.chapterId)
        if (!chapter) {
          filters.chapterId = undefined
          filters.unitId = undefined
          filters.unassignedUnit = false
          changed = true
        } else if (filters.unitId && !chapter.units?.some((unit) => unit.id === filters.unitId)) {
          filters.unitId = undefined
          filters.unassignedUnit = false
          changed = true
        }
      } else if (filters.unitId) {
        filters.unitId = undefined
        filters.unassignedUnit = false
        changed = true
      }
    } else if (filters.chapterId || filters.unitId) {
      const chapter = filters.chapterId
        ? appStore.subjects.flatMap((subject) => subject.chapters).find((item) => item.id === filters.chapterId)
        : undefined
      if (filters.chapterId && !chapter) {
        filters.chapterId = undefined
        filters.unitId = undefined
        filters.unassignedUnit = false
        changed = true
      } else if (filters.unitId && (!chapter || !chapter.units?.some((unit) => unit.id === filters.unitId))) {
        filters.unitId = undefined
        filters.unassignedUnit = false
        changed = true
      }
    }
    if (filters.tagIds.length && (forceTagCheck || appStore.tags.length > 0)) {
      const validTagIds = new Set(appStore.tags.map((tag) => tag.id))
      const nextTags = filters.tagIds.filter((id) => validTagIds.has(id))
      if (nextTags.length !== filters.tagIds.length) {
        filters.tagIds = nextTags
        changed = true
      }
    }
    if (filters.type && (forceTypeCheck || appStore.questionTypes.length > 0)) {
      const validTypes = new Set(appStore.questionTypes.map((item) => item.code))
      if (!validTypes.has(filters.type)) {
        filters.type = undefined
        changed = true
      }
    }
    if (changed) filters.page = 1
    return changed
  }

  watch(
    () => [appStore.subjects, appStore.tags, appStore.questionTypes] as const,
    (_next, prev) => {
      const tagsRemoved = Boolean(prev && prev[1].length > 0)
      const typesRemoved = Boolean(prev && prev[2].length > 0)
      if (clearMissingTaxonomyFilters(tagsRemoved, typesRemoved)) void load()
    },
  )

  async function load() {
    const requestSequence = ++loadSequence
    const requestedFilters = { ...filters, tagIds: [...filters.tagIds] }
    const requestedSignature = filterSignature(requestedFilters)
    loading.value = true
    error.value = null
    try {
      const page = await backend.listQuestionSummaries(requestedFilters)
      if (requestSequence !== loadSequence || requestedSignature !== filterSignature(filters)) return
      const lastValidPage = Math.max(1, Math.ceil(page.total / Math.max(1, requestedFilters.pageSize)))
      if (requestedFilters.page > lastValidPage && page.total > 0) {
        filters.page = lastValidPage
        selectedIds.value = []
        await load()
        return
      }
      questions.value = page.items
      total.value = page.total
      selectedIds.value = selectedIds.value.filter((id) => page.items.some((item) => item.id === id))
    } catch (reason) {
      if (requestSequence !== loadSequence || requestedSignature !== filterSignature(filters)) return
      error.value = errorMessage(reason, '题目加载失败')
    } finally {
      if (requestSequence === loadSequence) loading.value = false
    }
  }

  async function getById(id: string) {
    return backend.getQuestion(id)
  }

  async function refreshAfterQuestionMutation() {
    await Promise.all([load(), appStore.refreshTaxonomy()])
  }

  async function save(draft: QuestionDraft) {
    const saved = await backend.saveQuestion(draft)
    await refreshAfterQuestionMutation()
    return saved
  }

  async function moveToRecycle(ids: string[]) {
    await backend.moveQuestionsToRecycle(ids)
    selectedIds.value = []
    previewQuestion.value = null
    await refreshAfterQuestionMutation()
  }

  async function batchEdit(request: QuestionBatchEditRequest) {
    const result = await backend.batchEditQuestions(request)
    selectedIds.value = []
    previewQuestion.value = null
    await refreshAfterQuestionMutation()
    return result
  }

  async function restore(ids: string[]) {
    await backend.restoreQuestions(ids)
    selectedIds.value = []
    await refreshAfterQuestionMutation()
  }

  async function permanentlyDelete(ids: string[]) {
    await backend.permanentlyDeleteQuestions(ids)
    selectedIds.value = []
    await refreshAfterQuestionMutation()
  }

  function initializeFilters(overrides: Partial<QuestionFilters> = {}) {
    loadSequence += 1
    Object.assign(filters, createQuestionFilters(overrides))
    questions.value = []
    total.value = 0
    loading.value = false
    selectedIds.value = []
    previewQuestion.value = null
    error.value = null
    return clearMissingTaxonomyFilters()
  }

  function resetFilters() {
    initializeFilters({ deleted: filters.deleted })
  }

  return {
    filters,
    questions,
    total,
    loading,
    selectedIds,
    previewQuestion,
    error,
    hasSelection,
    load,
    getById,
    save,
    batchEdit,
    moveToRecycle,
    restore,
    permanentlyDelete,
    initializeFilters,
    resetFilters,
  }
})

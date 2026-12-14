import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { backend } from '../services/backend'
import type { AppUpdateInfo } from '../services/appUpdater'
import { errorMessage } from '../services/errors'
import { effectiveQuestionTypes } from '../utils/questionTypes'
import { configurePaperQuestionTypeOrder } from './paper'
import type {
  BootstrapData,
  QuestionTypeDefinition,
  RecoveryCapabilities,
  SaveQuestionTypeRequest,
  Subject,
  Tag,
  TaxonomyOrderItem,
} from '../types/domain'

function defaultRecoveryCapabilities(): RecoveryCapabilities {
  return {
    canRetry: true,
    canOpenDataDir: true,
    canRescueRestore: true,
  }
}

export const useAppStore = defineStore('app', () => {
  const loading = ref(true)
  // 标记应用是否已成功应用过至少一次启动/刷新快照，即便清空最后一个学科也不回退为未加载态。
  const bootstrapped = ref(false)
  const initialized = ref(false)
  const databaseHealthy = ref(true)
  const dataRoot = ref('')
  const appVersion = ref(__APP_VERSION__)
  const pendingDraftCount = ref(0)
  const subjects = ref<Subject[]>([])
  const tags = ref<Tag[]>([])
  const questionTypes = ref<QuestionTypeDefinition[]>([])
  const error = ref<string | null>(null)
  const databaseErrorCode = ref<string | null>(null)
  const databaseErrorSummary = ref<string | null>(null)
  const startupLogPath = ref<string | null>(null)
  const recoveryCapabilities = ref<RecoveryCapabilities>(defaultRecoveryCapabilities())
  const availableUpdate = ref<AppUpdateInfo | null>(null)
  const checkingUpdate = ref(false)
  // 局部化重连加载标志：已进入主界面后点击重新加载仅置 retrying，不置全局 loading 以免卸载已挂载视图
  const retrying = ref(false)
  const diagnosticDialogOpen = ref(false)
  let bootstrapRequestSequence = 0
  let retryingDatabase = false

  const questionCount = computed(() => subjects.value.reduce((sum, subject) => sum + subject.questionCount, 0))

  function setAvailableUpdate(update: AppUpdateInfo | null) {
    availableUpdate.value = update
  }

  function openDiagnosticDialog() {
    diagnosticDialogOpen.value = true
  }

  function closeDiagnosticDialog() {
    diagnosticDialogOpen.value = false
  }

  function applyBootstrap(bootstrap: BootstrapData) {
    bootstrapped.value = true
    initialized.value = bootstrap.initialized
    databaseHealthy.value = bootstrap.databaseHealthy
    recoveryCapabilities.value = bootstrap.recoveryCapabilities
      ? { ...bootstrap.recoveryCapabilities }
      : defaultRecoveryCapabilities()
    if (bootstrap.databaseHealthy) {
      error.value = null
      databaseErrorCode.value = null
      databaseErrorSummary.value = null
      startupLogPath.value = null
      diagnosticDialogOpen.value = false
    } else {
      error.value = bootstrap.databaseError ?? null
      databaseErrorCode.value = bootstrap.databaseErrorCode ?? null
      databaseErrorSummary.value = bootstrap.databaseErrorSummary ?? null
      startupLogPath.value = bootstrap.startupLogPath ?? null
    }
    dataRoot.value = bootstrap.dataRoot
    appVersion.value = bootstrap.appVersion
    pendingDraftCount.value = bootstrap.pendingDraftCount
    subjects.value = bootstrap.subjects
    tags.value = bootstrap.tags
    questionTypes.value = bootstrap.questionTypes
    // 启动或题型变更刷新后立即同步试卷题型排序，避免冷启动未挂载组卷页时写乱题序。
    configurePaperQuestionTypeOrder(effectiveQuestionTypes(bootstrap.questionTypes).map((definition) => definition.code))
  }

  async function refreshAfterMutation() {
    const requestSequence = ++bootstrapRequestSequence
    const bootstrap = await backend.initialize()
    if (requestSequence !== bootstrapRequestSequence) return
    applyBootstrap(bootstrap)
  }

  async function refreshTaxonomy() {
    const requestSequence = ++bootstrapRequestSequence
    try {
      const bootstrap = await backend.initialize()
      if (requestSequence !== bootstrapRequestSequence) return false
      applyBootstrap(bootstrap)
      return true
    } catch {
      return false
    } finally {
      if (requestSequence === bootstrapRequestSequence) loading.value = false
    }
  }

  async function initialize() {
    const requestSequence = ++bootstrapRequestSequence
    loading.value = true
    error.value = null
    try {
      const bootstrap: BootstrapData = await backend.initialize()
      if (requestSequence !== bootstrapRequestSequence) return
      applyBootstrap(bootstrap)
    } catch (reason) {
      if (requestSequence !== bootstrapRequestSequence) return
      databaseHealthy.value = false
      error.value = errorMessage(reason, '本地数据库加载失败')
      databaseErrorCode.value = 'STARTUP_FAILED'
      databaseErrorSummary.value = '本地题库暂时无法打开，原数据已受保护不会丢失；请先检查软件更新或重新加载。'
      startupLogPath.value = null
      recoveryCapabilities.value = { canRetry: true, canOpenDataDir: false, canRescueRestore: false }
    } finally {
      if (requestSequence === bootstrapRequestSequence) loading.value = false
    }
  }

  async function createInitialSubject(name: string) {
    await backend.createInitialSubject(name)
    await refreshAfterMutation()
  }

  async function retryDatabase() {
    if (retryingDatabase) return
    retryingDatabase = true
    retrying.value = true
    const requestSequence = ++bootstrapRequestSequence
    if (!bootstrapped.value) {
      loading.value = true
    }
    error.value = null
    let retryError: unknown = null
    try {
      await backend.retryDatabaseInitialize()
    } catch (reason) {
      retryError = reason
    }
    try {
      // 无论重试成功还是失败，均刷新一次启动快照以同步后端最新的错误分类、白话摘要与恢复能力。
      const bootstrap: BootstrapData = await backend.initialize()
      if (requestSequence !== bootstrapRequestSequence) return
      applyBootstrap(bootstrap)
      if (retryError && !bootstrap.databaseHealthy && !error.value) {
        error.value = errorMessage(retryError, '本地数据库重新加载失败')
      }
    } catch (refreshReason) {
      if (requestSequence !== bootstrapRequestSequence) return
      databaseHealthy.value = false
      error.value = errorMessage(retryError ?? refreshReason, '本地数据库重新加载失败')
      databaseErrorCode.value = 'STARTUP_FAILED'
      databaseErrorSummary.value = '本地题库重新加载失败，原数据已受保护不会丢失；请先检查软件更新或查看诊断日志。'
      startupLogPath.value = null
      recoveryCapabilities.value = { canRetry: true, canOpenDataDir: false, canRescueRestore: false }
    } finally {
      retryingDatabase = false
      retrying.value = false
      if (requestSequence === bootstrapRequestSequence) loading.value = false
    }
  }

  async function createSubject(name: string) {
    const id = await backend.createSubject(name)
    await refreshAfterMutation()
    return id
  }

  async function updateSubject(id: string, name: string) {
    await backend.updateSubject(id, name)
    await refreshAfterMutation()
  }

  async function deleteSubject(id: string) {
    await backend.deleteSubject(id)
    await refreshAfterMutation()
  }

  async function createChapter(subjectId: string, name: string) {
    const id = await backend.createChapter(subjectId, name)
    await refreshAfterMutation()
    return id
  }

  async function updateChapter(id: string, name: string) {
    await backend.updateChapter(id, name)
    await refreshAfterMutation()
  }

  async function deleteChapter(id: string) {
    await backend.deleteChapter(id)
    await refreshAfterMutation()
  }

  async function createUnit(chapterId: string, name: string) {
    const id = await backend.createUnit(chapterId, name)
    await refreshAfterMutation()
    return id
  }

  async function updateUnit(id: string, name: string) {
    await backend.updateUnit(id, name)
    await refreshAfterMutation()
  }

  async function deleteUnit(id: string) {
    await backend.deleteUnit(id)
    await refreshAfterMutation()
  }

  async function createTag(name: string) {
    const id = await backend.createTag(name)
    await refreshAfterMutation()
    return id
  }

  async function updateTag(id: string, name: string) {
    await backend.updateTag(id, name)
    await refreshAfterMutation()
  }

  async function deleteTag(id: string) {
    await backend.deleteTag(id)
    await refreshAfterMutation()
  }

  async function saveSubjectOrder(items: TaxonomyOrderItem[]) {
    await backend.saveSubjectOrder(items)
    await refreshAfterMutation()
  }

  async function saveChapterOrder(subjectId: string, items: TaxonomyOrderItem[]) {
    await backend.saveChapterOrder(subjectId, items)
    await refreshAfterMutation()
  }
  async function saveUnitOrder(chapterId: string, items: TaxonomyOrderItem[]) {
    await backend.saveUnitOrder(chapterId, items)
    await refreshAfterMutation()
  }

  async function saveQuestionType(request: SaveQuestionTypeRequest) {
    const saved = await backend.saveQuestionType(request)
    await refreshAfterMutation()
    return saved
  }

  async function deleteQuestionType(code: string) {
    await backend.deleteQuestionType(code)
    await refreshAfterMutation()
  }

  async function saveQuestionTypeOrder(items: TaxonomyOrderItem[]) {
    await backend.saveQuestionTypeOrder(items)
    await refreshAfterMutation()
  }

  return {
    loading,
    bootstrapped,
    initialized,
    databaseHealthy,
    dataRoot,
    appVersion,
    pendingDraftCount,
    subjects,
    tags,
    questionTypes,
    error,
    databaseErrorCode,
    databaseErrorSummary,
    startupLogPath,
    recoveryCapabilities,
    availableUpdate,
    checkingUpdate,
    retrying,
    diagnosticDialogOpen,
    questionCount,
    setAvailableUpdate,
    openDiagnosticDialog,
    closeDiagnosticDialog,
    initialize,
    refreshTaxonomy,
    retryDatabase,
    createInitialSubject,
    createSubject,
    updateSubject,
    deleteSubject,
    createChapter,
    updateChapter,
    deleteChapter,
    createUnit,
    updateUnit,
    deleteUnit,
    saveUnitOrder,
    createTag,
    updateTag,
    deleteTag,
    saveSubjectOrder,
    saveChapterOrder,
    saveQuestionType,
    deleteQuestionType,
    saveQuestionTypeOrder,
  }
})

import { ref, watch, type ComputedRef, type Ref } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { ElMessage, ElMessageBox } from 'element-plus'
import { backend } from '../services/backend'
import { registerCloseGuard } from '../services/closeProtection'
import { errorMessage } from '../services/errors'
import type { useAppStore } from '../stores/app'
import type {
  DocxAnalysis,
  DocxFormulaOccurrence,
  DocxImageOccurrence,
  DocxTableOccurrence,
  WordImportDraftItem,
  WordImportDraftPayload,
  WordImportDraftRecord,
} from '../types/domain'
import { withTimeout } from '../utils/boundedBatch'
import {
  DOCUMENT_ENTRY_PARSER_VERSION,
  DOCUMENT_ENTRY_SOURCE_FILE_NAME,
} from '../utils/documentTemplateRecognition'
import { pendingWordImportItems } from '../utils/wordImportBatch'
import { buildWordImportReviewSnapshot } from '../utils/wordImportCommit'
import {
  expectedWordImportReviewParserVersion,
  isDocumentEntryReviewDraft,
} from '../utils/wordImportReviewAvailability'
import {
  CHOICE_ANSWER_REVIEW_VERSION,
  CURRENT_EXCEL_IMPORT_PARSER_VERSION,
  CURRENT_WORD_IMPORT_PARSER_VERSION,
  IMPORT_DRAFT_TIMEOUT_MS,
  MAX_WORD_IMPORT_ITEMS,
  type ImportItem,
  type SelectedImportFile,
} from '../utils/wordImportReviewHelpers'

export interface UseWordImportDraftOptions {
  appStore: ReturnType<typeof useAppStore>
  desktopAvailable: boolean
  isDocumentEntryReview: ComputedRef<boolean>
  reviewPersistenceAvailable: ComputedRef<boolean>
  step: Ref<number>
  selectedFile: Ref<SelectedImportFile | null>
  items: Ref<ImportItem[]>
  activeItemId: Ref<string | null>
  saving: Ref<boolean>
  templateCreating: Ref<boolean>
  preparingReview: Ref<boolean>
  recognitionTaskId: Ref<string | null>
  importSessionId: Ref<string | null>
  parserVersion: Ref<string>
  sourceRecognizedItemCount: Ref<number>
  omittedItemCount: Ref<number>
  importLimitNotice: Ref<string>
  pendingImageOccurrences: Ref<DocxImageOccurrence[]>
  pendingFormulaOccurrences: Ref<DocxFormulaOccurrence[]>
  pendingTableOccurrences: Ref<DocxTableOccurrence[]>
  analysis: Ref<DocxAnalysis | null>
  progress: Ref<number>
  parseLogs: Ref<string[]>
  sessionTotalCount: Ref<number>
  result: Ref<{ success: number; failed: number; skipped: number }>
  failedImportItemIds: Set<string>
  isComponentActive: () => boolean
  explainDesktopRequirement: () => void
  clearRecognitionError: () => void
  initializeBatchClassification: () => void
  refreshItemStatus: (item: ImportItem) => boolean
  preparePostRecognitionDialogs: () => void
  invalidateDuplicateScans: (message?: string) => void
  clearDuplicateActionRules: () => void
  startReviewDuplicateScan: () => void
  fromWordImportDraftItem: (entry: WordImportDraftItem) => ImportItem
  buildWordImportDraftPayload: () => WordImportDraftPayload
}

/**
 * 封装批量导入草稿的持久化、恢复确认、离页守卫与关闭窗口保护：
 * - 串行化自动保存与删除操作，避免超时的旧写覆盖新草稿；
 * - 识别旧版 Word/Excel/文档录入草稿并提示核对或删除；
 * - 统一处理浏览器 `beforeunload`、桌面关闭拦截与 Vue Router 离页拦截。
 */
export function useWordImportDraft(options: UseWordImportDraftOptions) {
  const {
    appStore,
    desktopAvailable,
    isDocumentEntryReview,
    reviewPersistenceAvailable,
    step,
    selectedFile,
    items,
    activeItemId,
    saving,
    templateCreating,
    preparingReview,
    recognitionTaskId,
    importSessionId,
    parserVersion,
    sourceRecognizedItemCount,
    omittedItemCount,
    importLimitNotice,
    pendingImageOccurrences,
    pendingFormulaOccurrences,
    pendingTableOccurrences,
    analysis,
    progress,
    parseLogs,
    sessionTotalCount,
    result,
    failedImportItemIds,
    isComponentActive,
    explainDesktopRequirement,
    clearRecognitionError,
    initializeBatchClassification,
    refreshItemStatus,
    preparePostRecognitionDialogs,
    invalidateDuplicateScans,
    clearDuplicateActionRules,
    startReviewDuplicateScan,
    fromWordImportDraftItem,
    buildWordImportDraftPayload,
  } = options

  const draftDirty = ref(false)
  const draftAutosaving = ref(false)
  const lastDraftAutosavedAt = ref<number | null>(null)
  const hasPersistedDraft = ref(false)
  const draftReady = ref(false)
  const recoveryChecking = ref(true)
  const draftReadBlocked = ref(false)
  const draftReadError = ref('')
  const staleDraftCleanupError = ref('')

  let autosaveTimer: ReturnType<typeof setInterval> | undefined
  let unlistenCloseRequested: UnlistenFn | undefined
  let lastSavedReviewSnapshot: string | null = null
  let draftSaveTask: Promise<void> | null = null
  let draftDeleteTask: Promise<void> | null = null
  let draftRecoveryRequest = 0
  let closePromptOpen = false

  function reviewSnapshot() {
    return buildWordImportReviewSnapshot({
      selectedFile: selectedFile.value,
      sourceRecognizedItemCount: sourceRecognizedItemCount.value,
      omittedItemCount: omittedItemCount.value,
      activeItemId: activeItemId.value,
      items: items.value,
    })
  }

  function updatePendingDraftCount(delta: number) {
    appStore.pendingDraftCount = Math.max(0, appStore.pendingDraftCount + delta)
  }

  function clearLastSavedSnapshot() {
    lastSavedReviewSnapshot = null
  }

  async function autosaveWordImportDraft(showFailure = true, force = false) {
    if (draftDeleteTask) return false
    if (!draftReady.value || step.value !== 2 || !selectedFile.value) return true
    if (saving.value && !force) return false
    try {
      if (!draftSaveTask) {
        if (!draftDirty.value && !force) return true
        draftAutosaving.value = true
        // 即使调用方超时，仍保持实际写库任务串行完成，防止并发写入或提前删除导致旧数据覆写。
        draftSaveTask = (async () => {
          do {
            const snapshot = reviewSnapshot()
            if (!force && snapshot === lastSavedReviewSnapshot) {
              draftDirty.value = false
              return
            }
            const saved = await backend.saveWordImportDraft(buildWordImportDraftPayload())
            if (!hasPersistedDraft.value) updatePendingDraftCount(1)
            hasPersistedDraft.value = true
            lastDraftAutosavedAt.value = saved.autosavedAt
            lastSavedReviewSnapshot = snapshot
            draftDirty.value = snapshot !== reviewSnapshot()
            force = false
          } while (draftDirty.value)
        })().catch((reason) => {
          draftDirty.value = true
          throw reason
        }).finally(() => {
          draftSaveTask = null
          draftAutosaving.value = false
        })
      }
      await withTimeout(
        draftSaveTask,
        IMPORT_DRAFT_TIMEOUT_MS,
        '批量导入草稿保存超时，仍在等待本地写入。请留在本页，完成后再离开。',
      )
      return !draftDirty.value
    } catch (reason) {
      if (showFailure) {
        ElMessage.error(errorMessage(reason, '批量导入草稿保存失败，请检查本地数据库。'))
      }
      return false
    }
  }

  async function saveDraftManually() {
    if (!reviewPersistenceAvailable.value) {
      explainDesktopRequirement()
      return
    }
    if (await autosaveWordImportDraft(true, true)) {
      ElMessage.success(
        !desktopAvailable && isDocumentEntryReview.value
          ? '审查草稿已保存到当前浏览器演示数据。'
          : '批量导入审查草稿已保存到本地数据库。',
      )
    }
  }

  async function deletePersistedWordImportDraft() {
    if (draftSaveTask) {
      await withTimeout(draftSaveTask, IMPORT_DRAFT_TIMEOUT_MS, '草稿仍在写入，暂时不能删除。')
    }
    if (!draftDeleteTask) {
      draftAutosaving.value = true
      draftDeleteTask = backend.deleteWordImportDraft().then(() => {
        if (hasPersistedDraft.value) updatePendingDraftCount(-1)
        hasPersistedDraft.value = false
        lastDraftAutosavedAt.value = null
        lastSavedReviewSnapshot = null
        staleDraftCleanupError.value = ''
      }).finally(() => {
        draftDeleteTask = null
        draftAutosaving.value = false
      })
    }
    await withTimeout(
      draftDeleteTask,
      IMPORT_DRAFT_TIMEOUT_MS,
      '批量导入草稿清理超时，请稍后重试。',
    )
    importSessionId.value = null
    pendingImageOccurrences.value = []
    pendingFormulaOccurrences.value = []
    pendingTableOccurrences.value = []
    parserVersion.value = CURRENT_WORD_IMPORT_PARSER_VERSION
  }

  function restoreWordImportDraft(saved: WordImportDraftRecord, reviewChoiceAnswers = false) {
    invalidateDuplicateScans()
    draftReady.value = false
    sourceRecognizedItemCount.value = saved.payload.sourceItemCount ?? saved.payload.items.length
    omittedItemCount.value = saved.payload.omittedItemCount ?? 0
    importLimitNotice.value = omittedItemCount.value > 0
      ? `原文档共识别到 ${sourceRecognizedItemCount.value} 个题目；此前受单次 ${MAX_WORD_IMPORT_ITEMS} 项安全上限影响，有 ${omittedItemCount.value} 项未载入。请拆分原文档后再次导入剩余内容。`
      : ''
    selectedFile.value = {
      name: saved.payload.sourceFileName,
      size: saved.payload.sourceFileSize,
      kind: saved.payload.sourceFileName.toLocaleLowerCase('zh-CN').endsWith('.xlsx') ? 'xlsx' : 'docx',
    }
    importSessionId.value = saved.payload.importSessionId ?? null
    parserVersion.value = saved.payload.parserVersion
    pendingImageOccurrences.value = []
    pendingFormulaOccurrences.value = []
    pendingTableOccurrences.value = []
    analysis.value = null
    clearRecognitionError()
    progress.value = 100
    parseLogs.value = []
    clearDuplicateActionRules()
    items.value = saved.payload.items.map(fromWordImportDraftItem)
    if (reviewChoiceAnswers) {
      for (const item of items.value) item.answerReviewRequired = true
    }
    sessionTotalCount.value = Math.max(
      items.value.length,
      (saved.payload.sourceItemCount ?? items.value.length) - (saved.payload.omittedItemCount ?? 0),
    )
    result.value = { success: 0, failed: 0, skipped: 0 }
    failedImportItemIds.clear()
    initializeBatchClassification()
    activeItemId.value = items.value.some((item) => item.id === saved.payload.activeItemId)
      ? saved.payload.activeItemId ?? null
      : items.value[0]?.id ?? null
    items.value.forEach(refreshItemStatus)
    step.value = 2
    draftReady.value = true
    draftDirty.value = true
    lastSavedReviewSnapshot = null

    if (items.value.some((item) => item.detectedUnknownTypeName || item.pendingTagNames?.length || item.legacyTagText)) {
      preparePostRecognitionDialogs()
      return
    }
    startReviewDuplicateScan()
  }

  async function offerWordImportDraftRecovery() {
    draftRecoveryRequest += 1
    const request = draftRecoveryRequest
    recoveryChecking.value = true
    draftReadBlocked.value = false
    draftReadError.value = ''
    try {
      const saved = await backend.getWordImportDraft()
      if (!isComponentActive() || request !== draftRecoveryRequest || !saved) return

      hasPersistedDraft.value = true
      lastDraftAutosavedAt.value = saved.autosavedAt
      const documentEntryDraft = isDocumentEntryReviewDraft(
        saved.payload.sourceFileName,
        DOCUMENT_ENTRY_SOURCE_FILE_NAME,
        saved.payload.parserVersion,
        saved.payload.importSessionId,
      )
      const excelDraft = saved.payload.sourceFileName.toLocaleLowerCase('zh-CN').endsWith('.xlsx')
      const expectedParserVersion = excelDraft
        ? CURRENT_EXCEL_IMPORT_PARSER_VERSION
        : expectedWordImportReviewParserVersion(
            documentEntryDraft,
            CURRENT_WORD_IMPORT_PARSER_VERSION,
            DOCUMENT_ENTRY_PARSER_VERSION,
          )
      if (
        isDocumentEntryReview.value
        && documentEntryDraft
        && saved.payload.parserVersion === expectedParserVersion
      ) {
        restoreWordImportDraft(saved)
        return
      }
      const reviewInitialized = !documentEntryDraft && saved.payload.choiceAnswerReviewVersion === CHOICE_ANSWER_REVIEW_VERSION
      if (saved.payload.parserVersion !== expectedParserVersion && !reviewInitialized) {
        try {
          await ElMessageBox.confirm(
            excelDraft
              ? '旧版 Excel 草稿可能含有错位的答案、未保留的重复列、选项或标签。可以重新选择原文件，也可以恢复已有编辑，逐题对照原表核对选项、答案和标签。'
              : documentEntryDraft
                ? '发现由旧版文档识别规则生成的录入草稿。当前版本已改进题型自动判断；建议返回文档编辑页重新识别。若你已手工校对，也可以继续恢复旧草稿。'
                : `发现“${saved.payload.sourceFileName}”由旧版识别器生成的导入草稿。建议删除旧草稿后重新选择原文件；也可以恢复已有编辑，逐题对照原文核对题号、选项和完整答案。`,
            documentEntryDraft ? '旧版文档录入草稿' : '旧版批量导入草稿',
            {
              type: 'warning',
              confirmButtonText: documentEntryDraft ? '删除旧草稿' : '删除并重新选择',
              cancelButtonText: excelDraft ? '恢复草稿并核对' : '仍恢复旧草稿',
              showClose: false,
              closeOnClickModal: false,
              closeOnPressEscape: false,
              closeOnHashChange: false,
            },
          )
        } catch {
          if (isComponentActive() && request === draftRecoveryRequest) restoreWordImportDraft(saved, !documentEntryDraft)
          return
        }
        if (!isComponentActive() || request !== draftRecoveryRequest) return
        try {
          await deletePersistedWordImportDraft()
          ElMessage.success(documentEntryDraft
            ? '旧版草稿已删除，请返回文档式批量录入重新识别。'
            : '旧版草稿已删除，请重新选择原文件。')
          return
        } catch (reason) {
          if (!isComponentActive() || request !== draftRecoveryRequest) return
          ElMessage.error(errorMessage(reason, '旧版草稿删除失败。为避免覆盖数据，已恢复这份草稿。'))
          restoreWordImportDraft(saved, !documentEntryDraft)
          return
        }
      }
      try {
        await ElMessageBox.confirm(
          documentEntryDraft
            ? `发现文档式批量录入的未完成审查草稿，共 ${saved.payload.items.length} 道待审查题目。是否恢复？`
            : `发现“${saved.payload.sourceFileName}”的未完成导入草稿，共 ${saved.payload.items.length} 道待审查题目。是否恢复？`,
          documentEntryDraft ? '恢复文档式批量录入草稿' : '恢复批量导入草稿',
          {
            type: 'info',
            confirmButtonText: '恢复草稿',
            cancelButtonText: '删除草稿',
            showClose: false,
            closeOnClickModal: false,
            closeOnPressEscape: false,
            closeOnHashChange: false,
          },
        )
      } catch (action) {
        if (!isComponentActive() || request !== draftRecoveryRequest) return
        if (action !== 'cancel') {
          restoreWordImportDraft(saved)
          return
        }
        try {
          await deletePersistedWordImportDraft()
          return
        } catch (reason) {
          if (!isComponentActive() || request !== draftRecoveryRequest) return
          ElMessage.error(errorMessage(reason, '草稿删除失败。为避免覆盖数据，已改为恢复这份草稿。'))
        }
      }
      if (!isComponentActive() || request !== draftRecoveryRequest) return
      restoreWordImportDraft(saved)
    } catch (reason) {
      if (isComponentActive() && request === draftRecoveryRequest) {
        draftReadBlocked.value = true
        draftReadError.value = errorMessage(reason, '无法读取现有批量导入草稿。')
        ElMessage.error('现有批量导入草稿无法读取；为避免覆盖，已暂停新的导入。')
      }
    } finally {
      if (isComponentActive() && request === draftRecoveryRequest) recoveryChecking.value = false
    }
  }

  async function retryWordImportDraftRecovery() {
    if (recoveryChecking.value) return
    await offerWordImportDraftRecovery()
  }

  async function discardUnreadableWordImportDraft() {
    if (recoveryChecking.value) return
    try {
      await ElMessageBox.confirm(
        '现有批量导入草稿无法读取。删除后无法恢复；只有确认不再需要旧草稿时才继续。',
        '删除无法读取的草稿',
        {
          type: 'error',
          confirmButtonText: '确认永久删除',
          cancelButtonText: '保留并返回',
          showClose: false,
          closeOnClickModal: false,
          closeOnPressEscape: false,
        },
      )
    } catch {
      return
    }
    if (!isComponentActive()) return

    recoveryChecking.value = true
    try {
      await backend.deleteWordImportDraft()
      if (!isComponentActive()) return
      hasPersistedDraft.value = false
      lastDraftAutosavedAt.value = null
      lastSavedReviewSnapshot = null
      staleDraftCleanupError.value = ''
      // 静默刷新分类与待处理草稿计数，避免触发 appStore.loading=true 卸载当前路由视图
      await appStore.refreshTaxonomy()
      if (!isComponentActive()) return
      await offerWordImportDraftRecovery()
    } catch (reason) {
      if (!isComponentActive()) return
      draftReadBlocked.value = true
      draftReadError.value = errorMessage(reason, '无法删除旧草稿。')
      ElMessage.error(draftReadError.value)
    } finally {
      if (isComponentActive()) recoveryChecking.value = false
    }
  }

  async function preserveUnfinishedItems(completedIds: ReadonlySet<string>) {
    const remaining = pendingWordImportItems(items.value, completedIds)
    if (!remaining.length) {
      // 整批已全部完成或跳过：先清空审查态并关闭自动保存，避免删草稿失败时把已入库题目重新写回
      draftReady.value = false
      items.value = []
      activeItemId.value = null
      draftDirty.value = false
      try {
        await deletePersistedWordImportDraft()
        staleDraftCleanupError.value = ''
        return true
      } catch (reason) {
        hasPersistedDraft.value = true
        const message = errorMessage(reason, '题目已全部处理完成，但旧审查草稿暂时无法删除。请点击“重试清理旧草稿”重试。')
        staleDraftCleanupError.value = message
        ElMessage.warning(message)
        return false
      }
    }

    draftReady.value = false
    items.value = remaining
    activeItemId.value = remaining.some((item) => item.id === activeItemId.value)
      ? activeItemId.value
      : remaining[0]?.id ?? null
    draftReady.value = true
    draftDirty.value = true
    return await autosaveWordImportDraft(true, true)
  }

  /** 整批导入或跳过完成后，若旧审查草稿清理失败，供用户手动重试删除 */
  async function retryCleanupPersistedDraft() {
    if (saving.value || draftAutosaving.value || !hasPersistedDraft.value) return
    try {
      await deletePersistedWordImportDraft()
      staleDraftCleanupError.value = ''
      ElMessage.success('旧审查草稿已清理。')
    } catch (reason) {
      const message = errorMessage(reason, '旧审查草稿暂时仍无法删除，请稍后重试。')
      staleDraftCleanupError.value = message
      ElMessage.error(message)
    }
  }

  function warnBeforeBrowserClose(event: BeforeUnloadEvent) {
    if (!draftDirty.value && !saving.value && !draftAutosaving.value && !recognitionTaskId.value && !preparingReview.value) return
    event.preventDefault()
    event.returnValue = ''
  }

  function registerCloseProtection() {
    window.addEventListener('beforeunload', warnBeforeBrowserClose)
    unlistenCloseRequested = registerCloseGuard(async () => {
      if (recognitionTaskId.value || preparingReview.value) {
        ElMessage.info('文件仍在识别或保存，请等待完成，或先取消识别。')
        return false
      }
      if (!draftDirty.value && !saving.value && !draftAutosaving.value) return true
      if (saving.value || draftDeleteTask) {
        ElMessage.warning('正在保存导入内容，请等待完成后再关闭软件。')
        return false
      }
      if (draftSaveTask) return await autosaveWordImportDraft()
      if (closePromptOpen) return false
      closePromptOpen = true
      try {
        await ElMessageBox.confirm('当前批量导入审查还有未保存的修改。关闭软件前先保存本地草稿吗？', '关闭软件', {
          type: 'warning',
          confirmButtonText: '保存草稿并关闭',
          cancelButtonText: '继续审查',
          closeOnClickModal: false,
        })
        return await autosaveWordImportDraft()
      } catch {
        return false
      } finally {
        closePromptOpen = false
      }
    })
  }

  function startDraftLifecycle() {
    if (!desktopAvailable && !isDocumentEntryReview.value) {
      recoveryChecking.value = false
      return
    }
    void offerWordImportDraftRecovery()
    registerCloseProtection()
    autosaveTimer = setInterval(() => { void autosaveWordImportDraft() }, 60_000)
  }

  function stopDraftLifecycle() {
    draftRecoveryRequest += 1
    clearInterval(autosaveTimer)
    unlistenCloseRequested?.()
    window.removeEventListener('beforeunload', warnBeforeBrowserClose)
  }

  function resetDraftOnStateReset() {
    draftReady.value = false
    draftDirty.value = false
    staleDraftCleanupError.value = ''
    lastSavedReviewSnapshot = null
    lastDraftAutosavedAt.value = null
  }

  watch([items, activeItemId], () => {
    if (draftReady.value && step.value === 2) draftDirty.value = true
  }, { deep: true })

  onBeforeRouteLeave(async () => {
    if (recognitionTaskId.value || preparingReview.value) {
      ElMessage.info('文件仍在识别或保存，请等待完成，或先取消识别。')
      return false
    }
    if (recoveryChecking.value) {
      ElMessage.info('请先完成未完成草稿检查，再离开批量导入页面。')
      return false
    }
    if (saving.value) {
      ElMessage.warning('正在写入题库，请等待本次导入结束后再离开。')
      return false
    }
    if (templateCreating.value) {
      ElMessage.info('正在生成 Excel 导入模板，请等待完成后再离开。')
      return false
    }
    if (draftDeleteTask) {
      ElMessage.info('本地草稿正在保存，请等待完成后再离开。')
      return false
    }
    if (draftSaveTask) return await autosaveWordImportDraft()
    if (!draftDirty.value) return true
    try {
      await ElMessageBox.confirm(
        '当前批量导入审查还有未保存的修改，确定离开吗？草稿会保留。',
        '未保存内容',
        {
          type: 'warning',
          confirmButtonText: '保留草稿并离开',
          cancelButtonText: '继续审查',
        },
      )
      return await autosaveWordImportDraft()
    } catch {
      return false
    }
  })

  return {
    draftDirty,
    draftAutosaving,
    lastDraftAutosavedAt,
    hasPersistedDraft,
    draftReady,
    recoveryChecking,
    draftReadBlocked,
    draftReadError,
    staleDraftCleanupError,
    updatePendingDraftCount,
    clearLastSavedSnapshot,
    autosaveWordImportDraft,
    saveDraftManually,
    deletePersistedWordImportDraft,
    restoreWordImportDraft,
    offerWordImportDraftRecovery,
    retryWordImportDraftRecovery,
    discardUnreadableWordImportDraft,
    preserveUnfinishedItems,
    retryCleanupPersistedDraft,
    startDraftLifecycle,
    stopDraftLifecycle,
    resetDraftOnStateReset,
  }
}

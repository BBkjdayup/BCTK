import { computed, ref, type Ref } from 'vue'
import { ElMessage } from 'element-plus'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import type { Question, QuestionDraft } from '../types/domain'
import { chunked, withTimeout } from '../utils/boundedBatch'
import { clonePlain } from '../utils/clonePlain'
import {
  type WordImportDuplicateScanPhase,
  wordImportDuplicateActionTargets,
  wordImportDuplicateScanPercentage,
} from '../utils/wordImportBatch'
import {
  applyRememberedDuplicateActionToItem,
  DUPLICATE_BATCH_SIZE,
  DUPLICATE_BATCH_TIMEOUT_MS,
  duplicateContentSignature,
  duplicateResultChanged,
  formatDuplicateScanProgressLabel,
  mergeImportBatchCheck,
  normalizeBatchCheck,
  normalizeImportBatchCheck,
  type DuplicateAction,
  type ImportItem,
} from '../utils/wordImportReviewHelpers'

export interface UseWordImportDuplicatesOptions {
  items: Ref<ImportItem[]>
  activeItemId: Ref<string | null>
  step: Ref<number>
  isComponentActive: () => boolean
  itemValidationMessage: (item: ImportItem) => string | null
  refreshItemStatus: (item: ImportItem) => boolean
  itemDraft: (item: ImportItem) => QuestionDraft
}

/**
 * 封装批量导入审查页的查重状态机与重复题处理弹窗：
 * - 支持分批与本地题库查重 + 批次内自查两阶段扫描，以及代际失效、取消与超时保护；
 * - 支持切题时的串行后台单题重查队列，以及“同类重复题自动沿用决策”的规则记忆。
 */
export function useWordImportDuplicates(options: UseWordImportDuplicatesOptions) {
  const {
    items,
    activeItemId,
    step,
    isComponentActive,
    itemValidationMessage,
    refreshItemStatus,
    itemDraft,
  } = options

  const duplicateScanRunning = ref(false)
  const duplicateScanCompleted = ref(0)
  const duplicateScanTotal = ref(0)
  const duplicateScanPhase = ref<WordImportDuplicateScanPhase>('idle')
  const duplicateScanIncludesImportBatchPass = ref(false)
  const duplicateScanNotice = ref('')
  const duplicateDialogOpen = ref(false)
  const duplicateDialogItemId = ref<string | null>(null)
  const duplicateExistingQuestion = ref<Question | null>(null)
  const applyActionToSameKind = ref(true)

  const duplicateActionRules = new Map<'exact' | 'suspected', DuplicateAction>()
  const activeDuplicateScanIds = new Set<string>()
  let initialDuplicateScan: Promise<boolean> | null = null
  let reviewItemCheckQueue: Promise<void> = Promise.resolve()
  let resolveDuplicateAction: ((action: DuplicateAction | null) => void) | undefined
  let activeDuplicateScans = 0
  let duplicateDialogRequest = 0
  let duplicateScanGeneration = 0

  const duplicateDialogItem = computed(() => (
    items.value.find((item) => item.id === duplicateDialogItemId.value) ?? null
  ))
  const duplicateCandidateIsImportItem = computed(() => (
    duplicateDialogItem.value?.duplicateCandidate?.sourceKind === 'import-item'
  ))
  const duplicateRetryCount = computed(() => items.value.filter((item) => (
    !itemValidationMessage(item) && (item.duplicateNeedsCheck || Boolean(item.duplicateCheckError))
  )).length)
  const duplicateScanPercentage = computed(() => wordImportDuplicateScanPercentage({
    phase: duplicateScanPhase.value,
    completed: duplicateScanCompleted.value,
    total: duplicateScanTotal.value,
    includesImportBatchPass: duplicateScanIncludesImportBatchPass.value,
  }))
  const duplicateScanProgressLabel = computed(() => formatDuplicateScanProgressLabel(
    duplicateScanPhase.value,
    duplicateScanCompleted.value,
    duplicateScanTotal.value,
  ))

  function currentDuplicateAction(item: ImportItem): DuplicateAction | undefined {
    return item.duplicateAction
  }

  function applyRememberedDuplicateAction(item: ImportItem) {
    applyRememberedDuplicateActionToItem(item, duplicateActionRules)
  }

  function clearDuplicateActionRules() {
    duplicateActionRules.clear()
  }

  function markDuplicateBatchUnverified(entries: ImportItem[], message: string) {
    for (const entry of entries) {
      if (!items.value.includes(entry)) continue
      entry.duplicateAction = undefined
      entry.duplicateNeedsCheck = true
      entry.duplicateCheckError = message
      refreshItemStatus(entry)
    }
  }

  async function scanDuplicates(
    entries: ImportItem[],
    generation = duplicateScanGeneration,
    mode: 'full' | 'exact' = 'full',
  ): Promise<boolean> {
    const eligible = entries.filter((entry) => !itemValidationMessage(entry))
    if (generation !== duplicateScanGeneration) return false
    if (!eligible.length) return true
    const previousNeedsCheck = new Map(eligible.map((entry) => [entry.id, entry.duplicateNeedsCheck]))
    const signatures = new Map(eligible.map((entry) => [entry.id, duplicateContentSignature(entry)]))
    const seenFingerprints = new Map<string, ImportItem>()
    const includeImportBatchPass = mode === 'full' && eligible.length > 1
    const scanId = crypto.randomUUID()
    activeDuplicateScanIds.add(scanId)
    activeDuplicateScans += 1
    duplicateScanRunning.value = true
    duplicateScanPhase.value = 'database'
    duplicateScanIncludesImportBatchPass.value = includeImportBatchPass
    duplicateScanCompleted.value = 0
    duplicateScanTotal.value = eligible.length
    duplicateScanNotice.value = ''
    for (const entry of eligible) {
      entry.duplicateChecking = true
      entry.duplicateCheckError = undefined
      refreshItemStatus(entry)
    }
    try {
      for (const batch of chunked(eligible, DUPLICATE_BATCH_SIZE)) {
        if (generation !== duplicateScanGeneration) return false
        try {
          const result = await withTimeout(
            backend.checkQuestionDuplicatesBatch({
              mode,
              scanId,
              items: batch.map((entry) => ({ clientId: entry.id, draft: itemDraft(entry) })),
            }),
            DUPLICATE_BATCH_TIMEOUT_MS,
            `重复检查超过 ${DUPLICATE_BATCH_TIMEOUT_MS / 1_000} 秒，已停止等待。`,
          )
          if (generation !== duplicateScanGeneration) return false
          for (const entry of batch) {
            if (!items.value.includes(entry)) continue
            if (signatures.get(entry.id) !== duplicateContentSignature(entry)) {
              const message = '题目内容在重复检查期间发生变化，本批题目需要重新检查。'
              duplicateScanNotice.value = message
              markDuplicateBatchUnverified(eligible, message)
              return false
            }
            const check = normalizeBatchCheck(result, entry, seenFingerprints, items.value)
            const preserveFreshSuspected = mode === 'exact'
              && !previousNeedsCheck.get(entry.id)
              && entry.duplicateKind === 'suspected'
              && check.status === 'none'
            if (!preserveFreshSuspected) {
              if (duplicateResultChanged(entry, check)) entry.duplicateAction = undefined
              entry.duplicateKind = check.status
              entry.duplicateCandidate = check.candidate ? clonePlain(check.candidate) : null
              if (check.status === 'none') entry.duplicateAction = undefined
            }
            entry.duplicateNeedsCheck = false
            entry.duplicateCheckError = undefined
            applyRememberedDuplicateAction(entry)
          }
        } catch (reason) {
          if (generation !== duplicateScanGeneration) return false
          void backend.cancelQuestionDuplicateScan(scanId)
          const message = `重复题检查失败：${errorMessage(reason, '无法读取本地题库')}`
          duplicateScanNotice.value = `${message} 本批题目均未通过完整检查，可点击“重试检查”继续。`
          markDuplicateBatchUnverified(eligible, message)
          return false
        } finally {
          if (generation === duplicateScanGeneration) {
            duplicateScanCompleted.value = Math.min(
              duplicateScanTotal.value,
              duplicateScanCompleted.value + batch.length,
            )
          }
        }
      }

      if (generation !== duplicateScanGeneration) return false
      const importCandidates = eligible.filter((entry) => !(
        entry.duplicateKind === 'exact' && entry.duplicateCandidate?.sourceKind !== 'import-item'
      ))
      if (
        includeImportBatchPass
        && importCandidates.length > 1
        && generation === duplicateScanGeneration
      ) {
        duplicateScanPhase.value = 'import-batch'
        duplicateScanCompleted.value = eligible.length - importCandidates.length
        try {
          const result = await withTimeout(
            backend.checkQuestionDuplicatesBatch({
              mode: 'import',
              scanId,
              items: importCandidates.map((entry) => ({ clientId: entry.id, draft: itemDraft(entry) })),
            }),
            DUPLICATE_BATCH_TIMEOUT_MS * 2,
            `批次内重复检查超过 ${(DUPLICATE_BATCH_TIMEOUT_MS * 2) / 1_000} 秒，已停止等待。`,
          )
          if (generation !== duplicateScanGeneration) return false
          const checksById = new Map(result.items.map((check) => [check.clientId, check]))
          for (const entry of importCandidates) {
            if (!items.value.includes(entry)) continue
            if (signatures.get(entry.id) !== duplicateContentSignature(entry)) {
              const message = '题目内容在批次内重复检查期间发生变化，本批题目需要重新检查。'
              duplicateScanNotice.value = message
              markDuplicateBatchUnverified(eligible, message)
              return false
            }
            const check = checksById.get(entry.id)
            if (!check) throw new Error('批次内重复检查返回结果不完整。')
            mergeImportBatchCheck(entry, normalizeImportBatchCheck(check, entry, items.value))
            entry.duplicateNeedsCheck = false
            entry.duplicateCheckError = undefined
            applyRememberedDuplicateAction(entry)
          }
          duplicateScanCompleted.value = duplicateScanTotal.value
        } catch (reason) {
          if (generation !== duplicateScanGeneration) return false
          void backend.cancelQuestionDuplicateScan(scanId)
          const message = `批次内重复检查失败：${errorMessage(reason, '无法比较本批题目')}`
          duplicateScanNotice.value = `${message} 本批题目均未通过完整检查，可点击“重试检查”继续。`
          markDuplicateBatchUnverified(eligible, message)
          return false
        }
      } else if (includeImportBatchPass && generation === duplicateScanGeneration) {
        duplicateScanPhase.value = 'import-batch'
        duplicateScanCompleted.value = duplicateScanTotal.value
      }
      return generation === duplicateScanGeneration
    } finally {
      activeDuplicateScanIds.delete(scanId)
      if (generation === duplicateScanGeneration) {
        for (const entry of eligible) {
          if (!items.value.includes(entry)) continue
          entry.duplicateChecking = false
          refreshItemStatus(entry)
        }
        activeDuplicateScans = Math.max(0, activeDuplicateScans - 1)
        duplicateScanRunning.value = activeDuplicateScans > 0
      }
    }
  }

  function startReviewDuplicateScan() {
    const eligibleItems = items.value.filter((item) => !itemValidationMessage(item))
    const scan = scanDuplicates(eligibleItems)
    initialDuplicateScan = scan
    void scan.finally(() => {
      if (initialDuplicateScan === scan) initialDuplicateScan = null
    })
  }

  async function awaitInitialDuplicateScan(): Promise<boolean> {
    if (!initialDuplicateScan) return true
    return await initialDuplicateScan
  }

  async function checkItemDuplicate(item: ImportItem, generation = duplicateScanGeneration) {
    if (generation !== duplicateScanGeneration || !items.value.includes(item)) return false
    const signature = duplicateContentSignature(item)
    await scanDuplicates([item], generation)
    return generation === duplicateScanGeneration
      && items.value.includes(item)
      && signature === duplicateContentSignature(item)
      && !item.duplicateNeedsCheck
      && !item.duplicateCheckError
  }

  function queueReviewItemCheck(item: ImportItem) {
    const generation = duplicateScanGeneration
    reviewItemCheckQueue = reviewItemCheckQueue
      .catch(() => undefined)
      .then(async () => {
        const runningScan = initialDuplicateScan
        if (runningScan) await runningScan
        if (
          generation !== duplicateScanGeneration
          || !isComponentActive()
          || step.value !== 2
          || !items.value.includes(item)
        ) return
        if (itemValidationMessage(item)) {
          refreshItemStatus(item)
          return
        }
        if (!item.duplicateNeedsCheck && !item.duplicateCheckError) {
          refreshItemStatus(item)
          return
        }
        await checkItemDuplicate(item, generation)
      })
      .catch((reason) => {
        if (generation !== duplicateScanGeneration || !items.value.includes(item)) return
        item.duplicateNeedsCheck = true
        item.duplicateCheckError = `自动检查失败：${errorMessage(reason, '无法读取本地题库')}`
        refreshItemStatus(item)
      })
  }

  function activateReviewItem(item: ImportItem) {
    const previous = items.value.find((entry) => entry.id === activeItemId.value) ?? null
    if (previous?.id === item.id) return
    activeItemId.value = item.id
    if (!previous || !items.value.includes(previous)) return
    refreshItemStatus(previous)
    if (
      !itemValidationMessage(previous)
      && (previous.duplicateNeedsCheck || Boolean(previous.duplicateCheckError))
    ) {
      queueReviewItemCheck(previous)
    }
  }

  function invalidateDuplicateScans(unverifiedMessage = '重复题检查已失效，请重新检查。') {
    if (activeDuplicateScans > 0 || activeDuplicateScanIds.size > 0) {
      markDuplicateBatchUnverified(
        items.value.filter((entry) => !itemValidationMessage(entry)),
        unverifiedMessage,
      )
    }
    for (const scanId of activeDuplicateScanIds) {
      void backend.cancelQuestionDuplicateScan(scanId)
    }
    activeDuplicateScanIds.clear()
    duplicateScanGeneration += 1
    activeDuplicateScans = 0
    duplicateScanRunning.value = false
    duplicateScanCompleted.value = 0
    duplicateScanTotal.value = 0
    duplicateScanPhase.value = 'idle'
    duplicateScanIncludesImportBatchPass.value = false
    duplicateScanNotice.value = ''
    initialDuplicateScan = null
  }

  function cancelDuplicateScan() {
    invalidateDuplicateScans('重复题检查已取消，可点击“重试检查”继续。')
    duplicateScanNotice.value = '重复题检查已取消，尚未检查的题目不会被导入。'
  }

  function retryDuplicateChecks() {
    const pending = items.value.filter((entry) => (
      !itemValidationMessage(entry) && (entry.duplicateNeedsCheck || entry.duplicateCheckError)
    ))
    const scan = scanDuplicates(pending)
    initialDuplicateScan = scan
    void scan.finally(() => {
      if (initialDuplicateScan === scan) initialDuplicateScan = null
    })
  }

  function markDuplicateCheckNeeded(item: ImportItem) {
    item.duplicateNeedsCheck = true
    item.duplicateCheckError = undefined
    item.duplicateAction = undefined
    refreshItemStatus(item)
  }

  async function openDuplicateDialog(item: ImportItem): Promise<DuplicateAction | null> {
    if (duplicateDialogOpen.value || resolveDuplicateAction) {
      ElMessage.info('请先处理当前打开的重复题。')
      return null
    }
    duplicateDialogRequest += 1
    const request = duplicateDialogRequest
    if (duplicateScanRunning.value) {
      ElMessage.info('整批重复题检查尚未完成，请等待进度结束后再选择处理方式。')
      return null
    }
    if (item.duplicateChecking) {
      ElMessage.info('这道题仍在执行重复检查，请稍候。')
      return null
    }
    if (item.duplicateNeedsCheck || item.duplicateCheckError) {
      const checked = await checkItemDuplicate(item)
      if (request !== duplicateDialogRequest || !checked) return null
    }
    if (!item.duplicateCandidate || item.duplicateKind === 'none') return null
    duplicateDialogItemId.value = item.id
    duplicateExistingQuestion.value = null
    applyActionToSameKind.value = true
    duplicateDialogOpen.value = true
    const decision = new Promise<DuplicateAction | null>((resolve) => {
      resolveDuplicateAction = resolve
    })
    const candidateId = item.duplicateCandidate.id
    if (item.duplicateCandidate.sourceKind === 'import-item') return decision
    void backend.getQuestion(candidateId).then((question) => {
      if (
        request === duplicateDialogRequest
        && duplicateDialogOpen.value
        && duplicateDialogItemId.value === item.id
      ) {
        duplicateExistingQuestion.value = question
      }
    }).catch(() => {
      // 查重阶段返回的精简候选摘要已足够用户完成处理决策。
    })
    return decision
  }

  function commitDuplicateAction(action: DuplicateAction) {
    const current = duplicateDialogItem.value
    if (
      !current
      || current.duplicateChecking
      || current.duplicateNeedsCheck
      || current.duplicateCheckError
      || !current.duplicateCandidate
      || current.duplicateKind === 'none'
    ) {
      ElMessage.warning('重复检查结果已变化，请重新检查后再选择处理方式。')
      return
    }
    if (action === 'overwrite' && current.duplicateCandidate.sourceKind === 'import-item') {
      ElMessage.warning('批次内较早的题目尚未写入题库，不能使用“覆盖原题”；请选择跳过或继续保留。')
      return
    }
    if (applyActionToSameKind.value) duplicateActionRules.set(current.duplicateKind, action)
    const affected = wordImportDuplicateActionTargets(
      items.value,
      current,
      action,
      applyActionToSameKind.value,
    )
    for (const item of affected) {
      item.duplicateAction = action
      refreshItemStatus(item)
    }
    const resolve = resolveDuplicateAction
    resolveDuplicateAction = undefined
    duplicateDialogRequest += 1
    duplicateDialogOpen.value = false
    resolve?.(action)
  }

  function onDuplicateDialogClosed() {
    duplicateDialogRequest += 1
    if (resolveDuplicateAction) {
      const resolve = resolveDuplicateAction
      resolveDuplicateAction = undefined
      resolve(null)
    }
    duplicateDialogItemId.value = null
    duplicateExistingQuestion.value = null
  }

  function resetDuplicateDialog() {
    duplicateDialogRequest += 1
    resolveDuplicateAction?.(null)
    resolveDuplicateAction = undefined
    duplicateDialogOpen.value = false
    duplicateDialogItemId.value = null
    duplicateExistingQuestion.value = null
    duplicateActionRules.clear()
  }

  return {
    duplicateScanRunning,
    duplicateScanCompleted,
    duplicateScanTotal,
    duplicateScanPhase,
    duplicateScanIncludesImportBatchPass,
    duplicateScanNotice,
    duplicateDialogOpen,
    duplicateDialogItemId,
    duplicateExistingQuestion,
    applyActionToSameKind,
    duplicateDialogItem,
    duplicateCandidateIsImportItem,
    duplicateRetryCount,
    duplicateScanPercentage,
    duplicateScanProgressLabel,
    currentDuplicateAction,
    applyRememberedDuplicateAction,
    clearDuplicateActionRules,
    scanDuplicates,
    startReviewDuplicateScan,
    awaitInitialDuplicateScan,
    checkItemDuplicate,
    activateReviewItem,
    cancelDuplicateScan,
    retryDuplicateChecks,
    invalidateDuplicateScans,
    markDuplicateCheckNeeded,
    openDuplicateDialog,
    commitDuplicateAction,
    onDuplicateDialogClosed,
    resetDuplicateDialog,
  }
}

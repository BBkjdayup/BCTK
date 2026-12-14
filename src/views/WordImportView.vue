<script setup lang="ts">
import UnitSelect from '../components/UnitSelect.vue'
import { computed, getCurrentInstance, onBeforeUnmount, onMounted, ref } from 'vue'
import * as VueRouter from 'vue-router'
import { useRoute } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { UploadFilled, Document, CircleCheck, Warning, Delete } from '@element-plus/icons-vue'
import AppContextMenu from '../components/AppContextMenu.vue'
import RichContentView from '../components/RichContentView.vue'
import RichTextEditor from '../components/RichTextEditor.vue'
import FormulaCompatibilityNotice from '../components/FormulaCompatibilityNotice.vue'
import { questionFormulaFields } from '../utils/formulaCompatibility'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { useWordImportDraft } from '../composables/useWordImportDraft'
import { useWordImportDuplicates } from '../composables/useWordImportDuplicates'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { explainImportError } from '../utils/importError'
import { useAppStore } from '../stores/app'
import { useQuestionBankStore } from '../stores/questionBank'
import {
  type BeginExcelImportResult,
  type BeginWordImportResult,
  type DocxAnalysis,
  type DocxFormulaOccurrence,
  type DocxImageOccurrence,
  type DocxTableOccurrence,
  type ExcelImportAnalysis,
  type ExcelTagSource,
  type QuestionDraft,
  type RichContent,
  type WordImportDraftItem,
  type WordImportDraftPayload,
} from '../types/domain'
import type { ContextMenuItem } from '../types/contextMenu'
import { chunked, withTimeout } from '../utils/boundedBatch'
import {
  applyWordImportBatchClassification,
  applyWordImportBatchTags,
  canOpenWordImportDuplicateDialog,
  planWordImportOverwrites,
  setWordImportBatchSelection,
  wordImportBatchSelectionState,
} from '../utils/wordImportBatch'
import { hasMeaningfulRichContent } from '../utils/richContent'
import { canPersistWordImportReview } from '../utils/wordImportReviewAvailability'
import { resolveTaxonomyDefault } from '../utils/taxonomyDefaults'
import { excelChoiceFields, legacyTagGroups, resolveExcelTags } from '../utils/excelImport'
import {
  enabledQuestionTypes,
  isChoiceQuestionType,
  matchesChoiceBehavior,
  questionTypeLabel,
} from '../utils/questionTypes'
import {
  applyImportItemTypeChange,
  buildExcelImportItems,
  buildPostRecognitionDecisions,
  buildWordAnalysisImportItems,
  createPlainRichContent as rich,
  CURRENT_WORD_IMPORT_PARSER_VERSION,
  duplicateActionLabels,
  emptyDuplicateState,
  ensureImportItemOptionIds,
  excelOptionContent,
  formatImportExecutionLabel,
  IMPORT_REFRESH_TIMEOUT_MS,
  IMPORT_SAVE_BATCH_SIZE,
  ImportWriteUncertainError,
  isImportTagNameTooLong as tagNameTooLong,
  refreshImportItemStatus,
  removeImportItemOption,
  resolveChosenLegacyTagNames,
  validateImportItem,
  type ImportExecutionPhase,
  type ImportItem,
  type LegacyTagChoice,
  type SelectedImportFile,
  type UnknownTagDecision,
  type UnknownTypeDecision,
} from '../utils/wordImportReviewHelpers'
import {
  buildImportItemDraft,
  buildOverwriteBatchRequest,
  buildOverwriteOperationKey,
  buildWordImportDraftPayloadData,
  deserializeWordImportDraftItem,
  runIdempotentImportWriteWithNotice,
  serializeWordImportDraftItem,
  verifyCreateBatchResult,
  verifyOverwriteBatchResult,
} from '../utils/wordImportCommit'

const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const route = useRoute()

/** 优先使用 vue-router 标准 useRouter()；在仅通过 global.mocks.$router 或局部 mock vue-router 的单测环境中安全回退 */
function resolveNavigationRouter() {
  try {
    const useRouterFn = VueRouter.useRouter
    if (typeof useRouterFn === 'function') {
      const resolved = useRouterFn()
      if (resolved) return resolved
    }
  } catch {
    // 未挂载路由插件或测试环境局部 mock vue-router 时回退至实例 $router
  }
  return getCurrentInstance()?.appContext.config.globalProperties.$router as
    | { push?: (to: { path: string; query?: Record<string, string | undefined> }) => unknown }
    | undefined
}

const navigationRouter = resolveNavigationRouter()

function navigateEntryMode(path: string) {
  const subjectId = typeof route.query.subjectId === 'string' ? route.query.subjectId : bankStore.filters.subjectId
  const chapterId = typeof route.query.chapterId === 'string' ? route.query.chapterId : bankStore.filters.chapterId
  const unitId = typeof route.query.unitId === 'string' ? route.query.unitId : bankStore.filters.unitId
  void navigationRouter?.push?.({
    path,
    query: {
      ...(subjectId ? { subjectId } : {}),
      ...(chapterId ? { chapterId } : {}),
      ...(unitId ? { unitId } : {}),
    },
  })
}

const step = ref(0)
const selectedFile = ref<SelectedImportFile | null>(null)
const excelSheetNames = ref<string[]>([])
const selectedExcelSheet = ref('')
const pickingFile = ref(false)
const excelInspectionRunning = ref(false)
const templateCreating = ref(false)
const dragActive = ref(false)
const progress = ref(0)
const parseLogs = ref<string[]>([])
const analysis = ref<DocxAnalysis | null>(null)
const recognitionError = ref('')
const recognitionErrorAdvice = ref('')
const recognitionErrorDetail = ref('')
const items = ref<ImportItem[]>([])
const activeItemId = ref<string | null>(null)
const saving = ref(false)
const importExecutionPhase = ref<ImportExecutionPhase>('idle')
const importExecutionCompleted = ref(0)
const importExecutionTotal = ref(0)
const importExecutionNotice = ref('')
const importCancelRequested = ref(false)
const result = ref({ success: 0, failed: 0, skipped: 0 })
const sessionTotalCount = ref(0)
const batchSubjectId = ref('')
const batchChapterId = ref('')
const batchUnitId = ref<string>()
const batchTagIds = ref<string[]>([])
const creatingBatchTag = ref(false)
const contextMenuOpen = ref(false)
const contextMenuX = ref(0)
const contextMenuY = ref(0)
const contextMenuTitle = ref('')
const contextMenuItems = ref<ContextMenuItem[]>([])
const contextItemId = ref<string | null>(null)
const preparingReview = ref(false)
const importLimitNotice = ref('')
const sourceRecognizedItemCount = ref(0)
const omittedItemCount = ref(0)
const importSessionId = ref<string | null>(null)
const pendingImageOccurrences = ref<DocxImageOccurrence[]>([])
const pendingFormulaOccurrences = ref<DocxFormulaOccurrence[]>([])
const pendingTableOccurrences = ref<DocxTableOccurrence[]>([])
const parserVersion = ref(CURRENT_WORD_IMPORT_PARSER_VERSION)
const desktopAvailable = isDesktopRuntime()
const isDocumentEntryReview = computed(() => route.query.source === 'document-entry')
const reviewPersistenceAvailable = computed(() => (
  canPersistWordImportReview(desktopAvailable, isDocumentEntryReview.value)
))
let timer: ReturnType<typeof setInterval> | undefined
const recognitionTaskId = ref<string | null>(null)
const recognitionTask = ref<Awaited<ReturnType<typeof backend.backgroundTaskProgress>> | null>(null)
const recognitionCancelRequested = ref(false)
function startRecognitionProgress() {
  const id = crypto.randomUUID()
  recognitionTaskId.value = id; recognitionTask.value = null; recognitionCancelRequested.value = false
  progress.value = 0
  let polling = false
  const interval = setInterval(async () => {
    if (polling || recognitionTaskId.value !== id) return
    polling = true
    try {
      const state = await backend.backgroundTaskProgress(id)
      if (recognitionTaskId.value !== id) return
      recognitionTask.value = state
      progress.value = state.total ? Math.min(99, Math.floor(100 * state.completed / state.total)) : 0
    } catch { /* 进度轮询失败时，以正在运行的识别命令结果为准。 */ }
    finally { polling = false }
  }, 400)
  timer = interval
  return { id, interval }
}
async function cancelRecognition() {
  const id = recognitionTaskId.value
  if (!id || recognitionCancelRequested.value) return
  recognitionCancelRequested.value = true
  try { await backend.cancelBackgroundTask(id) }
  catch (reason) {
    recognitionCancelRequested.value = false
    ElMessage.error(errorMessage(reason, '取消请求未成功，请重试'))
  }
}
function recognitionWasCancelled(reason: unknown) {
  if ((reason as { code?: string } | null)?.code !== 'TASK_CANCELLED') return false
  step.value = 0
  ElMessage.info('已取消识别，没有创建新草稿。')
  return true
}
let prepareReviewTimer: ReturnType<typeof setTimeout> | undefined
/** 清理识别完成到进入审查页之间的延迟定时器，并复位过渡态标志 */
function clearPrepareReviewTimer() {
  clearTimeout(prepareReviewTimer)
  prepareReviewTimer = undefined
  preparingReview.value = false
}
let recognitionRequest = 0
let filePickSequence = 0
const overwriteOperationIds = new Map<string, string>()
let componentActive = true
const failedImportItemIds = new Set<string>()
const unknownTypeDialogOpen = ref(false)
const resolvingUnknownTypes = ref(false)
const unknownTypeDecisions = ref<UnknownTypeDecision[]>([])
const legacyTagChoices = ref<LegacyTagChoice[]>([])
const unknownTagDialogOpen = ref(false)
const creatingUnknownTags = ref(false)
const unknownTagDecisions = ref<UnknownTagDecision[]>([])

function explainDesktopRequirement() {
  ElMessage.info('浏览器只能演示页面，不能读取或导入电脑中的 Word、Excel 文件。请在 Windows 桌面版中执行。')
}

function itemValidationMessage(item: ImportItem) {
  return validateImportItem(item, appStore.questionTypes, appStore.subjects)
}

function refreshItemStatus(item: ImportItem) {
  return refreshImportItemStatus(item, appStore.questionTypes, appStore.subjects)
}

function validateItem(item: ImportItem) {
  return refreshItemStatus(item)
}

function itemDraft(item: ImportItem): QuestionDraft {
  return buildImportItemDraft(item, appStore.questionTypes)
}

function toWordImportDraftItem(item: ImportItem): WordImportDraftItem {
  return serializeWordImportDraftItem(item, appStore.questionTypes)
}

function fromWordImportDraftItem(entry: WordImportDraftItem): ImportItem {
  return deserializeWordImportDraftItem(entry, appStore.questionTypes, appStore.tags)
}

function buildWordImportDraftPayload(): WordImportDraftPayload {
  return buildWordImportDraftPayloadData({
    selectedFile: selectedFile.value,
    items: items.value,
    activeItemId: activeItemId.value,
    parserVersion: parserVersion.value,
    isDocumentEntryReview: isDocumentEntryReview.value,
    importSessionId: importSessionId.value,
    sourceRecognizedItemCount: sourceRecognizedItemCount.value,
    omittedItemCount: omittedItemCount.value,
    questionTypes: appStore.questionTypes,
    serializeItem: toWordImportDraftItem,
  })
}

const {
  duplicateScanRunning,
  duplicateScanNotice,
  duplicateDialogOpen,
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
  activateReviewItem,
  cancelDuplicateScan,
  retryDuplicateChecks,
  invalidateDuplicateScans,
  markDuplicateCheckNeeded,
  openDuplicateDialog,
  commitDuplicateAction,
  onDuplicateDialogClosed,
  resetDuplicateDialog,
} = useWordImportDuplicates({
  items,
  activeItemId,
  step,
  isComponentActive: () => componentActive,
  itemValidationMessage,
  refreshItemStatus,
  itemDraft,
})

const {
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
  retryWordImportDraftRecovery,
  discardUnreadableWordImportDraft,
  preserveUnfinishedItems,
  retryCleanupPersistedDraft,
  startDraftLifecycle,
  stopDraftLifecycle,
  resetDraftOnStateReset,
} = useWordImportDraft({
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
  isComponentActive: () => componentActive,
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
})

const activeItem = computed(() => items.value.find((item) => item.id === activeItemId.value) ?? null)
const batchSelectionState = computed(() => wordImportBatchSelectionState(items.value))
const selectedCount = computed(() => batchSelectionState.value.selectedCount)
const allItemsSelected = computed({
  get: () => batchSelectionState.value.allSelected,
  set: (selected: boolean) => setWordImportBatchSelection(items.value, selected),
})
const selectionIndeterminate = computed(() => batchSelectionState.value.indeterminate)
const sessionProcessedCount = computed(() => Math.max(0, sessionTotalCount.value - items.value.length))
const warningCount = computed(() => items.value.filter((item) => item.status !== 'ok').length)
const importExecutionPercentage = computed(() => {
  if (importExecutionPhase.value === 'checking') return duplicateScanPercentage.value
  if (!importExecutionTotal.value) return 0
  return Math.min(100, Math.round(
    (importExecutionCompleted.value / importExecutionTotal.value) * 100,
  ))
})
const importExecutionLabel = computed(() => formatImportExecutionLabel(
  importExecutionPhase.value,
  importExecutionCompleted.value,
  importExecutionTotal.value,
  duplicateScanRunning.value,
  duplicateScanProgressLabel.value,
))
const importCanCancel = computed(() => saving.value && [
  'checking',
  'resolving',
  'overwriting',
  'creating',
].includes(importExecutionPhase.value))
const typeOptions = computed(() => enabledQuestionTypes(appStore.questionTypes))
const chapterOptions = computed(() => {
  if (!activeItem.value) return []
  return appStore.subjects.find((subject) => subject.id === activeItem.value?.subjectId)?.chapters ?? []
})
const batchChapterOptions = computed(() => (
  appStore.subjects.find((subject) => subject.id === batchSubjectId.value)?.chapters ?? []
))

function selectNone() {
  setWordImportBatchSelection(items.value, false)
}

function initializeBatchClassification(item: ImportItem | undefined = items.value[0]) {
  const subject = appStore.subjects.find((entry) => entry.id === item?.subjectId) ?? appStore.subjects[0]
  batchUnitId.value = item?.unitId || undefined
  batchSubjectId.value = subject?.id ?? ''
  batchChapterId.value = subject?.chapters.some((chapter) => chapter.id === item?.chapterId)
    ? item?.chapterId ?? ''
    : subject?.chapters[0]?.id ?? ''
}

function onBatchSubjectChanged() {
  batchUnitId.value = undefined
  batchChapterId.value = batchChapterOptions.value[0]?.id ?? ''
}

function applyBatchClassification() {
  if (!selectedCount.value) {
    ElMessage.warning('请先勾选需要批量分类的题目。')
    return
  }
  const subject = appStore.subjects.find((entry) => entry.id === batchSubjectId.value)
  const chapter = subject?.chapters.find((entry) => entry.id === batchChapterId.value)
  if (!subject || !chapter) {
    ElMessage.warning('请选择完整且有效的学科和章节。')
    return
  }

  const updated = applyWordImportBatchClassification(items.value, subject.id, chapter.id, batchUnitId.value)
  for (const item of updated) refreshItemStatus(item)
  ElMessage.success(`已将 ${updated.length} 道题设置为“${subject.name} / ${chapter.name}”，可直接导入本批。`)
}

function applyBatchTagAction(action: 'add' | 'remove') {
  if (!selectedCount.value) {
    ElMessage.warning('请先勾选需要设置标签的题目。')
    return
  }
  const validIds = batchTagIds.value.filter((id) => appStore.tags.some((tag) => tag.id === id))
  if (!validIds.length) {
    ElMessage.warning('请先选择标签。')
    return
  }
  const updated = applyWordImportBatchTags(items.value, validIds, action)
  if (!updated.length) {
    ElMessage.info(action === 'add' ? '所选题目已经有这些标签。' : '所选题目没有这些标签。')
    return
  }
  draftDirty.value = true
  ElMessage.success(`已为 ${updated.length} 道题${action === 'add' ? '添加' : '移除'}标签。`)
}

async function createBatchTag() {
  let name: string
  try {
    const result = await ElMessageBox.prompt('新标签创建后会自动选中，请再点击“添加到已选”。', '新建标签', {
      inputPlaceholder: '请输入标签名称',
      confirmButtonText: '创建',
      cancelButtonText: '取消',
      inputValidator: (value: string) => {
        const normalized = value.trim().normalize('NFKC').trim()
        if (!normalized) return '标签名称不能为空'
        return [...normalized].length <= 50 || '标签名称不能超过 50 个字符'
      },
    })
    name = result.value.trim().normalize('NFKC').trim()
  } catch {
    return
  }
  const existing = appStore.tags.find((tag) => tag.name.normalize('NFKC').toLocaleLowerCase('zh-CN') === name.toLocaleLowerCase('zh-CN'))
  if (existing) {
    batchTagIds.value = [...new Set([...batchTagIds.value, existing.id])]
    ElMessage.info('同名标签已选中。')
    return
  }
  creatingBatchTag.value = true
  try {
    const id = await appStore.createTag(name)
    batchTagIds.value = [...new Set([...batchTagIds.value, id])]
    ElMessage.success(`已创建标签“${name}”，点击“添加到已选”即可批量使用。`)
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '新建标签失败'))
  } finally {
    creatingBatchTag.value = false
  }
}

function openItemContextMenu(event: MouseEvent, item: ImportItem) {
  event.preventDefault()
  activateReviewItem(item)
  contextItemId.value = item.id
  contextMenuX.value = event.clientX
  contextMenuY.value = event.clientY
  contextMenuTitle.value = `第 ${item.ordinal} 题 · ${questionTypeLabel(item.type, appStore.questionTypes)}`
  contextMenuItems.value = [
    { id: 'select-only', label: '仅勾选这道题' },
    { id: 'select-same-type', label: '勾选全部同题型题目' },
    { id: 'select-from-here', label: '勾选从此题到末尾' },
    {
      id: 'apply-classification',
      label: `应用当前批量分类到已选 ${selectedCount.value} 题`,
      disabled: selectedCount.value === 0 || !batchSubjectId.value || !batchChapterId.value,
      dividerBefore: true,
    },
    { id: 'copy-stem', label: '复制题干' },
    { id: 'skip', label: '明确跳过并移出', danger: true, dividerBefore: true },
  ]
  contextMenuOpen.value = true
}

async function handleItemContextAction(action: ContextMenuItem) {
  const item = items.value.find((entry) => entry.id === contextItemId.value)
  if (!item) return

  if (action.id === 'select-only') {
    setWordImportBatchSelection(items.value, false)
    item.selected = true
    return
  }
  if (action.id === 'select-same-type') {
    for (const entry of items.value) entry.selected = entry.type === item.type
    return
  }
  if (action.id === 'select-from-here') {
    const startIndex = items.value.findIndex((entry) => entry.id === item.id)
    for (const [index, entry] of items.value.entries()) entry.selected = index >= startIndex
    return
  }
  if (action.id === 'apply-classification') {
    applyBatchClassification()
    return
  }
  if (action.id === 'copy-stem') {
    try {
      await navigator.clipboard.writeText(item.stem.plainText)
      ElMessage.success('题干已复制')
    } catch {
      ElMessage.error('复制失败，请在题干编辑框中手动复制。')
    }
    return
  }
  if (action.id === 'skip') await skipItem(item)
}

function validateFile(name: string, size: number, kind: 'docx' | 'xlsx') {
  const extension = name.split('.').pop()?.toLowerCase()
  if (extension === 'doc') {
    ElMessage.warning('旧版 .doc 暂不支持，请先用 Word 或 WPS 另存为 .docx')
    return false
  }
  if (extension === 'xls' || extension === 'xlsm') {
    ElMessage.warning('旧版 .xls 和带宏的 .xlsm 暂不支持，请先另存为 .xlsx')
    return false
  }
  if (extension !== kind) {
    ElMessage.error(`请选择 .${kind} 文件`)
    return false
  }
  if (size > 100 * 1024 * 1024) {
    ElMessage.error('文件超过 100 MB 安全限制，请拆分后再导入')
    return false
  }
  return true
}

function clearRecognitionError() {
  recognitionError.value = ''
  recognitionErrorAdvice.value = ''
  recognitionErrorDetail.value = ''
}

function showRecognitionError(reason: unknown, kind: 'docx' | 'xlsx') {
  const explanation = explainImportError(reason, kind)
  recognitionError.value = explanation.title
  recognitionErrorAdvice.value = explanation.action
  recognitionErrorDetail.value = explanation.detail
  parseLogs.value.push(`错误：${explanation.title}`)
}

async function copyRecognitionErrorDetails() {
  try {
    await navigator.clipboard.writeText(recognitionErrorDetail.value)
    ElMessage.success('错误详情已复制')
  } catch {
    ElMessage.error('复制失败，请展开“查看错误详情”后手动复制。')
  }
}

function onDrop(event: DragEvent) {
  dragActive.value = false
  if (!desktopAvailable) {
    explainDesktopRequirement()
    return
  }
  if (recoveryChecking.value || draftReadBlocked.value) return
  const file = event.dataTransfer?.files?.[0]
  const extension = file?.name.split('.').pop()?.toLowerCase()
  const kind = extension === 'xlsx' ? 'xlsx' : 'docx'
  if (file && validateFile(file.name, file.size, kind)) {
    selectedFile.value = null
    ElMessage.warning('为确保读取的是真实本地文件，桌面版暂不接受拖放路径。请通过 Windows 文件窗口重新选择。')
  }
}

async function chooseNativeFile(kind: 'docx' | 'xlsx') {
  if (!desktopAvailable) {
    explainDesktopRequirement()
    return
  }
  if (recoveryChecking.value || draftReadBlocked.value || pickingFile.value || excelInspectionRunning.value) return
  const request = recognitionRequest
  // 每次发起文件选择都递增代际号，并加选文件互斥锁防止同时弹出多个原生文件窗口
  const pickSequence = ++filePickSequence
  let inspectingExcel = false
  pickingFile.value = true
  try {
    const path = kind === 'xlsx' ? await backend.pickXlsxFile() : await backend.pickDocxFile()
    if (!path || !componentActive || request !== recognitionRequest || pickSequence !== filePickSequence || recoveryChecking.value) return
    const name = path.split(/[\\/]/).pop() ?? path
    if (!validateFile(name, 0, kind)) return
    excelSheetNames.value = []
    selectedExcelSheet.value = ''
    if (kind === 'xlsx') {
      inspectingExcel = true
      excelInspectionRunning.value = true
      const inspected = await backend.inspectExcelWorkbook(path)
      if (!componentActive || request !== recognitionRequest || pickSequence !== filePickSequence || recoveryChecking.value) return
      excelSheetNames.value = inspected.sheetNames
      selectedExcelSheet.value = inspected.defaultSheetName
      selectedFile.value = { name: inspected.sourceFileName, size: inspected.sourceFileSize, path, kind }
    } else {
      selectedFile.value = { name, size: 0, path, kind }
    }
  } catch (reason) {
    if (!componentActive || request !== recognitionRequest || pickSequence !== filePickSequence) return
    const explanation = explainImportError(reason, kind)
    ElMessage.error(`${explanation.title}。${explanation.action}`)
  } finally {
    if (pickSequence === filePickSequence) {
      pickingFile.value = false
      if (inspectingExcel) excelInspectionRunning.value = false
    }
  }
}

async function downloadExcelTemplate() {
  if (!desktopAvailable || templateCreating.value) return
  templateCreating.value = true
  try {
    const date = new Date().toISOString().slice(0, 10)
    const outputPath = await backend.pickXlsxSavePath(`TK试题题库_Excel导入模板_${date}.xlsx`)
    if (!outputPath || !componentActive) return
    const saved = await backend.createExcelImportTemplate(outputPath)
    if (!componentActive) return
    try {
      await ElMessageBox.confirm(
        `模板“${saved.outputFilename}”已保存。是否打开所在文件夹？`,
        'Excel 导入模板已生成',
        { confirmButtonText: '打开所在位置', cancelButtonText: '关闭', type: 'success' },
      )
      if (!componentActive) return
      await backend.revealExportedFile(saved.outputPath)
    } catch {
      // 用户选择关闭提示，不影响已生成的模板。
    }
  } catch (reason) {
    if (!componentActive) return
    ElMessage.error(errorMessage(reason, 'Excel 导入模板生成失败'))
  } finally {
    templateCreating.value = false
  }
}

async function startRecognition() {
  if (!desktopAvailable) {
    explainDesktopRequirement()
    return
  }
  if (recognitionTaskId.value || preparingReview.value) return
  if (!selectedFile.value || recoveryChecking.value || draftReadBlocked.value) return
  if (selectedFile.value.path) {
    if (selectedFile.value.kind === 'xlsx') {
      await startExcelRecognition(selectedFile.value.path)
    } else {
      await startDesktopRecognition(selectedFile.value.path)
    }
    return
  }
  selectedFile.value = null
  ElMessage.error('没有取得可信的本地文件路径，已停止识别。请通过 Windows 文件选择窗口重新选择。')
}

async function startDesktopRecognition(path: string) {
  recognitionRequest += 1
  const request = recognitionRequest
  clearInterval(timer)
  clearPrepareReviewTimer()
  step.value = 1
  progress.value = 6
  clearRecognitionError()
  analysis.value = null
  pendingImageOccurrences.value = []
  pendingFormulaOccurrences.value = []
  pendingTableOccurrences.value = []
  parseLogs.value = ['正在验证 Open XML 文件结构与安全边界…']
  const task = startRecognitionProgress()
  const progressTimer = task.interval
  try {
    const started: BeginWordImportResult = await backend.beginWordImport(path, task.id)
    if (!componentActive || request !== recognitionRequest || step.value !== 1) return
    const result = started.analysis
    analysis.value = result
    importSessionId.value = started.draft.payload.importSessionId ?? null
    parserVersion.value = started.draft.payload.parserVersion
    pendingImageOccurrences.value = started.images
    pendingFormulaOccurrences.value = started.formulas
    pendingTableOccurrences.value = started.tables
    if (!hasPersistedDraft.value) updatePendingDraftCount(1)
    hasPersistedDraft.value = true
    lastDraftAutosavedAt.value = started.draft.autosavedAt
    if (selectedFile.value) selectedFile.value.size = result.archiveBytes
    progress.value = 100
    parseLogs.value.push(`已检查 ${result.partCount} 个文档部件和 ${result.paragraphCount} 个段落`)
    if (result.formulaCount) parseLogs.value.push(`识别到 ${result.formulaCount} 个 Word 公式片段`)
    if (started.images.length) parseLogs.value.push(`已安全提取并登记 ${started.images.length} 个图片位置`)
    if (started.formulas.length) {
      const nativeFormulaCount = started.formulas.filter((formula) => formula.sourceKind === 'word_omml').length
      const wordScriptCount = started.formulas.filter((formula) => formula.sourceKind === 'word_run_script').length
      const mathtypeFormulaCount = started.formulas.length - nativeFormulaCount - wordScriptCount
      parseLogs.value.push(
        `已将 ${mathtypeFormulaCount} 个 MathType 公式、${nativeFormulaCount} 个 Word 原生公式和 ${wordScriptCount} 处上下标转换为可编辑公式`,
      )
    }
    if (started.tables.length) parseLogs.value.push(`已保留 ${started.tables.length} 个可编辑 Word 表格`)
    for (const diagnostic of result.diagnostics.slice(0, 6)) {
      if (diagnostic.severity !== 'error') parseLogs.value.push(`提示：${diagnostic.message}`)
    }
    if (!result.isValid) {
      const error = result.diagnostics.find((item) => item.severity === 'error')
      showRecognitionError(error ?? {
        code: 'DOCX_IMPORT_ANALYSIS_REJECTED',
        message: '这个文件未通过 DOCX 安全和结构检查，未读取题目内容。',
      }, 'docx')
      return
    }
    parseLogs.value.push('文档读取完成，正在生成可人工审查的题目草稿')
    preparingReview.value = true
    prepareReviewTimer = setTimeout(() => {
      prepareReviewTimer = undefined
      try {
        prepareReview(result, request)
      } catch (reason) {
        if (!componentActive || request !== recognitionRequest) return
        step.value = 1
        draftReady.value = false
        showRecognitionError(reason, 'docx')
      } finally {
        if (request === recognitionRequest) preparingReview.value = false
      }
    }, 250)
  } catch (reason) {
    if (!componentActive || request !== recognitionRequest || step.value !== 1) return
    if (recognitionWasCancelled(reason)) return
    showRecognitionError(reason, 'docx')
  } finally {
    if (recognitionTaskId.value === task.id) recognitionTaskId.value = null
    clearInterval(progressTimer)
    if (timer === progressTimer) timer = undefined
  }
}

function recognizeAnalysis(result: DocxAnalysis): ImportItem[] {
  const { subject, chapter, unit } = resolveTaxonomyDefault(
    appStore.subjects,
    route.query.subjectId,
    route.query.chapterId,
    route.query.unitId,
  )
  const built = buildWordAnalysisImportItems({
    result,
    images: pendingImageOccurrences.value,
    formulas: pendingFormulaOccurrences.value,
    tables: pendingTableOccurrences.value,
    questionTypes: appStore.questionTypes,
    defaultSubjectId: subject?.id ?? '',
    defaultChapterId: chapter?.id ?? '',
    defaultUnitId: unit?.id,
  })
  sourceRecognizedItemCount.value = built.sourceRecognizedItemCount
  omittedItemCount.value = built.omittedItemCount
  if (built.importLimitNotice) {
    importLimitNotice.value = [importLimitNotice.value, built.importLimitNotice].filter(Boolean).join(' ')
  }
  if (built.warningLogs.length) parseLogs.value.push(...built.warningLogs)
  return built.items
}

function prepareReview(analysisResult: DocxAnalysis, request = recognitionRequest) {
  if (!componentActive || request !== recognitionRequest || step.value !== 1) return
  invalidateDuplicateScans()
  draftReady.value = false
  importLimitNotice.value = ''
  sourceRecognizedItemCount.value = 0
  omittedItemCount.value = 0
  clearDuplicateActionRules()
  const { subject, chapter, unit } = resolveTaxonomyDefault(
    appStore.subjects,
    route.query.subjectId,
    route.query.chapterId,
    route.query.unitId,
  )
  items.value = recognizeAnalysis(analysisResult)
  if (!items.value.length) {
    items.value = [{
      id: crypto.randomUUID(), ordinal: 1, selected: true, type: 'short_answer',
      stem: rich(analysisResult.visibleText), options: [], optionIds: [], answer: rich(''), explanation: rich(''),
      subjectId: subject?.id ?? '', chapterId: chapter?.id ?? '', unitId: unit?.id, tagIds: [], resourceRefs: [], status: 'error', ...emptyDuplicateState(),
      diagnostic: '文档中没有识别到可直接拆分的题目，请在这里人工整理后再导入。',
    }]
  }
  sessionTotalCount.value = items.value.length
  result.value = { success: 0, failed: 0, skipped: 0 }
  failedImportItemIds.clear()
  initializeBatchClassification()
  activeItemId.value = items.value[0]?.id ?? null
  items.value.forEach(refreshItemStatus)
  step.value = 2
  draftReady.value = true
  draftDirty.value = true
  clearLastSavedSnapshot()
  preparePostRecognitionDialogs()
}

function prepareExcelReview(excel: ExcelImportAnalysis, request = recognitionRequest) {
  if (!componentActive || request !== recognitionRequest || step.value !== 1) return
  invalidateDuplicateScans()
  draftReady.value = false
  sourceRecognizedItemCount.value = excel.sourceItemCount
  omittedItemCount.value = excel.omittedItemCount
  importLimitNotice.value = excel.warnings.join(' ')
  clearDuplicateActionRules()
  const { subject, chapter, unit } = resolveTaxonomyDefault(
    appStore.subjects,
    route.query.subjectId,
    route.query.chapterId,
    route.query.unitId,
  )
  items.value = buildExcelImportItems({
    excel,
    questionTypes: appStore.questionTypes,
    subjects: appStore.subjects,
    tags: appStore.tags,
    defaults: { subjectId: subject?.id ?? '', chapterId: chapter?.id ?? '', unitId: unit?.id },
  })
  sessionTotalCount.value = items.value.length
  result.value = { success: 0, failed: 0, skipped: 0 }
  failedImportItemIds.clear()
  initializeBatchClassification()
  activeItemId.value = items.value[0]?.id ?? null
  items.value.forEach(refreshItemStatus)
  step.value = 2
  draftReady.value = true
  draftDirty.value = true
  clearLastSavedSnapshot()
  preparePostRecognitionDialogs()
}

function preparePostRecognitionDialogs() {
  const decisions = buildPostRecognitionDecisions(items.value, typeOptions.value, appStore.tags)
  unknownTypeDecisions.value = decisions.unknownTypeDecisions
  legacyTagChoices.value = decisions.legacyTagChoices
  unknownTagDecisions.value = decisions.unknownTagDecisions
  if (unknownTypeDecisions.value.length) {
    unknownTypeDialogOpen.value = true
    return
  }
  continuePostRecognitionSetup()
}

function continuePostRecognitionSetup() {
  if (legacyTagChoices.value.length || unknownTagDecisions.value.length) {
    unknownTagDialogOpen.value = true
    return
  }
  if (importSessionId.value) void autosaveWordImportDraft(true, true)
  startReviewDuplicateScan()
}

async function startExcelRecognition(path: string) {
  if (!selectedExcelSheet.value) {
    ElMessage.warning('请选择需要读取的 Excel 工作表。')
    return
  }
  recognitionRequest += 1
  const request = recognitionRequest
  clearInterval(timer)
  clearPrepareReviewTimer()
  step.value = 1
  progress.value = 6
  clearRecognitionError()
  analysis.value = null
  pendingImageOccurrences.value = []
  pendingFormulaOccurrences.value = []
  pendingTableOccurrences.value = []
  parseLogs.value = ['正在验证 Excel 文件结构、大小与安全边界…']
  const task = startRecognitionProgress()
  const progressTimer = task.interval
  try {
    const started: BeginExcelImportResult = await backend.beginExcelImport(path, selectedExcelSheet.value, task.id)
    if (!componentActive || request !== recognitionRequest || step.value !== 1) return
    importSessionId.value = started.draft.payload.importSessionId ?? null
    parserVersion.value = started.draft.payload.parserVersion
    if (!hasPersistedDraft.value) updatePendingDraftCount(1)
    hasPersistedDraft.value = true
    lastDraftAutosavedAt.value = started.draft.autosavedAt
    if (selectedFile.value) selectedFile.value.size = started.analysis.sourceFileSize
    progress.value = 100
    parseLogs.value.push(
      `已读取工作表“${started.analysis.selectedSheetName}”，表头位于第 ${started.analysis.headerRowNumber} 行`,
    )
    parseLogs.value.push(`识别到 ${started.analysis.sourceItemCount} 行题目数据`)
    for (const warning of started.analysis.warnings) parseLogs.value.push(`提示：${warning}`)
    parseLogs.value.push('Excel 读取完成，正在生成可人工审查的题目草稿')
    preparingReview.value = true
    prepareReviewTimer = setTimeout(() => {
      prepareReviewTimer = undefined
      try {
        prepareExcelReview(started.analysis, request)
      } catch (reason) {
        if (!componentActive || request !== recognitionRequest) return
        step.value = 1
        draftReady.value = false
        showRecognitionError(reason, 'xlsx')
      } finally {
        if (request === recognitionRequest) preparingReview.value = false
      }
    }, 180)
  } catch (reason) {
    if (!componentActive || request !== recognitionRequest || step.value !== 1) return
    if (recognitionWasCancelled(reason)) return
    showRecognitionError(reason, 'xlsx')
  } finally {
    if (recognitionTaskId.value === task.id) recognitionTaskId.value = null
    clearInterval(progressTimer)
    if (timer === progressTimer) timer = undefined
  }
}

const sourceKind = computed(() => selectedFile.value?.kind ?? 'docx')
const sourceFormatLabel = computed(() => sourceKind.value === 'xlsx' ? 'Excel' : 'Word')

function confirmSourceFields(item: ImportItem) {
  item.fieldColumnReview = undefined
  markDuplicateCheckNeeded(item)
}

async function confirmUnknownTypes() {
  if (resolvingUnknownTypes.value) return
  if (unknownTypeDecisions.value.some((decision) => decision.action === 'map' && !decision.mapTo)) {
    ElMessage.warning('请为所有映射项选择一个现有题型')
    return
  }
  for (const decision of unknownTypeDecisions.value) {
    const mappedDefinition = decision.action === 'map'
      ? typeOptions.value.find((definition) => definition.code === decision.mapTo)
      : null
    const behavior = mappedDefinition?.behavior ?? decision.behavior
    const defaults = mappedDefinition?.defaultOptions
      ?? [...new Set(decision.defaultOptionsText.split(/[\n,，、]+/u).map((value) => value.trim()).filter(Boolean))]
    const groupNeedsOptions = items.value.some((item) => (
      item.detectedUnknownTypeName === decision.name
      && !item.options.some((option) => hasMeaningfulRichContent(option))
    ))
    if (decision.action === 'create' && matchesChoiceBehavior(behavior) && groupNeedsOptions && defaults.length < 2) {
      ElMessage.warning(`题型“${decision.name}”使用选择结构，请填写至少两个默认选项，供未带选项的题目使用。`)
      return
    }
  }
  resolvingUnknownTypes.value = true
  const resolvedNames = new Set<string>()
  try {
    for (const decision of unknownTypeDecisions.value) {
      const requestedDefaults = [...new Set(
        decision.defaultOptionsText.split(/[\n,，、]+/u).map((value) => value.trim()).filter(Boolean),
      )]
      const definition = decision.action === 'create'
        ? await appStore.saveQuestionType({
            code: null,
            name: decision.name,
            behavior: decision.behavior,
            aliases: [],
            defaultOptions: matchesChoiceBehavior(decision.behavior) ? requestedDefaults : [],
            isEnabled: true,
          })
        : typeOptions.value.find((candidate) => candidate.code === decision.mapTo)
      if (!definition) throw new Error(`映射目标“${decision.mapTo}”已经不存在，请刷新后重试。`)
      for (const item of items.value) {
        if (item.detectedUnknownTypeName !== decision.name) continue
        item.type = definition.code
        if (!matchesChoiceBehavior(definition.behavior)) {
          item.options = []
          item.optionIds = []
          item.resourceRefs = item.resourceRefs.filter(ref => ref.contentSlot !== 'option')
          if (selectedFile.value?.kind === 'xlsx' && !item.excelAnswerColumnReviewRequired) item.answerReviewRequired = false
        } else if (selectedFile.value?.kind === 'xlsx') {
          const fields = excelChoiceFields(item.options.map(option => option.plainText), item.answer.plainText, definition.code, definition.defaultOptions, definition.behavior === 'single_choice')
          item.options = fields.options.map(excelOptionContent)
          item.optionIds = fields.options.map(() => crypto.randomUUID())
          item.answer = rich(fields.answer)
        } else if (!item.options.some((option) => hasMeaningfulRichContent(option))) {
          if (definition.defaultOptions.length > 0) {
            item.options = definition.defaultOptions.map((option) => rich(option))
            item.optionIds = definition.defaultOptions.map(() => crypto.randomUUID())
          } else if (item.options.length < 2) {
            item.options = [rich(''), rich('')]
            item.optionIds = [crypto.randomUUID(), crypto.randomUUID()]
          }
          item.resourceRefs = item.resourceRefs.filter(ref => ref.contentSlot !== 'option')
        }
        item.detectedUnknownTypeName = null
        item.suggestedBehavior = null
        refreshItemStatus(item)
      }
      resolvedNames.add(decision.name)
    }
    unknownTypeDialogOpen.value = false
    unknownTypeDecisions.value = []
    draftDirty.value = true
    continuePostRecognitionSetup()
    ElMessage.success('来源文件中的新题型已经确认')
  } catch (reason) {
    // 剔除中途抛错前已成功创建/映射的题型，避免重试时重复创建触发重名错误
    if (resolvedNames.size > 0) {
      unknownTypeDecisions.value = unknownTypeDecisions.value.filter(
        (decision) => !resolvedNames.has(decision.name),
      )
      draftDirty.value = true
    }
    ElMessage.error(errorMessage(reason, '新题型处理失败'))
  } finally {
    resolvingUnknownTypes.value = false
  }
}

function chosenLegacyTagNames(choice: LegacyTagChoice) {
  return resolveChosenLegacyTagNames(choice, appStore.tags)
}

async function replaceExcelTags(item: ImportItem) {
  const split = (value: string) => value.split(/\r?\n/u).map(name => name.trim()).filter(Boolean)
  try {
    const { value } = await ElMessageBox.prompt('每行填写一个标签，已有标签会自动匹配。', '填写替代标签', {
      inputType: 'textarea',
      inputValidator: (value: string) => {
        const names = split(value || '')
        return (names.length > 0 && !names.some(tagNameTooLong)) || '请填写标签，每个标签最多 50 字。'
      },
    })
    if (!item.tagColumnReview || !items.value.some(row => row.id === item.id)) return
    confirmTagColumns(item, { label:'手工填写', raw:value, names:split(value), legacyExport:false })
  } catch (reason) {
    if (reason !== 'cancel' && reason !== 'close') ElMessage.error(errorMessage(reason, '替代标签未能保存。'))
  }
}

function confirmTagColumns(item: ImportItem, source?: ExcelTagSource) {
  if (source) {
    const grouped = source.legacyExport ? legacyTagGroups(source.raw, appStore.tags) : source.names
    if (grouped.some(tagNameTooLong)) { ElMessage.warning('标签名称最多 50 字，请填写替代标签。'); return }
    const resolved = resolveExcelTags(grouped, appStore.tags)
    item.tagIds = resolved.tagIds
    item.pendingTagNames = resolved.unknownTagNames
    item.legacyTagText = source.legacyExport && grouped.some(name => name.includes('、')) ? source.raw : undefined
  }
  item.tagColumnReview = undefined
  item.tagSources = undefined
  validateItem(item)
  if (item.pendingTagNames?.length || item.legacyTagText) preparePostRecognitionDialogs()
}

async function confirmUnknownTags() {
  if (legacyTagChoices.value.length) {
    const decisions = new Map(legacyTagChoices.value.map(choice => [choice.name, chosenLegacyTagNames(choice)]))
    for (const item of items.value) {
      if (!item.legacyTagText) continue
      const names = decisions.get(item.legacyTagText)
      if (!names) continue
      const resolved = resolveExcelTags(names, appStore.tags)
      item.tagIds = resolved.tagIds
      item.pendingTagNames = resolved.unknownTagNames
      item.legacyTagText = undefined
      refreshItemStatus(item)
    }
    draftDirty.value = true
    unknownTagDialogOpen.value = false
    preparePostRecognitionDialogs()
    return
  }
  creatingUnknownTags.value = true
  try {
    const selectedKeys = new Set(
      unknownTagDecisions.value
        .filter((decision) => decision.create)
        .map((decision) => decision.name.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')),
    )
    const tagIdByKey = new Map(
      appStore.tags.map((tag) => [tag.name.normalize('NFKC').trim().toLocaleLowerCase('zh-CN'), tag.id]),
    )
    for (const decision of unknownTagDecisions.value.filter((entry) => entry.create)) {
      const normalized = decision.name.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')
      if (tagIdByKey.has(normalized)) continue
      const id = await appStore.createTag(decision.name)
      tagIdByKey.set(normalized, id)
    }
    for (const item of items.value) {
      for (const name of item.pendingTagNames ?? []) {
        const normalized = name.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')
        const id = selectedKeys.has(normalized) ? tagIdByKey.get(normalized) : undefined
        if (id && !item.tagIds.includes(id)) item.tagIds.push(id)
      }
      item.pendingTagNames = []
      refreshItemStatus(item)
    }
    const createdCount = selectedKeys.size
    unknownTagDecisions.value = []
    unknownTagDialogOpen.value = false
    draftDirty.value = true
    if (importSessionId.value) void autosaveWordImportDraft(true, true)
    startReviewDuplicateScan()
    ElMessage.success(createdCount ? `已确认并匹配 ${createdCount} 个新标签` : '未创建新标签，继续题目审查')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, 'Excel 标签确认失败'))
  } finally {
    creatingUnknownTags.value = false
  }
}

onMounted(() => {
  componentActive = true
  startDraftLifecycle()
})

onBeforeUnmount(() => {
  if (recognitionTaskId.value) void backend.cancelBackgroundTask(recognitionTaskId.value).catch(() => undefined)
  componentActive = false
  recognitionRequest += 1
  filePickSequence += 1
  stopDraftLifecycle()
  invalidateDuplicateScans()
  clearInterval(timer)
  clearPrepareReviewTimer()
  ElMessageBox.close()
  resetDuplicateDialog()
})

function addOption(item: ImportItem) {
  ensureImportItemOptionIds(item)
  item.options.push(rich(''))
  item.optionIds.push(crypto.randomUUID())
  markDuplicateCheckNeeded(item)
}

function removeOption(item: ImportItem, index: number) {
  removeImportItemOption(item, index, appStore.questionTypes)
  markDuplicateCheckNeeded(item)
}

function updateOption(item: ImportItem, index: number, content: RichContent) {
  item.options[index] = content
  markDuplicateCheckNeeded(item)
}

function updateDuplicateRichField(
  item: ImportItem,
  field: 'stem' | 'answer' | 'explanation',
  content: RichContent,
) {
  item[field] = content
  markDuplicateCheckNeeded(item)
}

function onTypeChanged(item: ImportItem) {
  applyImportItemTypeChange(item, appStore.questionTypes, selectedFile.value?.kind)
  markDuplicateCheckNeeded(item)
}

function onSubjectChanged(item: ImportItem) {
  const subject = appStore.subjects.find((entry) => entry.id === item.subjectId)
  item.chapterId = subject?.chapters[0]?.id ?? ''
  item.unitId = undefined
  item.unresolvedUnitName = undefined
  validateItem(item)
}

function beginImportExecution(total: number) {
  importExecutionPhase.value = 'checking'
  importExecutionCompleted.value = 0
  importExecutionTotal.value = total
  importExecutionNotice.value = ''
  importCancelRequested.value = false
}

function requestImportCancellation() {
  if (!saving.value || importCancelRequested.value) return
  importCancelRequested.value = true
  importExecutionPhase.value = 'stopping'
  importExecutionNotice.value = '不会中断正在提交的数据库事务；当前批次完成后将保留其余题目。'
  if (duplicateScanRunning.value) cancelDuplicateScan()
}

async function confirmImport() {
  if (!reviewPersistenceAvailable.value) {
    explainDesktopRequirement()
    return
  }
  const selected = items.value.filter((item) => item.selected)
  if (!selected.length) {
    ElMessage.warning('请至少选择一道题目')
    return
  }
  const previousResult = { ...result.value }
  let batchSuccess = 0
  let batchSkipped = 0
  let writeOutcomeUncertain = false
  let restartDuplicateScanAfterSave = false
  const completedIds = new Set<string>()
  const publishResult = () => {
    result.value = {
      success: previousResult.success + batchSuccess,
      failed: failedImportItemIds.size,
      skipped: previousResult.skipped + batchSkipped,
    }
  }

  beginImportExecution(selected.length)
  saving.value = true
  try {
    if (!await awaitInitialDuplicateScan()) {
      ElMessage.warning(importCancelRequested.value
        ? '已停止导入，本次没有写入任何题目。'
        : '重复题检查未完整完成，本次没有写入任何题目；请重试检查后再导入。')
      return
    }
    const validSelected = selected.filter((item) => !itemValidationMessage(item))

    // 编辑题目会使其查重结论失效；完整扫描后的有效结果可直接复用，覆盖时由乐观锁兜底。
    const requiresDuplicateRecheck = validSelected.some((item) => (
      item.duplicateChecking || item.duplicateNeedsCheck || Boolean(item.duplicateCheckError)
    ))
    const duplicateScanSucceeded = !requiresDuplicateRecheck || await scanDuplicates(
      validSelected, undefined, 'full',
    )
    if (!duplicateScanSucceeded) {
      ElMessage.warning(importCancelRequested.value
        ? '已停止导入，本次没有写入任何题目。'
        : '重复题检查未完整完成，本次没有写入任何题目；请重试检查后再导入。')
      return
    }
    if (importCancelRequested.value) {
      ElMessage.info('已停止导入，本次没有写入任何题目。')
      return
    }
    importExecutionPhase.value = 'resolving'
    validSelected.forEach(applyRememberedDuplicateAction)

    for (const item of selected) {
      if (itemValidationMessage(item)) {
        failedImportItemIds.add(item.id)
        refreshItemStatus(item)
        importExecutionCompleted.value += 1
        continue
      }
      if (item.duplicateNeedsCheck || item.duplicateCheckError) {
        failedImportItemIds.add(item.id)
        importExecutionCompleted.value += 1
        continue
      }
      if (item.duplicateKind !== 'none' && !item.duplicateAction) {
        const action = await openDuplicateDialog(item)
        if (!action) {
          ElMessage.info('已取消导入，请先完成重复题处理；尚未写入任何题目。')
          return
        }
      }
      if (importCancelRequested.value) {
        ElMessage.info('已停止导入，本次没有写入任何题目。')
        return
      }
    }

    const requestedOverwriteItems: ImportItem[] = []
    const createItems: ImportItem[] = []
    for (const item of selected) {
      if (itemValidationMessage(item) || item.duplicateNeedsCheck || item.duplicateCheckError) continue
      const resolvedAction = currentDuplicateAction(item)
      if (resolvedAction === 'skip') {
        batchSkipped += 1
        completedIds.add(item.id)
        failedImportItemIds.delete(item.id)
        importExecutionCompleted.value += 1
        continue
      }
      if (resolvedAction === 'overwrite') {
        if (
          !item.duplicateCandidate
          || item.duplicateKind === 'none'
          || item.duplicateCandidate.sourceKind === 'import-item'
        ) {
          failedImportItemIds.add(item.id)
          item.status = 'error'
          item.diagnostic = '原重复题候选已变化或尚未写入题库，请重新选择处理方式。'
          importExecutionCompleted.value += 1
          continue
        }
        requestedOverwriteItems.push(item)
      } else {
        createItems.push(item)
      }
    }

    // 源文件可能包含多行指向同一原题的重复记录，先合并等价覆盖并阻断内容冲突。
    const overwritePlan = planWordImportOverwrites(requestedOverwriteItems, itemDraft)
    if (overwritePlan.conflicts.length) {
      const conflictItemIds = new Set<string>()
      for (const conflict of overwritePlan.conflicts) {
        for (const item of conflict.items) {
          conflictItemIds.add(item.id)
          failedImportItemIds.add(item.id)
          item.status = 'error'
          item.diagnostic = '源文件中有多行准备覆盖同一道原题，但内容不同。请只勾选要保留的一行后再导入。'
        }
      }
      importExecutionCompleted.value += conflictItemIds.size
      batchSkipped = 0
      completedIds.clear()
      result.value = { ...previousResult, failed: failedImportItemIds.size }
      ElMessage.error(`发现 ${overwritePlan.conflicts.length} 组“同一原题、不同内容”的覆盖冲突；为避免误覆盖，本次没有写入。`)
      return
    }

    for (const duplicate of overwritePlan.duplicates) {
      batchSkipped += 1
      completedIds.add(duplicate.item.id)
      failedImportItemIds.delete(duplicate.item.id)
      importExecutionCompleted.value += 1
    }
    publishResult()

    for (const chunk of chunked(overwritePlan.representatives, IMPORT_SAVE_BATCH_SIZE)) {
      if (importCancelRequested.value) break
      importExecutionPhase.value = 'overwriting'
      const operationKey = buildOverwriteOperationKey(chunk, appStore.questionTypes)
      const operationId = overwriteOperationIds.get(operationKey) ?? crypto.randomUUID()
      overwriteOperationIds.set(operationKey, operationId)
      const request = buildOverwriteBatchRequest(chunk, operationId, appStore.questionTypes)
      try {
        const saved = await runIdempotentImportWriteWithNotice(
          () => backend.saveImportedQuestionOverwrites(request),
          `批量覆盖 ${chunk.length} 道题`,
          (message) => { importExecutionNotice.value = message },
        )
        verifyOverwriteBatchResult(chunk, operationId, saved)
        overwriteOperationIds.delete(operationKey)
        for (const item of chunk) {
          batchSuccess += 1
          completedIds.add(item.id)
          failedImportItemIds.delete(item.id)
        }
      } catch (reason) {
        const message = errorMessage(reason, '整批覆盖原题失败，本批事务未部分写入。')
        for (const item of chunk) {
          failedImportItemIds.add(item.id)
          item.status = 'error'
          item.diagnostic = message
        }
        if (reason instanceof ImportWriteUncertainError) {
          writeOutcomeUncertain = true
          importCancelRequested.value = true
          importExecutionPhase.value = 'stopping'
        } else {
          overwriteOperationIds.delete(operationKey)
        }
      } finally {
        importExecutionCompleted.value += chunk.length
        publishResult()
      }
    }

    // 新题与显式保留的重复题携带稳定导入 ID 写入，超时重试天然幂等不产生双份记录。
    for (const chunk of chunked(createItems, IMPORT_SAVE_BATCH_SIZE)) {
      if (importCancelRequested.value) break
      importExecutionPhase.value = 'creating'
      try {
        const drafts = chunk.map(itemDraft)
        const savedIds = await runIdempotentImportWriteWithNotice(
          () => backend.saveImportedQuestions(drafts),
          `批量写入 ${chunk.length} 道新题`,
          (message) => { importExecutionNotice.value = message },
        )
        verifyCreateBatchResult(chunk, savedIds)
        for (const item of chunk) {
          batchSuccess += 1
          completedIds.add(item.id)
          failedImportItemIds.delete(item.id)
        }
      } catch (reason) {
        const message = errorMessage(reason, '整批写入本地题库失败，未自动重试以避免重复保存。')
        for (const item of chunk) {
          failedImportItemIds.add(item.id)
          item.status = 'error'
          item.diagnostic = message
        }
        if (reason instanceof ImportWriteUncertainError) {
          writeOutcomeUncertain = true
          importCancelRequested.value = true
          importExecutionPhase.value = 'stopping'
        }
      } finally {
        importExecutionCompleted.value += chunk.length
        publishResult()
      }
    }

    if (batchSuccess > 0) {
      importExecutionPhase.value = 'refreshing'
      const [bankRefresh, taxonomyRefresh] = await Promise.allSettled([
        withTimeout(
          bankStore.load(),
          IMPORT_REFRESH_TIMEOUT_MS,
          '题库列表刷新超时；题目已经写入，重新进入题库页即可刷新。',
        ),
        withTimeout(
          appStore.refreshTaxonomy(),
          IMPORT_REFRESH_TIMEOUT_MS,
          '学科和章节计数刷新超时；题目已经写入，进入题库页时会再次刷新。',
        ),
      ])
      if (bankRefresh.status === 'rejected') {
        ElMessage.warning(errorMessage(bankRefresh.reason, '题目已经写入，但题库列表暂时无法刷新。'))
      }
      if (taxonomyRefresh.status === 'rejected') {
        ElMessage.warning(errorMessage(taxonomyRefresh.reason, '题目已经写入，但学科和章节计数暂时无法刷新。'))
      } else if (!taxonomyRefresh.value) {
        ElMessage.warning('题目已经写入，但学科和章节计数暂时无法刷新；进入题库页时会再次刷新。')
      }
    }

    publishResult()
    if (batchSuccess > 0 || writeOutcomeUncertain) {
      for (const item of items.value) {
        if (!completedIds.has(item.id) && !itemValidationMessage(item)) markDuplicateCheckNeeded(item)
      }
    }
    importExecutionPhase.value = 'preserving'
    const draftPreserved = await preserveUnfinishedItems(completedIds)
    if (!draftPreserved) {
      if (items.value.length) {
        ElMessage.warning('已完成本批可写入题目的导入，但剩余题目草稿尚未保存，请留在当前页面后重试。')
        return
      }
      step.value = 3
      return
    }
    if (items.value.length) {
      restartDuplicateScanAfterSave = batchSuccess > 0 && !writeOutcomeUncertain
      if (importCancelRequested.value) {
        ElMessage.info(`已停止后续批次；本批成功 ${batchSuccess} 道、跳过 ${batchSkipped} 道，剩余 ${items.value.length} 道已保留。`)
      } else if (batchSuccess + batchSkipped === 0) {
        ElMessage.warning(`本批没有题目写入或跳过；剩余 ${items.value.length} 道已保留，请根据错误提示修复后重试。`)
      } else {
        ElMessage.success(`本批成功 ${batchSuccess} 道、跳过 ${batchSkipped} 道；剩余 ${items.value.length} 道继续审查。`)
      }
      return
    }
    step.value = 3
  } catch (reason) {
    ElMessage.error(errorMessage(reason, 'Word 导入过程中发生错误，未完成的题目仍保留在审查页。'))
  } finally {
    saving.value = false
    importExecutionPhase.value = 'idle'
    importCancelRequested.value = false
    if (restartDuplicateScanAfterSave && componentActive && step.value === 2 && items.value.length) {
      startReviewDuplicateScan()
    }
  }
}

async function skipItem(item: ImportItem) {
  if (saving.value || draftAutosaving.value) return
  try {
    await ElMessageBox.confirm(
      `确定不导入第 ${item.ordinal} 题吗？该题会从本次待处理列表和恢复草稿中移除。`,
      '跳过这道题',
      {
        type: 'warning',
        confirmButtonText: '确认跳过',
        cancelButtonText: '继续保留',
      },
    )
  } catch {
    return
  }

  saving.value = true
  try {
    failedImportItemIds.delete(item.id)
    result.value = {
      ...result.value,
      failed: failedImportItemIds.size,
      skipped: result.value.skipped + 1,
    }
    const draftPreserved = await preserveUnfinishedItems(new Set([item.id]))
    if (!draftPreserved) {
      if (items.value.length) {
        ElMessage.warning('题目已从当前列表移除，但草稿尚未保存，请留在本页并重试保存。')
        return
      }
      step.value = 3
      return
    }
    if (!items.value.length) {
      step.value = 3
      return
    }
    ElMessage.success(`已跳过第 ${item.ordinal} 题，剩余 ${items.value.length} 道继续审查。`)
  } finally {
    saving.value = false
  }
}

function resetState() {
  recognitionRequest += 1
  filePickSequence += 1
  invalidateDuplicateScans()
  clearInterval(timer)
  clearPrepareReviewTimer()
  timer = undefined
  resetDuplicateDialog()
  selectedFile.value = null
  excelSheetNames.value = []
  selectedExcelSheet.value = ''
  pickingFile.value = false
  excelInspectionRunning.value = false
  progress.value = 0
  parseLogs.value = []
  analysis.value = null
  clearRecognitionError()
  importLimitNotice.value = ''
  sourceRecognizedItemCount.value = 0
  omittedItemCount.value = 0
  importSessionId.value = null
  pendingImageOccurrences.value = []
  pendingFormulaOccurrences.value = []
  pendingTableOccurrences.value = []
  parserVersion.value = CURRENT_WORD_IMPORT_PARSER_VERSION
  items.value = []
  activeItemId.value = null
  result.value = { success: 0, failed: 0, skipped: 0 }
  sessionTotalCount.value = 0
  batchSubjectId.value = ''
  batchChapterId.value = ''
  batchUnitId.value = undefined
  batchTagIds.value = []
  failedImportItemIds.clear()
  overwriteOperationIds.clear()
  importExecutionPhase.value = 'idle'
  importExecutionCompleted.value = 0
  importExecutionTotal.value = 0
  importExecutionNotice.value = ''
  importCancelRequested.value = false
  unknownTypeDialogOpen.value = false
  unknownTypeDecisions.value = []
  legacyTagChoices.value = []
  unknownTagDialogOpen.value = false
  unknownTagDecisions.value = []
  resetDraftOnStateReset()
  step.value = 0
}

async function reset() {
  if (recognitionTaskId.value || preparingReview.value) {
    ElMessage.info('文件仍在识别，请等待完成或先点击“取消识别”。')
    return
  }
  if (saving.value || draftAutosaving.value) {
    ElMessage.info('正在保存数据，请稍候再重新选择文件。')
    return
  }

  const hasReview = (step.value === 2 && items.value.length > 0) || hasPersistedDraft.value
  if (hasReview) {
    try {
      await ElMessageBox.confirm(
        '重新选择文件会删除当前批量导入审查草稿，确定继续吗？',
        '删除当前草稿',
        {
          type: 'warning',
          confirmButtonText: '删除并重新选择',
          cancelButtonText: '继续审查',
        },
      )
    } catch {
      return
    }
  }

  if (hasPersistedDraft.value) {
    try {
      await deletePersistedWordImportDraft()
    } catch (reason) {
      ElMessage.error(errorMessage(reason, '本地草稿删除失败，已保留当前页面以避免覆盖数据。'))
      return
    }
  }
  resetState()
}
</script>

<template>
  <section class="page-main word-page">
      <el-alert
        v-if="!desktopAvailable && !isDocumentEntryReview"
        class="browser-runtime-note"
        type="warning"
        :closable="false"
        show-icon
        title="浏览器界面演示不会读取 Word 或 Excel 文件，也不会把识别结果写入真实题库。请安装并打开 Windows 桌面版后执行导入。"
      />

      <div v-if="step === 0 && !isDocumentEntryReview" class="word-entry-mode">
        <div class="tk-segmented" role="tablist" aria-label="录题方式切换">
          <button type="button" role="tab" aria-selected="false" class="tk-segmented__item" @click="navigateEntryMode('/questions/new')">单题精编</button>
          <button type="button" role="tab" aria-selected="false" class="tk-segmented__item" @click="navigateEntryMode('/questions/document')">文档式批量录入</button>
          <button type="button" role="tab" aria-selected="true" class="tk-segmented__item is-active">Word / Excel 导入</button>
        </div>
      </div>

      <div class="import-progress">
        <el-steps :active="step" align-center finish-status="success" class="import-steps">
          <el-step title="选择文件" />
          <el-step title="自动识别" />
          <el-step title="审查分类" />
          <el-step title="导入完成" />
        </el-steps>
        <el-button v-if="step > 0 && step < 3" :disabled="saving || draftAutosaving || Boolean(recognitionTaskId) || preparingReview" @click="reset">重新选择</el-button>
      </div>

      <div v-if="step === 0" class="select-layout">
        <div
          class="upload-zone surface"
          :class="{ 'is-dragging': dragActive, 'is-browser-disabled': !desktopAvailable }"
          @dragover.prevent="desktopAvailable && (dragActive = true)"
          @dragleave.prevent="dragActive = false"
          @drop.prevent="onDrop"
        >
          <div class="upload-icon"><el-icon><UploadFilled /></el-icon></div>
          <template v-if="!desktopAvailable">
            <h2>桌面版才能选择批量导入文件</h2>
            <p>此处保留导入页面供浏览；拖放和文件选择均已关闭，不会模拟识别成功。</p>
            <button type="button" class="file-button" disabled>仅 Windows 桌面版可用</button>
          </template>
          <template v-else-if="recoveryChecking">
            <h2>正在检查未完成草稿…</h2>
            <p>检查完成后即可选择新的 .docx 或 .xlsx 文件。</p>
          </template>
          <template v-else-if="draftReadBlocked">
            <h2>旧草稿暂时无法读取</h2>
            <p>{{ draftReadError }} 为避免覆盖，新的批量导入已暂停。</p>
            <div class="draft-blocked-actions">
              <el-button @click="retryWordImportDraftRecovery">重试读取</el-button>
              <el-button type="danger" plain @click="discardUnreadableWordImportDraft">明确删除旧草稿</el-button>
            </div>
          </template>
          <template v-else-if="!selectedFile">
            <h2>选择批量导入文件</h2>
            <p>支持 Word `.docx` 和 Excel `.xlsx`；最大 100 MB，所有内容只在本机解析</p>
            <div class="file-actions">
              <button type="button" class="file-button" :disabled="recoveryChecking || pickingFile || excelInspectionRunning" @click="chooseNativeFile('docx')">选择 Word 文件</button>
              <button type="button" class="file-button file-button--excel" :disabled="recoveryChecking || pickingFile || excelInspectionRunning" @click="chooseNativeFile('xlsx')">
                {{ excelInspectionRunning ? '正在检查…' : '选择 Excel 文件' }}
              </button>
            </div>
            <el-button text type="primary" :loading="templateCreating" @click="downloadExcelTemplate">下载 Excel 导入模板</el-button>
          </template>
          <template v-else>
            <h2>{{ selectedFile.name }}</h2>
            <p>{{ selectedFile.size ? `${(selectedFile.size / 1024).toFixed(1)} KB` : '等待安全检查' }} · .{{ selectedFile.kind }}</p>
            <div v-if="selectedFile.kind === 'xlsx' && excelSheetNames.length > 1" class="sheet-selector">
              <span>导入工作表</span>
              <el-select v-model="selectedExcelSheet" aria-label="选择 Excel 工作表">
                <el-option v-for="sheet in excelSheetNames" :key="sheet" :label="sheet" :value="sheet" />
              </el-select>
            </div>
            <el-button type="primary" @click="startRecognition">开始离线识别</el-button>
          </template>
        </div>
        <div class="import-guide surface">
          <h3>导入说明</h3>
          <ol>
            <li>自动识别题型、题干、选项、答案和解析</li>
            <li>Word 可保留受支持的图片、表格和公式；Excel 首版读取文字单元格</li>
            <li>逐题检查异常、分类和重复内容</li>
            <li>只导入校验通过的题目，失败项保留草稿</li>
          </ol>
          <div class="warning-banner">旧版 .doc/.xls 或 .xlsm 请先使用 Word、Excel 或 WPS 另存为 .docx/.xlsx。</div>
        </div>
      </div>

      <div v-else-if="step === 1" class="recognition-card surface">
        <div class="document-icon"><el-icon><Document /></el-icon></div>
        <h2>{{ selectedFile?.name }}</h2>
        <p>正在本地解析{{ sourceFormatLabel }}文件，不会上传任何内容。</p>
        <el-progress :percentage="progress" :stroke-width="9" :indeterminate="progress < 100 && !recognitionTask?.total" :show-text="progress === 100 || !!recognitionTask?.total" />
        <p v-if="recognitionTaskId">{{ recognitionCancelRequested && recognitionTask?.cancellable !== false ? '正在停止，当前处理步骤结束后取消…' : recognitionTask?.phase || '等待读取文件…' }}<template v-if="recognitionTask?.total">（{{ recognitionTask.completed }} / {{ recognitionTask.total }}）</template></p>
        <el-button v-if="recognitionTaskId" :disabled="recognitionCancelRequested || recognitionTask?.cancellable === false" @click="cancelRecognition">取消识别</el-button>
        <div v-if="recognitionError" class="warning-banner recognition-error">
          <strong>{{ recognitionError }}</strong>
          <span>{{ recognitionErrorAdvice }}</span>
          <details v-if="recognitionErrorDetail" class="recognition-error-details">
            <summary>查看错误详情</summary>
            <code>{{ recognitionErrorDetail }}</code>
          </details>
          <div class="recognition-error-actions">
            <el-button size="small" @click="copyRecognitionErrorDetails">复制错误详情</el-button>
            <el-button size="small" :disabled="saving || draftAutosaving || Boolean(recognitionTaskId) || preparingReview" @click="reset">重新选择文件</el-button>
          </div>
        </div>
        <div class="parse-log">
          <div v-for="line in parseLogs" :key="line"><span class="status-dot" />{{ line }}</div>
        </div>
      </div>

      <div
        v-else-if="step === 2"
        class="review-layout"
        :class="{ 'is-locked': saving }"
        :inert="saving"
        :aria-busy="saving"
      >
        <div class="review-list surface">
          <div class="review-list__header">
            <div class="review-list__title">
              <strong>待处理 {{ items.length }} 道题</strong>
              <span>
                {{ duplicateScanRunning
                  ? duplicateScanProgressLabel
                  : `${warningCount} 项需要处理` }}
              </span>
            </div>
            <div class="review-list__selection">
              <el-button v-if="duplicateScanRunning" text size="small" @click="cancelDuplicateScan">取消检查</el-button>
              <el-button v-else-if="duplicateRetryCount" text size="small" @click="retryDuplicateChecks">
                重试检查
              </el-button>
              <el-checkbox v-model="allItemsSelected" :indeterminate="selectionIndeterminate">全选</el-checkbox>
              <el-button text size="small" :disabled="selectedCount === 0" @click="selectNone">全不选</el-button>
            </div>
          </div>
          <div v-if="duplicateScanRunning || duplicateScanNotice" class="duplicate-scan-progress">
            <el-progress
              v-if="duplicateScanRunning"
              :percentage="duplicateScanPercentage"
              :show-text="false"
              :stroke-width="4"
            />
            <small v-if="duplicateScanNotice">{{ duplicateScanNotice }}</small>
          </div>
          <div class="batch-classification">
            <div class="batch-classification__heading">
              <strong>批量分类</strong>
              <span>已选 {{ selectedCount }} 道</span>
            </div>
            <div class="batch-classification__fields">
              <el-select v-model="batchSubjectId" size="small" placeholder="选择学科" @change="onBatchSubjectChanged">
                <el-option v-for="subject in appStore.subjects" :key="subject.id" :label="subject.name" :value="subject.id" />
              </el-select>
              <el-select v-model="batchChapterId" @change="batchUnitId = undefined" size="small" placeholder="选择章节">
                <el-option v-for="chapter in batchChapterOptions" :key="chapter.id" :label="chapter.name" :value="chapter.id" />
              </el-select>
              <UnitSelect v-model="batchUnitId" :chapter="batchChapterOptions.find((chapter) => chapter.id === batchChapterId)" size="small" />
            </div>
            <el-button
              class="batch-classification__apply"
              size="small"
              :disabled="selectedCount === 0 || !batchSubjectId || !batchChapterId"
              @click="applyBatchClassification"
            >应用到已选 {{ selectedCount }} 题</el-button>
          </div>
          <div class="batch-tags">
            <div class="batch-tags__heading">
              <strong>批量标签</strong>
              <el-button text size="small" :loading="creatingBatchTag" @click="createBatchTag">新建标签</el-button>
            </div>
            <el-select
              v-model="batchTagIds"
              size="small"
              multiple
              filterable
              collapse-tags
              clearable
              placeholder="选择一个或多个标签"
            >
              <el-option v-for="tag in appStore.tags" :key="tag.id" :label="tag.name" :value="tag.id" />
            </el-select>
            <div class="batch-tags__actions">
              <el-button size="small" :disabled="selectedCount === 0 || !batchTagIds.length" @click="applyBatchTagAction('add')">添加到已选</el-button>
              <el-button size="small" :disabled="selectedCount === 0 || !batchTagIds.length" @click="applyBatchTagAction('remove')">从已选移除</el-button>
            </div>
          </div>
          <div v-if="importLimitNotice" class="warning-banner import-limit-notice">{{ importLimitNotice }}</div>
          <button
            v-for="item in items"
            :key="item.id"
            class="review-item"
            :class="[`is-${item.status}`, { 'is-active': activeItemId === item.id }]"
            @click="activateReviewItem(item)"
            @contextmenu.stop="openItemContextMenu($event, item)"
          >
            <el-checkbox v-model="item.selected" @click.stop />
            <span class="review-item__ordinal">{{ item.sourceRowNumber ? `Excel 第 ${item.sourceRowNumber} 行` : `第 ${item.ordinal} 题` }}</span>
            <div class="review-item__content">
              <strong>{{ questionTypeLabel(item.type, appStore.questionTypes) }}</strong>
              <RichContentView
                v-if="hasMeaningfulRichContent(item.stem)"
                class="review-item__preview"
                :content="item.stem"
              />
              <span v-else class="review-item__empty">未识别到题干</span>
            </div>
            <el-icon v-if="item.status === 'ok'" class="text-success"><CircleCheck /></el-icon>
            <el-icon v-else-if="item.status === 'warning'" class="review-item__warning-icon"><Warning /></el-icon>
            <el-icon v-else class="text-danger"><Warning /></el-icon>
          </button>
        </div>

        <div v-if="activeItem" :key="activeItem.id" class="review-editor surface">
          <FormulaCompatibilityNotice :fields="questionFormulaFields(activeItem, `第 ${activeItem.ordinal} 题 `)" />
          <div v-if="activeItem.diagnostic" :class="activeItem.status === 'error' ? 'warning-banner' : 'info-banner'">
            {{ activeItem.diagnostic }}
          </div>
          <div class="review-meta">
            <div v-if="activeItem.fieldColumnReview">
              <pre>{{ activeItem.fieldColumnReview }}</pre>
              <el-button size="small" @click="confirmSourceFields(activeItem)">已核对，保留当前字段内容</el-button>
            </div>
            <el-form-item label="题型" required>
              <el-select v-model="activeItem.type" @change="onTypeChanged(activeItem)">
                <el-option v-for="type in typeOptions" :key="type.code" :label="type.name" :value="type.code" />
              </el-select>
            </el-form-item>
            <el-form-item label="学科" required>
              <el-select v-model="activeItem.subjectId" @change="onSubjectChanged(activeItem)">
                <el-option v-for="subject in appStore.subjects" :key="subject.id" :label="subject.name" :value="subject.id" />
              </el-select>
            </el-form-item>
            <el-form-item label="章节" required>
              <el-select v-model="activeItem.chapterId" @change="activeItem.unitId = undefined; activeItem.unresolvedUnitName = undefined; validateItem(activeItem)">
                <el-option v-for="chapter in chapterOptions" :key="chapter.id" :label="chapter.name" :value="chapter.id" />
              </el-select>
            </el-form-item>
            <el-form-item label="单元（可选）">
              <UnitSelect v-model="activeItem.unitId" :chapter="chapterOptions.find((chapter) => chapter.id === activeItem?.chapterId)" @change="activeItem.unresolvedUnitName = undefined; validateItem(activeItem)" />
              <el-button v-if="activeItem.unresolvedUnitName" link type="warning" @click="activeItem.unresolvedUnitName = undefined; activeItem.unitId = undefined; validateItem(activeItem)">设为未分单元</el-button>
            </el-form-item>
            <el-form-item label="标签">
              <div v-if="activeItem.tagColumnReview">
                <div>请核对标签原文。超过 50 字的名称请在下方重新选择或忽略。</div>
                <pre>{{ activeItem.tagColumnReview }}</pre>
                <el-button v-for="source in activeItem.tagSources" :key="source.label" :disabled="source.names.some(tagNameTooLong)" size="small" @click="confirmTagColumns(activeItem, source)">采用{{ source.label }}</el-button>
                <el-button size="small" @click="replaceExcelTags(activeItem)">填写替代标签</el-button>
                <el-button size="small" @click="confirmTagColumns(activeItem)">已核对本题标签</el-button>
              </div>
              <el-select v-model="activeItem.tagIds" multiple filterable collapse-tags placeholder="可选">
                <el-option v-for="tag in appStore.tags" :key="tag.id" :label="tag.name" :value="tag.id" />
              </el-select>
            </el-form-item>
          </div>
          <div class="review-field">
            <label>题干</label>
            <RichTextEditor
              :model-value="activeItem.stem"
              :min-height="100"
              toolbar-mode="hidden"
              context-tools
              @update:model-value="updateDuplicateRichField(activeItem, 'stem', $event)"
            />
          </div>
          <div v-if="isChoiceQuestionType(activeItem.type, appStore.questionTypes)" class="review-field">
            <div class="review-field__heading">
              <label>选项</label>
              <el-button v-if="activeItem.type !== 'true_false'" size="small" @click="addOption(activeItem)">添加选项</el-button>
            </div>
            <div v-for="(option, optionIndex) in activeItem.options" :key="activeItem.optionIds[optionIndex] ?? optionIndex" class="review-option">
              <span>{{ String.fromCharCode(65 + optionIndex) }}</span>
              <RichTextEditor
                :model-value="option"
                :min-height="48"
                toolbar-mode="hidden"
                context-tools
                @update:model-value="updateOption(activeItem, optionIndex, $event)"
              />
              <el-button v-if="activeItem.type !== 'true_false'" text type="danger" :disabled="activeItem.options.length <= 2" @click="removeOption(activeItem, optionIndex)">删除</el-button>
            </div>
          </div>
          <div class="review-field">
            <label>答案</label>
            <details v-if="activeItem.answerReviewRequired && activeItem.sourceOptionText" open>
              <summary>{{ sourceKind === 'xlsx' ? '原表选项与答案（请核对列值、分行和标号）' : '原卷内容（请核对标号和答案）' }}</summary>
              <pre style="white-space: pre-wrap; overflow-wrap: anywhere">{{ activeItem.sourceOptionText }}</pre>
            </details>
            <el-button v-if="activeItem.answerReviewRequired" type="warning" link @click="activeItem.answerReviewRequired = false; activeItem.excelAnswerColumnReviewRequired = false; markDuplicateCheckNeeded(activeItem)">已对照原题核对答案</el-button>
            <RichTextEditor
              :model-value="activeItem.answer"
              :min-height="70"
              toolbar-mode="hidden"
              context-tools
              @update:model-value="updateDuplicateRichField(activeItem, 'answer', $event)"
            />
          </div>
          <div class="review-field">
            <label>解析</label>
            <RichTextEditor
              :model-value="activeItem.explanation"
              :min-height="70"
              toolbar-mode="hidden"
              context-tools
              @update:model-value="updateDuplicateRichField(activeItem, 'explanation', $event)"
            />
          </div>
          <div v-if="activeItem.duplicateKind !== 'none'" class="duplicate-row">
            <span>
              检测到{{ activeItem.duplicateKind === 'exact' ? '完全重复' : '疑似重复' }}题目
              <b v-if="activeItem.duplicateCandidate"> · {{ activeItem.duplicateCandidate.similarityPercent }}%</b>
            </span>
            <el-button
              size="small"
              :disabled="!canOpenWordImportDuplicateDialog(activeItem, duplicateScanRunning)"
              @click="openDuplicateDialog(activeItem)"
            >
              {{ activeItem.duplicateAction ? `已选择：${duplicateActionLabels[activeItem.duplicateAction]}` : '选择处理方式' }}
            </el-button>
          </div>
          <el-button class="remove-item" text type="danger" :icon="Delete" @click="skipItem(activeItem)">明确跳过并移出这道题</el-button>
        </div>
      </div>

      <div v-else class="result-card surface">
        <div class="result-icon"><el-icon><CircleCheck /></el-icon></div>
        <h2>导入任务已完成</h2>
        <p>本次待处理题目已全部写入题库或由你明确跳过。</p>
        <div class="result-metrics">
          <div><strong>{{ result.success }}</strong><span>成功</span></div>
          <div><strong>{{ result.skipped }}</strong><span>主动跳过</span></div>
          <div><strong class="text-danger">{{ result.failed }}</strong><span>失败</span></div>
        </div>
        <div v-if="hasPersistedDraft && staleDraftCleanupError" class="warning-banner stale-draft-cleanup-notice" role="alert">
          <span>{{ staleDraftCleanupError }}</span>
          <el-button size="small" type="warning" plain :loading="draftAutosaving" @click="retryCleanupPersistedDraft">重试清理旧草稿</el-button>
        </div>
        <div class="result-actions">
          <el-button @click="reset">继续导入</el-button>
          <el-button type="primary" @click="$router.push('/questions')">查看题库</el-button>
        </div>
      </div>

      <footer v-if="step === 2" class="review-footer">
        <div class="review-footer__summary">
          <span v-if="saving">
            本批执行 {{ importExecutionCompleted }} / {{ importExecutionTotal }} · 已完成项会从恢复草稿中移除
          </span>
          <span v-else>已处理 {{ sessionProcessedCount }} / {{ sessionTotalCount }} · 待处理 {{ items.length }} · 本批已选 {{ selectedCount }}</span>
          <div v-if="saving" class="review-footer__execution" aria-live="polite">
            <el-progress :percentage="importExecutionPercentage" :show-text="false" :stroke-width="4" />
            <small>{{ importExecutionLabel }}</small>
            <small v-if="importExecutionNotice">{{ importExecutionNotice }}</small>
          </div>
          <small>本次累计：成功 {{ result.success }}，跳过 {{ result.skipped }}，失败待修复 {{ result.failed }}</small>
          <small v-if="!desktopAvailable && isDocumentEntryReview" class="browser-demo-note">浏览器演示：导入结果仅保存在当前浏览器中，不会写入桌面版题库。</small>
          <small v-if="draftAutosaving">正在保存本地草稿…</small>
          <small v-else-if="lastDraftAutosavedAt">草稿已于 {{ new Date(lastDraftAutosavedAt).toLocaleTimeString('zh-CN') }} 保存</small>
          <small v-else>每 60 秒自动保存到本地数据库</small>
        </div>
        <div>
          <el-button :loading="draftAutosaving" :disabled="saving || !reviewPersistenceAvailable" @click="saveDraftManually">保存草稿</el-button>
          <el-button
            v-if="importCanCancel"
            type="danger"
            plain
            :disabled="importCancelRequested"
            @click="requestImportCancellation"
          >{{ importCancelRequested ? '正在停止' : '停止后续批次' }}</el-button>
          <el-button
            type="primary"
            :loading="saving"
            :disabled="saving || selectedCount === 0 || duplicateScanRunning || draftAutosaving || !reviewPersistenceAvailable"
            @click="confirmImport"
          >{{ `导入本批 ${selectedCount} 题` }}</el-button>
        </div>
      </footer>
  </section>

  <el-dialog
    v-model="unknownTypeDialogOpen"
    title="发现尚未配置的题型"
    width="820px"
    :show-close="false"
    :close-on-click-modal="false"
    :close-on-press-escape="false"
  >
      <el-alert
        type="warning"
        :closable="false"
        show-icon
        title="来源文件中的题型名称没有对应题型。请确认是创建新题型，还是映射到已有题型。软件不会擅自添加。"
      />
      <div class="unknown-types-table">
        <div v-for="decision in unknownTypeDecisions" :key="decision.name" class="unknown-type-row">
          <div><strong>{{ decision.name }}</strong><small>识别到 {{ decision.count }} 道题</small></div>
          <el-radio-group v-model="decision.action">
            <el-radio-button value="create">添加为新题型</el-radio-button>
            <el-radio-button value="map">映射到已有题型</el-radio-button>
          </el-radio-group>
          <el-select v-if="decision.action === 'create'" v-model="decision.behavior" aria-label="基础答题结构">
            <el-option label="单选结构" value="single_choice" />
            <el-option label="多选结构" value="multiple_choice" />
            <el-option label="填写答案结构" value="fill_blank" />
            <el-option label="开放作答结构" value="open_response" />
          </el-select>
          <el-select v-else v-model="decision.mapTo" filterable aria-label="映射到已有题型">
            <el-option v-for="type in typeOptions" :key="type.code" :label="type.name" :value="type.code" />
          </el-select>
          <el-input
            v-if="decision.action === 'create' && matchesChoiceBehavior(decision.behavior)"
            v-model="decision.defaultOptionsText"
            class="unknown-type-defaults"
            type="textarea"
            :rows="2"
            placeholder="每行一个默认选项；例如：正确、错误"
          />
        </div>
      </div>
      <template #footer>
        <el-button type="primary" :loading="resolvingUnknownTypes" @click="confirmUnknownTypes">
          确认并进入题目审查
        </el-button>
      </template>
  </el-dialog>

  <el-dialog
    v-model="unknownTagDialogOpen"
    :title="legacyTagChoices.length ? '确认旧表标签的含义' : '发现尚未配置的标签'"
    width="680px"
    :show-close="false"
    :close-on-click-modal="false"
    :close-on-press-escape="false"
  >
      <div v-for="choice in legacyTagChoices" :key="choice.name" class="unknown-tags-table">
        <p>原单元格“{{ choice.name }}”包含可合并的已有标签。</p>
        <el-radio-group v-model="choice.split" :aria-label="choice.name">
          <el-radio :value="false">沿用已有分组：{{ legacyTagGroups(choice.name, appStore.tags).join(" / ") }}</el-radio>
          <el-radio :value="true">按顿号拆分为多个标签</el-radio>
          <el-radio v-if="choice.cuts" value="custom">自选分隔位置</el-radio>
        </el-radio-group>
        <el-checkbox-group v-if="choice.split === 'custom'" v-model="choice.cuts" aria-label="标签分隔位置">
          <el-checkbox v-for="(part, i) in choice.name.split('、').slice(0, -1)" :key="i" :value="i + 1">在“{{ part }}”后拆分</el-checkbox>
        </el-checkbox-group>
        <p v-if="choice.split === 'custom'">所选标签 {{ chosenLegacyTagNames(choice).join(' / ') }}</p>
      </div>
      <el-alert
        v-if="!legacyTagChoices.length"
        type="info"
        :closable="false"
        show-icon
        title="Excel 中的部分标签尚未存在于题库。勾选后将创建并关联；取消勾选则忽略该标签。"
      />
      <div v-if="!legacyTagChoices.length" class="unknown-tags-table">
        <el-checkbox
          v-for="decision in unknownTagDecisions"
          :key="decision.name"
          v-model="decision.create"
          border
        >
          {{ decision.name }}（{{ decision.count }} 道题）
        </el-checkbox>
      </div>
      <template #footer>
        <el-button type="primary" :loading="creatingUnknownTags" @click="confirmUnknownTags">
          {{ legacyTagChoices.length ? '确认标签含义' : '确认并进入题目审查' }}
        </el-button>
      </template>
  </el-dialog>

  <el-dialog
    v-model="duplicateDialogOpen"
    :title="duplicateDialogItem?.duplicateKind === 'exact' ? '发现完全重复题目' : '发现疑似重复题目'"
    width="760px"
    :close-on-click-modal="false"
    @closed="onDuplicateDialogClosed"
  >
      <template v-if="duplicateDialogItem?.duplicateCandidate">
        <div class="duplicate-warning">
          <el-icon><Warning /></el-icon>
          系统根据题干、选项和答案判断为
          <b>{{ duplicateDialogItem.duplicateKind === 'exact' ? '完全重复' : '疑似重复' }}</b>，请决定如何处理。
        </div>
        <div class="duplicate-compare">
          <article>
            <header><strong>正在保存的题目</strong><el-tag size="small">新题</el-tag></header>
            <QuestionStemSummary
              class="duplicate-compare__stem"
              :content="duplicateDialogItem.stem"
              :lines="3"
            />
            <small>答案：{{ duplicateDialogItem.answer.plainText }}</small>
          </article>
          <article>
            <header>
              <strong>{{ duplicateCandidateIsImportItem ? '本批中较早的题目' : '题库中的相似题' }}</strong>
              <el-tag size="small" type="warning">
                {{ duplicateDialogItem.duplicateKind === 'exact' ? '完全重复' : `相似度 ${duplicateDialogItem.duplicateCandidate.similarityPercent}%` }}
              </el-tag>
            </header>
            <QuestionStemSummary
              class="duplicate-compare__stem"
              :content="duplicateExistingQuestion?.stem"
              :text="duplicateDialogItem.duplicateCandidate.stemPreview"
              :lines="3"
            />
            <small v-if="duplicateExistingQuestion">答案：{{ duplicateExistingQuestion.answer.plainText }}</small>
            <small v-else>
              {{ questionTypeLabel(duplicateDialogItem.duplicateCandidate.type, appStore.questionTypes) }} ·
              {{ duplicateDialogItem.duplicateCandidate.subjectName }} / {{ duplicateDialogItem.duplicateCandidate.chapterName }}
            </small>
          </article>
        </div>
        <el-checkbox v-model="applyActionToSameKind" class="duplicate-apply-all">
          对本次批量导入中同为“{{ duplicateDialogItem.duplicateKind === 'exact' ? '完全重复' : '疑似重复' }}”的题目应用相同处理
        </el-checkbox>
      </template>
      <template #footer>
        <el-button @click="commitDuplicateAction('skip')">跳过此题</el-button>
        <el-button v-if="!duplicateCandidateIsImportItem" @click="commitDuplicateAction('overwrite')">覆盖原题</el-button>
        <el-button type="primary" @click="commitDuplicateAction('keep')">继续保留</el-button>
      </template>
  </el-dialog>

  <AppContextMenu
    v-model="contextMenuOpen"
    :x="contextMenuX"
    :y="contextMenuY"
    :title="contextMenuTitle"
    :items="contextMenuItems"
    @select="handleItemContextAction"
  />
</template>

<style scoped>
.word-page {
  position: relative;
  display: flex;
  flex-direction: column;
}

.browser-runtime-note {
  margin-bottom: 14px;
}

.unknown-types-table { display: grid; gap: 12px; margin-top: 16px; }
.unknown-type-row { display: grid; grid-template-columns: minmax(130px, 1fr) auto 220px; align-items: center; gap: 14px; padding: 14px; border: 1px solid var(--tk-border-base); border-radius: var(--tk-radius-sm); }
.unknown-type-row > div:first-child { display: grid; gap: 4px; }
.unknown-type-defaults { grid-column: 3; }
.unknown-type-row small { color: var(--tk-ink-muted); }
.unknown-tags-table { margin-top: 16px; display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
.unknown-tags-table :deep(.el-checkbox) { width: 100%; margin: 0; }

.import-progress {
  margin: 0 0 18px;
  padding: 14px 20px;
  display: flex;
  align-items: center;
  gap: 16px;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-surface);
}

.import-steps {
  min-width: 0;
  flex: 1;
}

.select-layout {
  min-height: 0;
  flex: 1;
  display: grid;
  grid-template-columns: minmax(500px, 1fr) 310px;
  gap: 16px;
}

.upload-zone {
  min-height: 440px;
  padding: 50px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  border: 2px dashed var(--tk-border-strong);
  text-align: center;
}

.upload-zone.is-dragging {
  border-color: var(--tk-brand-500);
  background: var(--tk-brand-50);
}

.upload-zone.is-browser-disabled {
  border-color: var(--tk-warning-border);
  background: var(--tk-warning-soft);
}

.upload-icon,
.document-icon {
  width: 64px;
  height: 64px;
  display: grid;
  place-items: center;
  border-radius: 18px;
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: 30px;
}

.upload-zone h2,
.recognition-card h2,
.result-card h2 {
  margin: 18px 0 7px;
  color: var(--tk-ink-primary);
  font-size: 18px;
}

.upload-zone p,
.recognition-card p,
.result-card p {
  margin: 0 0 18px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.file-button {
  padding: 9px 15px;
  border: 0;
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-btn);
  color: #ffffff;
  cursor: pointer;
  font-size: var(--tk-text-xs);
  font-weight: 500;
  transition: background-color var(--tk-dur-fast) ease;
}

.file-button:hover:not(:disabled) {
  background: var(--tk-brand-btn-hover);
}

.file-actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 10px;
}

.file-button--excel {
  background: var(--tk-success-btn);
}

.file-button--excel:hover:not(:disabled) {
  background: var(--tk-success-btn-hover);
}

.file-button:disabled {
  cursor: not-allowed;
  opacity: .55;
}

.sheet-selector {
  width: min(420px, 100%);
  margin: 0 0 18px;
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  align-items: center;
  gap: 10px;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
}

.sheet-selector :deep(.el-select) {
  width: 100%;
}

.file-button input {
  display: none;
}

.draft-blocked-actions {
  display: flex;
  gap: 8px;
}

.import-guide {
  padding: 22px;
}

.import-guide h3 {
  margin: 0 0 16px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
}

.import-guide ol {
  margin: 0 0 18px;
  padding-left: 20px;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  line-height: 2.1;
}

.recognition-card {
  width: min(760px, 90%);
  margin: 20px auto;
  padding: 56px 70px;
  text-align: center;
}

.recognition-card .document-icon {
  margin: 0 auto;
}

.parse-log {
  margin-top: 24px;
  padding: 15px;
  display: grid;
  gap: 9px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  text-align: left;
}

.recognition-error {
  margin-top: 18px;
  display: grid;
  justify-items: center;
  gap: 8px;
}

.recognition-error span {
  line-height: 1.6;
}

.recognition-error-details {
  width: min(100%, 620px);
  text-align: left;
}

.recognition-error-details summary {
  cursor: pointer;
}

.recognition-error-details code {
  display: block;
  margin-top: 8px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.recognition-error-actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 8px;
}

.parse-log div {
  display: flex;
  align-items: center;
  gap: 9px;
}

.review-layout {
  min-height: 0;
  flex: 1;
  padding-bottom: 82px;
  display: grid;
  grid-template-columns: 330px minmax(480px, 1fr);
  gap: 12px;
}

.review-layout.is-locked {
  pointer-events: none;
  opacity: .78;
}

.review-list,
.review-editor {
  min-height: 0;
  overflow: auto;
}

.review-list__header {
  min-height: 58px;
  padding: 0 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-bottom: 1px solid var(--tk-border-subtle);
  font-size: var(--tk-text-xs);
}

.review-list__title {
  display: grid;
  gap: 3px;
}

.review-list__title > span {
  color: var(--tk-warning);
}

.review-list__selection {
  display: flex;
  align-items: center;
  gap: 3px;
}

.review-list__selection :deep(.el-checkbox__label) {
  padding-left: 5px;
  font-size: var(--tk-text-xs);
}

.duplicate-scan-progress {
  padding: 0 14px 8px;
  display: grid;
  gap: 5px;
  color: var(--tk-warning);
}

.duplicate-scan-progress small {
  line-height: 1.35;
}

.batch-classification,
.batch-tags {
  margin: 10px 8px 8px;
  padding: 10px;
  display: grid;
  gap: 8px;
  border: 1px solid var(--tk-brand-200);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-50);
}

.batch-classification__heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-xs);
}

.batch-classification__heading span {
  color: var(--tk-ink-muted);
  font-size: 11px;
}

.batch-classification__fields {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  gap: 7px;
}

.batch-classification__fields :deep(.el-select) {
  width: 100%;
}

.batch-classification__apply {
  width: 100%;
}

.batch-tags__heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-xs);
}

.batch-tags > :deep(.el-select) {
  width: 100%;
}

.batch-tags__actions {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  gap: 7px;
}

.batch-tags__actions .el-button {
  width: 100%;
  margin: 0;
}

.import-limit-notice {
  margin: 10px;
  font-size: 10px;
  line-height: 1.6;
}

.review-item {
  width: calc(100% - 16px);
  min-height: 76px;
  margin: 6px 8px;
  padding: 11px 12px;
  display: grid;
  grid-template-columns: 22px 58px minmax(0, 1fr) 18px;
  align-items: start;
  gap: 8px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-surface);
  text-align: left;
  transition: border-color var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease;
}

.review-item:hover,
.review-item.is-active {
  border-color: var(--tk-brand-300);
  background: var(--tk-bg-selected);
}

.review-item.is-warning {
  border-left: 3px solid var(--tk-warning);
}

.review-item.is-error {
  border-left: 3px solid var(--tk-danger);
}

.review-item__warning-icon {
  color: var(--tk-warning);
}

.review-item__ordinal {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-variant-numeric: tabular-nums;
}

.review-item__content {
  min-width: 0;
  display: grid;
  gap: 5px;
}

.review-item__content strong {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
}

.review-item__preview {
  overflow: hidden;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.5;
  display: -webkit-box;
  max-height: 3em;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
}

.review-item__preview :deep(p) {
  display: inline;
  margin: 0;
}

.review-item__preview :deep(.katex) {
  font-size: 1em;
}

.review-item__empty {
  overflow: hidden;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.review-editor {
  padding: 18px;
}

.review-meta {
  margin-top: 12px;
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px;
}

.review-meta :deep(.el-form-item) {
  margin-bottom: 2px;
}

.review-meta :deep(.el-select) {
  width: 100%;
}

.review-field {
  margin-top: 14px;
}

.review-field label {
  margin-bottom: 7px;
  display: block;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.review-field__heading {
  margin-bottom: 7px;
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.review-field__heading label {
  margin-bottom: 0;
}

.review-option {
  margin-bottom: 8px;
  display: grid;
  grid-template-columns: 28px minmax(0, 1fr) 46px;
  align-items: center;
  gap: 8px;
}

.review-option > span {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  font-weight: 700;
}

.duplicate-row {
  margin-top: 12px;
  padding: 10px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border: 1px solid var(--tk-warning-border);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
  font-size: var(--tk-text-xs);
}

.duplicate-warning {
  padding: 12px 14px;
  display: flex;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--tk-warning-border);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
  font-size: var(--tk-text-sm);
}

.duplicate-compare {
  margin-top: 14px;
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 12px;
}

.duplicate-compare article {
  min-height: 150px;
  padding: 16px;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-surface);
}

.duplicate-compare header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.duplicate-compare__stem {
  margin: 16px 0;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
  font-weight: 600;
  line-height: 1.7;
}

.duplicate-compare small {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.7;
}

.duplicate-apply-all {
  margin-top: 14px;
}

.remove-item {
  margin-top: 8px;
}

.review-footer {
  position: absolute;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 3;
  min-height: 74px;
  padding: 0 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-top: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-glass);
  backdrop-filter: blur(10px);
  box-shadow: 0 -6px 20px rgb(15 23 42 / 6%);
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
}

.review-footer > div:last-child {
  display: flex;
  gap: 8px;
}

.review-footer__summary {
  display: grid;
  gap: 3px;
}

.review-footer__summary small {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.review-footer__execution {
  width: min(520px, 48vw);
  display: grid;
  grid-template-columns: minmax(150px, 240px) auto;
  align-items: center;
  gap: 3px 10px;
}

.review-footer__execution .el-progress {
  width: 100%;
}

.review-footer__execution small:last-child:not(:first-of-type) {
  grid-column: 1 / -1;
  color: var(--tk-warning);
}

.review-footer__summary .browser-demo-note {
  color: var(--tk-warning);
}

.result-card {
  width: min(760px, 90%);
  margin: 20px auto;
  padding: 52px 64px;
  text-align: center;
}

.result-icon {
  width: 76px;
  height: 76px;
  margin: 0 auto;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--tk-success-soft);
  color: var(--tk-success);
  font-size: 40px;
}

.result-metrics {
  margin: 26px 0;
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-subtle);
}

.result-metrics div {
  padding: 16px;
  display: grid;
  gap: 4px;
}

.result-metrics strong {
  color: var(--tk-brand-600);
  font-size: 26px;
  font-variant-numeric: tabular-nums;
}

.result-metrics strong.text-danger {
  color: var(--tk-danger);
}

.result-metrics strong.text-success {
  color: var(--tk-success);
}

.result-metrics strong.text-warning {
  color: var(--tk-warning);
}

.result-metrics span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.result-actions {
  display: flex;
  justify-content: center;
  gap: 10px;
}

.stale-draft-cleanup-notice {
  margin: 0 0 18px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  text-align: left;
}

.word-entry-mode {
  margin-bottom: 14px;
  display: flex;
  justify-content: center;
}
</style>

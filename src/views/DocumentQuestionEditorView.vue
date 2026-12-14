<script setup lang="ts">
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
} from 'vue'
import { onBeforeRouteLeave, useRouter } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import {
  Brush,
  DocumentAdd,
  Grid,
  Operation,
  Picture,
  RefreshLeft,
  RefreshRight,
  Search,
  Setting,
} from '@element-plus/icons-vue'
import DocumentEntryTemplateDialog from '../components/DocumentEntryTemplateDialog.vue'
import RichTextEditor from '../components/RichTextEditor.vue'
import FormulaCompatibilityNotice from '../components/FormulaCompatibilityNotice.vue'
import { backend } from '../services/backend'
import { registerCloseGuard } from '../services/closeProtection'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import { useQuestionBankStore } from '../stores/questionBank'
import {
  type DocumentEntryTemplate,
  type DocumentQuestionDraftItem,
  type FreeDocumentQuestionDraftPayload,
  type QuestionDraft,
  type RichContent,
  type WordImportDraftItem,
  type WordImportDraftPayload,
} from '../types/domain'
import { clonePlain } from '../utils/clonePlain'
import { reconcileQuestionResourceRefs } from '../utils/questionResourceRefs'
import {
  DOCUMENT_ENTRY_PARSER_VERSION,
  DOCUMENT_ENTRY_SOURCE_FILE_NAME,
  recognizeLabeledQuestionDocument,
  type DocumentTemplateRecognitionResult,
} from '../utils/documentTemplateRecognition'
import {
  buildDocumentEntryTemplateExample,
  convertDocumentEntryMarkers,
  systemDocumentEntryTemplate,
} from '../utils/documentEntryTemplates'
import {
  emptyRichContent,
  plainTextLinesRichContent,
} from '../utils/richContent'
import { resolveTaxonomyDefault } from '../utils/taxonomyDefaults'
import { questionTypeLabel } from '../utils/questionTypes'
import {
  hasVisibleModalOverlay,
  hasVisiblePopper,
  isEventInsideModal,
  resolveEventTargetElement,
} from '../utils/modalGuard'

type EditorCommand =
  | 'undo'
  | 'redo'
  | 'bold'
  | 'italic'
  | 'underline'
  | 'strike'
  | 'superscript'
  | 'subscript'
  | 'bulletList'
  | 'orderedList'
  | 'clearFormat'
  | 'image'
  | 'table'
  | 'formula'

interface EditorHandle {
  execute(command: EditorCommand): boolean
  focus(): boolean | void
}

const router = useRouter()
const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const source = ref<RichContent>(emptyRichContent())
const ready = ref(false)
const dirty = ref(false)
const savingDraft = ref(false)
const recognizing = ref(false)
const leavingToReview = ref(false)
const hasPersistedDraft = ref(false)
const lastAutosavedAt = ref<number | null>(null)
const pageScale = ref(75)
const workspace = ref<HTMLElement | null>(null)
const sourceEditor = ref<EditorHandle | null>(null)
const activeFormat = ref<Record<string, boolean>>({})
const searchExpanded = ref(false)
const searchKeyword = ref('')
const searchInput = ref<HTMLInputElement | null>(null)
const lastRecognition = ref<DocumentTemplateRecognitionResult | null>(null)
const entryTemplates = ref<DocumentEntryTemplate[]>([])
const activeEntryTemplate = ref<DocumentEntryTemplate>(systemDocumentEntryTemplate())
const templateDialogOpen = ref(false)
let autosaveTimer: ReturnType<typeof setInterval> | undefined
let lastAutosavedSnapshot: string | null = null
let activeAutosave: Promise<boolean> | null = null
let unregisterCloseGuard: (() => void) | undefined
let unmounted = false

const sourceCharacterCount = computed(() => source.value.plainText.length)
const sourceLineCount = computed(() => {
  const document = source.value.document as {
    type?: unknown
    content?: Array<{ content?: Array<{ type?: unknown; text?: unknown }> }>
  } | undefined
  if (source.value.schemaVersion !== 2 || document?.type !== 'doc' || !document.content?.length) {
    return source.value.plainText ? source.value.plainText.split(/\r?\n/u).length : 1
  }
  return document.content.reduce((total, node) => (
    total + 1 + (node.content ?? []).reduce((breaks, child) => {
      if (child.type === 'hardBreak') return breaks + 1
      if (child.type === 'text' && typeof child.text === 'string') {
        return breaks + (child.text.match(/\r\n|\r|\n/gu)?.length ?? 0)
      }
      return breaks
    }, 0)
  ), 0)
})
const recognitionErrorCount = computed(() => (
  (lastRecognition.value?.globalIssues.filter((issue) => issue.severity === 'error').length ?? 0)
  + (lastRecognition.value?.questions.reduce(
    (sum, question) => sum + question.issues.filter((issue) => issue.severity === 'error').length,
    0,
  ) ?? 0)
))
const recognitionWarningCount = computed(() => (
  (lastRecognition.value?.globalIssues.filter((issue) => issue.severity === 'warning').length ?? 0)
  + (lastRecognition.value?.questions.reduce(
    (sum, question) => sum + question.issues.filter((issue) => issue.severity === 'warning').length,
    0,
  ) ?? 0)
))

const templateExample = computed(() => (
  buildDocumentEntryTemplateExample(activeEntryTemplate.value.config)
))
const templateOptions = computed(() => {
  const options = [...entryTemplates.value]
  if (!options.some((template) => template.id === activeEntryTemplate.value.id)) {
    options.unshift({
      ...clonePlain(activeEntryTemplate.value),
      name: `${activeEntryTemplate.value.name}（草稿快照）`,
    })
  }
  return options
})

function payloadSnapshot(): FreeDocumentQuestionDraftPayload {
  return {
    schemaVersion: 3,
    templateId: activeEntryTemplate.value.id,
    templateNameSnapshot: activeEntryTemplate.value.name,
    templateConfigSnapshot: clonePlain(activeEntryTemplate.value.config),
    source: clonePlain(source.value),
  }
}

function serializePayload() {
  return JSON.stringify(payloadSnapshot())
}

function updatePendingDraftCount(delta: number) {
  appStore.pendingDraftCount = Math.max(0, appStore.pendingDraftCount + delta)
}

function touch() {
  if (!ready.value) return
  dirty.value = true
  lastRecognition.value = null
}

function appendLabeledField(lines: string[], label: string, value: string) {
  const parts = value.split(/\r?\n/u)
  lines.push(`${label}${parts[0] ?? ''}`)
  lines.push(...parts.slice(1))
}

function legacyItemsToFreeDocument(items: readonly DocumentQuestionDraftItem[]) {
  const lines: string[] = []
  for (const [index, item] of items.entries()) {
    if (index) lines.push('')
    lines.push(`题型：${questionTypeLabel(item.payload.type, appStore.questionTypes)}`)
    appendLabeledField(lines, '题目：', item.payload.stem.plainText)
    item.payload.options.forEach((option, optionIndex) => {
      appendLabeledField(
        lines,
        `${String.fromCharCode(65 + optionIndex)}. `,
        option.content.plainText,
      )
    })
    appendLabeledField(lines, '答案：', item.payload.answer.plainText)
    if (item.payload.explanation.plainText) {
      appendLabeledField(lines, '解析：', item.payload.explanation.plainText)
    }
  }
  return plainTextLinesRichContent(lines)
}

async function persistLatestDraft() {
  savingDraft.value = true
  try {
    while (ready.value && dirty.value) {
      const payload = payloadSnapshot()
      const snapshot = JSON.stringify(payload)
      if (snapshot !== lastAutosavedSnapshot) {
        const record = await backend.saveDocumentQuestionDraft(payload)
        if (!hasPersistedDraft.value) updatePendingDraftCount(1)
        hasPersistedDraft.value = true
        lastAutosavedAt.value = record.autosavedAt
        lastAutosavedSnapshot = snapshot
      }
      // A completed write only acknowledges its own snapshot. Keep writing
      // changes made while it was pending before navigation/close can proceed.
      dirty.value = serializePayload() !== snapshot
    }
    return true
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '自由录题文档保存失败，请检查本地数据库。'))
    return false
  } finally {
    savingDraft.value = false
  }
}

async function autosave(showSuccess = false) {
  if (!ready.value || leavingToReview.value) return true
  if (!activeAutosave && dirty.value) activeAutosave = persistLatestDraft()
  const operation = activeAutosave
  try {
    const saved = operation ? await operation : true
    if (saved && showSuccess) ElMessage.success('自由录题文档已保存到 SQLite')
    return saved
  } finally {
    if (activeAutosave === operation) activeAutosave = null
  }
}

async function deletePersistedDraft() {
  if (activeAutosave && !await activeAutosave) throw new Error('草稿尚未保存，不能清理')
  await backend.deleteDocumentQuestionDraft()
  if (hasPersistedDraft.value) updatePendingDraftCount(-1)
  hasPersistedDraft.value = false
  lastAutosavedAt.value = null
  lastAutosavedSnapshot = null
}

async function loadEntryTemplates() {
  try {
    const templates = await backend.listDocumentEntryTemplates()
    entryTemplates.value = templates.length ? templates : [systemDocumentEntryTemplate()]
  } catch (reason) {
    entryTemplates.value = [systemDocumentEntryTemplate()]
    ElMessage.warning(errorMessage(reason, '读取录题模板失败，本次将使用系统默认模板。'))
  }
  activeEntryTemplate.value = clonePlain(
    entryTemplates.value.find((template) => template.isDefault)
      ?? entryTemplates.value[0]
      ?? systemDocumentEntryTemplate(),
  )
}

function updateTemplateList(template: DocumentEntryTemplate) {
  if (template.isDefault) {
    entryTemplates.value = entryTemplates.value.map((item) => ({
      ...item,
      isDefault: false,
    }))
  }
  const index = entryTemplates.value.findIndex((item) => item.id === template.id)
  if (index >= 0) entryTemplates.value.splice(index, 1, clonePlain(template))
  else entryTemplates.value.push(clonePlain(template))
}

function onTemplateSaved(template: DocumentEntryTemplate) {
  updateTemplateList(template)
}

function onTemplateDefaulted(template: DocumentEntryTemplate) {
  updateTemplateList(template)
}

function onTemplateDeleted(id: string) {
  const deleted = entryTemplates.value.find((template) => template.id === id)
  entryTemplates.value = entryTemplates.value.filter((template) => template.id !== id)
  if (deleted?.isDefault) {
    entryTemplates.value = entryTemplates.value.map((template) => ({
      ...template,
      isDefault: template.isBuiltIn,
    }))
  }
}

function activateTemplate(template: DocumentEntryTemplate) {
  activeEntryTemplate.value = clonePlain(template)
  touch()
}

async function selectEntryTemplate(id: string) {
  const next = entryTemplates.value.find((template) => template.id === id)
  if (!next) {
    ElMessage.warning('这套录题模板已经不存在，请重新选择。')
    return
  }
  if (
    next.id === activeEntryTemplate.value.id
    && JSON.stringify(next.config) === JSON.stringify(activeEntryTemplate.value.config)
  ) return
  if (!source.value.plainText.trim()) {
    activateTemplate(next)
    return
  }

  const converted = convertDocumentEntryMarkers(
    source.value,
    activeEntryTemplate.value.config,
    next.config,
  )
  try {
    await ElMessageBox.confirm(
      converted.replacementCount
        ? `检测到 ${converted.replacementCount} 处当前模板的行首标记。是否把它们转换成“${next.name}”的格式？`
        : `当前文档中没有找到可自动转换的旧标记。你仍可只切换识别规则，原文字不会改变。`,
      '切换录题模板',
      {
        confirmButtonText: converted.replacementCount ? '转换标记并切换' : '切换识别规则',
        cancelButtonText: '只切换识别规则',
        distinguishCancelAndClose: true,
        type: converted.replacementCount ? 'warning' : 'info',
        closeOnClickModal: false,
      },
    )
    if (unmounted) return
    if (converted.replacementCount) source.value = converted.source
    activateTemplate(next)
    if (converted.replacementCount) {
      ElMessage.success(`已安全转换 ${converted.replacementCount} 处行首标记。`)
    }
  } catch (action) {
    if (unmounted) return
    if (action === 'cancel') {
      activateTemplate(next)
      ElMessage.info('已切换识别规则，当前文档文字保持不变。')
    }
  }
}

async function load() {
  try {
    await loadEntryTemplates()
    if (unmounted) return
    const record = await backend.getDocumentQuestionDraft()
    if (unmounted) return
    if (!record) {
      ready.value = true
      return
    }
    hasPersistedDraft.value = true
    lastAutosavedAt.value = record.autosavedAt
    if (record.payload.schemaVersion === 1) {
      try {
        await ElMessageBox.confirm(
          `发现旧版固定输入框草稿，共 ${record.payload.items.length} 道题。是否转换成现在的自由文档模板？`,
          '转换旧版文档录题草稿',
          {
            confirmButtonText: '转换并恢复',
            cancelButtonText: '放弃旧草稿',
            type: 'info',
            showClose: false,
            closeOnClickModal: false,
            closeOnPressEscape: false,
            distinguishCancelAndClose: true,
          },
        )
        if (unmounted) return
        source.value = legacyItemsToFreeDocument(record.payload.items)
        dirty.value = true
      } catch (reason) {
        if (unmounted || reason !== 'cancel') return
        await deletePersistedDraft()
        source.value = emptyRichContent()
      }
    } else {
      try {
        await ElMessageBox.confirm(
          '发现一份尚未识别入库的自由录题文档，是否继续编辑？',
          '恢复文档式录题草稿',
          {
            confirmButtonText: '恢复草稿',
            cancelButtonText: '放弃旧草稿',
            type: 'info',
            showClose: false,
            closeOnClickModal: false,
            closeOnPressEscape: false,
            distinguishCancelAndClose: true,
          },
        )
        if (unmounted) return
        source.value = clonePlain(record.payload.source)
        if (record.payload.schemaVersion === 3) {
          activeEntryTemplate.value = {
            id: record.payload.templateId,
            name: record.payload.templateNameSnapshot,
            config: clonePlain(record.payload.templateConfigSnapshot),
            isBuiltIn: record.payload.templateId === 'labeled_fields_v1',
            isDefault: false,
            createdAt: record.createdAt,
            updatedAt: record.updatedAt,
          }
        } else {
          activeEntryTemplate.value = clonePlain(
            entryTemplates.value.find((template) => template.id === 'labeled_fields_v1')
              ?? systemDocumentEntryTemplate(),
          )
        }
        lastAutosavedSnapshot = JSON.stringify(record.payload)
      } catch (reason) {
        if (unmounted || reason !== 'cancel') return
        await deletePersistedDraft()
        source.value = emptyRichContent()
      }
    }
  } catch (reason) {
    if (unmounted) return
    ElMessage.warning(errorMessage(reason, '读取自由录题草稿失败，已打开一张空白文档。'))
    source.value = emptyRichContent()
  } finally {
    if (!unmounted) ready.value = true
  }
}

function runEditor(command: EditorCommand) {
  if (!sourceEditor.value) {
    ElMessage.info('请先点击中间的空白文档')
    return
  }
  sourceEditor.value.execute(command)
  touch()
}

function setScale(value: number) {
  pageScale.value = Math.max(40, Math.min(150, Math.round(value / 5) * 5))
}

function fitWidth() {
  const available = Math.max(320, (workspace.value?.clientWidth ?? 920) - 54)
  setScale((available / 794) * 100)
}

function fitPage() {
  const availableWidth = Math.max(320, (workspace.value?.clientWidth ?? 920) - 54)
  const availableHeight = Math.max(320, (workspace.value?.clientHeight ?? 720) - 44)
  setScale(Math.min(availableWidth / 794, availableHeight / 1123) * 100)
}

function openSearch() {
  searchExpanded.value = true
  void nextTick(() => {
    searchInput.value?.focus()
    searchInput.value?.select?.()
    searchInput.value?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  })
}

function toggleSearch() {
  if (searchExpanded.value) {
    closeSearch()
    return
  }
  openSearch()
}

function closeSearch() {
  if (!searchExpanded.value) return
  searchExpanded.value = false
  searchKeyword.value = ''
}

function findInDocument() {
  const keyword = searchKeyword.value.trim().toLocaleLowerCase('zh-CN')
  if (!keyword) return
  const content = source.value.plainText.toLocaleLowerCase('zh-CN')
  const count = content.split(keyword).length - 1
  if (!count) {
    ElMessage.info('当前文档中没有找到该内容')
    return
  }
  ElMessage.success(`当前文档中找到 ${count} 处“${searchKeyword.value.trim()}”`)
  sourceEditor.value?.focus()
}

function questionDiagnostic(
  question: DocumentTemplateRecognitionResult['questions'][number],
) {
  return question.issues.length
    ? question.issues.map((issue) => `第 ${issue.line} 行：${issue.message}`).join('；')
    : null
}

function buildReviewItems(
  result: DocumentTemplateRecognitionResult,
): WordImportDraftItem[] {
  const classification = resolveTaxonomyDefault(
    appStore.subjects,
    bankStore.filters.subjectId,
    bankStore.filters.chapterId,
    bankStore.filters.unitId,
  )
  return result.questions.map((question) => {
    const hasError = question.issues.some((issue) => issue.severity === 'error')
    const hasWarning = question.issues.some((issue) => issue.severity === 'warning')
    const stem = clonePlain(question.draft.stem)
    const options = clonePlain(question.draft.options)
    const answer = clonePlain(question.draft.answer)
    const explanation = clonePlain(question.draft.explanation)
    const payload: QuestionDraft = {
      type: question.type,
      stem,
      options,
      answer,
      explanation,
      subjectId: classification.subject?.id ?? '',
      chapterId: classification.chapter?.id ?? '',
      unitId: classification.unit?.id,
      tagIds: [],
      resourceRefs: reconcileQuestionResourceRefs([], {
        stem,
        options,
        answer,
        explanation,
      }),
    }
    return {
      id: crypto.randomUUID(),
      ordinal: question.ordinal,
      selected: true,
      payload,
      status: hasError ? 'error' : hasWarning ? 'warning' : 'ok',
      diagnostic: questionDiagnostic(question),
      duplicateKind: 'none',
      candidate: null,
      action: null,
      needsCheck: true,
      checkError: null,
    }
  })
}

async function replaceExistingWordImportDraftIfNeeded() {
  const existing = await backend.getWordImportDraft()
  if (unmounted) return false
  if (!existing) return true
  try {
    await ElMessageBox.confirm(
      `Word 导入中还有“${existing.payload.sourceFileName}”的未完成审查草稿。继续会删除那份草稿，并用当前文档的识别结果替换。`,
      '替换现有导入审查草稿',
      {
        confirmButtonText: '删除旧草稿并继续',
        cancelButtonText: '返回继续编辑',
        type: 'warning',
        closeOnClickModal: false,
      },
    )
  } catch {
    return false
  }
  if (unmounted) return false
  await backend.deleteWordImportDraft()
  updatePendingDraftCount(-1)
  return true
}

async function beginRecognition() {
  if (recognizing.value || leavingToReview.value) return
  if (!source.value.plainText.trim()) {
    ElMessage.warning('当前纸张还是空白的，请先按照编辑区内的灰色模板提示手工输入题目内容。')
    sourceEditor.value?.focus()
    return
  }
  const recognitionSnapshot = serializePayload()
  const result = recognizeLabeledQuestionDocument(
    source.value,
    activeEntryTemplate.value.config,
  )
  lastRecognition.value = result
  if (!result.questions.length) {
    ElMessage.error(result.globalIssues.find((issue) => issue.severity === 'error')?.message
      ?? '没有识别到题目，请检查模板标签。')
    return
  }

  recognizing.value = true
  try {
    await ElMessageBox.confirm(
      `本次识别到 ${result.questions.length} 道题，包含 ${recognitionErrorCount.value} 个必须校对的问题和 ${recognitionWarningCount.value} 个提示。是否进入与 Word 导入相同的识别结果审查页？`,
      '文档识别完成',
      {
        confirmButtonText: '进入识别结果审查',
        cancelButtonText: '继续修改原文档',
        type: recognitionErrorCount.value ? 'warning' : 'success',
        closeOnClickModal: false,
      },
    )
  } catch {
    recognizing.value = false
    return
  }
  let readyToLeave = false
  try {
    if (unmounted) return
    if (!await autosave()) return
    if (unmounted) return
    if (!await replaceExistingWordImportDraftIfNeeded()) return
    if (unmounted) return
    if (recognitionSnapshot !== serializePayload()) {
      ElMessage.warning('原文档已修改，请重新识别最新内容。')
      return
    }
    const reviewItems = buildReviewItems(result)
    const payload: WordImportDraftPayload = {
      schemaVersion: 1,
      sourceFileName: DOCUMENT_ENTRY_SOURCE_FILE_NAME,
      sourceFileSize: new Blob([JSON.stringify(source.value)]).size,
      parserVersion: DOCUMENT_ENTRY_PARSER_VERSION,
      importSessionId: null,
      sourceItemCount: reviewItems.length,
      omittedItemCount: 0,
      activeItemId: reviewItems[0]?.id ?? null,
      items: reviewItems,
    }
    await backend.saveWordImportDraft(payload)
    updatePendingDraftCount(1)
    if (unmounted) return
    if (recognitionSnapshot !== serializePayload()) {
      // 原文档在保存审查草稿期间发生修改，补偿清理刚写入的过期审查草稿并回扣计数。
      const deletedStaleDraft = await backend.deleteWordImportDraft()
        .then(() => true)
        .catch(() => false)
      if (deletedStaleDraft) updatePendingDraftCount(-1)
      await autosave()
      if (!unmounted) ElMessage.warning('原文档已修改并保留草稿，请重新识别最新内容。')
      return
    }
    dirty.value = false
    // 清理旧草稿前即进入离页保护态，拦截清理窗口内的 Ctrl+S 与 60s 自动保存写回
    leavingToReview.value = true
    try {
      await deletePersistedDraft()
    } catch (reason) {
      if (!unmounted) {
        ElMessage.warning(errorMessage(reason, '识别结果已经安全保存，但原始文档草稿暂时没有清理。'))
      }
    }
    if (unmounted) {
      leavingToReview.value = false
      return
    }
    readyToLeave = true
  } catch (reason) {
    leavingToReview.value = false
    if (!unmounted) {
      ElMessage.error(errorMessage(reason, '识别结果无法转入审查页，原始文档草稿仍然保留。'))
    }
  } finally {
    recognizing.value = false
    if (!readyToLeave) leavingToReview.value = false
  }
  if (readyToLeave && !unmounted) {
    try {
      await router.push({
        path: '/word-import',
        query: { source: 'document-entry' },
      })
    } finally {
      leavingToReview.value = false
    }
  } else {
    leavingToReview.value = false
  }
}

function warnBeforeBrowserClose(event: BeforeUnloadEvent) {
  if (!dirty.value) return
  event.preventDefault()
  event.returnValue = ''
}

function onKeydown(event: KeyboardEvent) {
  if (event.isComposing || templateDialogOpen.value) return
  if (isEventInsideModal(event.target) || hasVisibleModalOverlay()) return

  const primaryModifier = event.ctrlKey || event.metaKey
  if (!primaryModifier || event.altKey || event.shiftKey) return

  const key = event.key.toLowerCase()
  if (key === 'f') {
    event.preventDefault()
    openSearch()
    return
  }
  if (key === 's') {
    event.preventDefault()
    if (recognizing.value || leavingToReview.value) return
    void autosave(true)
    return
  }
  if (event.key === 'Enter') {
    const targetElement = resolveEventTargetElement(event.target)
    // 非编辑器原生输入控件或可见下拉弹层打开时，不拦截 Ctrl+Enter 触发识别
    if (targetElement?.closest('input, textarea') || hasVisiblePopper()) {
      return
    }
    event.preventDefault()
    void beginRecognition()
  }
}

onMounted(() => {
  void load()
  autosaveTimer = setInterval(() => {
    if (recognizing.value || leavingToReview.value) return
    void autosave()
  }, 60000)
  window.addEventListener('beforeunload', warnBeforeBrowserClose)
  window.addEventListener('keydown', onKeydown)
  unregisterCloseGuard = registerCloseGuard(confirmSaveAndLeave)
})

onBeforeUnmount(() => {
  unmounted = true
  unregisterCloseGuard?.()
  clearInterval(autosaveTimer)
  window.removeEventListener('beforeunload', warnBeforeBrowserClose)
  window.removeEventListener('keydown', onKeydown)
})

async function confirmSaveAndLeave() {
  if (recognizing.value) {
    ElMessage.warning('正在保存文档识别结果，请等待完成后再离开。')
    return false
  }
  // 已完成识别并清理原草稿，直接放行，避免再次触发 autosave 重写已删除的草稿
  if (leavingToReview.value) return true
  if (!dirty.value) return await autosave()
  try {
    await ElMessageBox.confirm(
      '当前自由录题文档尚未保存，离开前保存到 SQLite 草稿吗？',
      '未保存的文档录题内容',
      {
        confirmButtonText: '保存草稿并离开',
        cancelButtonText: '继续编辑',
        type: 'warning',
      },
    )
    return await autosave()
  } catch {
    return false
  }
}
onBeforeRouteLeave(confirmSaveAndLeave)
</script>

<template>
  <section class="document-entry-page">
    <header class="entry-page-header">
      <div class="tk-segmented" role="tablist" aria-label="录题方式切换">
        <button
          type="button"
          role="tab"
          aria-selected="false"
          class="tk-segmented__item"
          @click="router.push({ path: '/questions/new', query: { subjectId: bankStore.filters.subjectId, chapterId: bankStore.filters.chapterId, unitId: bankStore.filters.unitId } })"
        >单题精编</button>
        <button type="button" role="tab" aria-selected="true" class="tk-segmented__item is-active">文档式批量录入</button>
        <button
          type="button"
          role="tab"
          aria-selected="false"
          class="tk-segmented__item"
          @click="router.push({ path: '/word-import', query: { subjectId: bankStore.filters.subjectId, chapterId: bankStore.filters.chapterId, unitId: bankStore.filters.unitId } })"
        >Word / Excel 导入</button>
      </div>
      <div class="entry-header-actions">
        <span class="autosave-status">
          <i />
          <template v-if="savingDraft">正在保存草稿…</template>
          <template v-else-if="lastAutosavedAt">
            草稿已于 {{ new Date(lastAutosavedAt).toLocaleTimeString('zh-CN') }} 保存
          </template>
          <template v-else>每 60 秒自动保存到 SQLite</template>
        </span>
        <el-button :loading="savingDraft" :disabled="recognizing || leavingToReview" title="保存草稿（Ctrl+S）" @click="autosave(true)">保存草稿</el-button>
        <el-button
          type="primary"
          :icon="DocumentAdd"
          :loading="recognizing"
          :disabled="recognizing || leavingToReview"
          title="开始识别文档题目（Ctrl+Enter）"
          @click="beginRecognition"
        >
          开始识别
        </el-button>
      </div>
    </header>

    <FormulaCompatibilityNotice :fields="[{ label: '自由录题文档', content: source }]" />

    <div class="entry-workspace-shell">
      <section class="entry-editor-main">
        <div class="entry-toolbar" aria-label="文档式录题工具栏">
          <div class="entry-toolbar__scroll">
            <button
              type="button"
              title="撤销"
              :disabled="!activeFormat.undo"
              @click="runEditor('undo')"
            ><RefreshLeft /></button>
            <button
              type="button"
              title="重做"
              :disabled="!activeFormat.redo"
              @click="runEditor('redo')"
            ><RefreshRight /></button>
            <button type="button" title="清除格式" @click="runEditor('clearFormat')"><Brush /></button>
            <span class="toolbar-separator" />
            <button
              type="button"
              title="加粗"
              :class="{ active: activeFormat.bold }"
              @click="runEditor('bold')"
            ><strong>B</strong></button>
            <button
              type="button"
              title="斜体"
              :class="{ active: activeFormat.italic }"
              @click="runEditor('italic')"
            ><em>I</em></button>
            <button
              type="button"
              title="下划线"
              :class="{ active: activeFormat.underline }"
              @click="runEditor('underline')"
            ><u>U</u></button>
            <button
              type="button"
              title="删除线"
              :class="{ active: activeFormat.strike }"
              @click="runEditor('strike')"
            ><s>S</s></button>
            <button
              type="button"
              title="上标"
              :class="{ active: activeFormat.superscript }"
              @click="runEditor('superscript')"
            >X²</button>
            <button
              type="button"
              title="下标"
              :class="{ active: activeFormat.subscript }"
              @click="runEditor('subscript')"
            >X₂</button>
            <span class="toolbar-separator" />
            <button
              type="button"
              :class="{ active: activeFormat.bulletList }"
              @click="runEditor('bulletList')"
            >• 列表</button>
            <button
              type="button"
              :class="{ active: activeFormat.orderedList }"
              @click="runEditor('orderedList')"
            >1. 列表</button>
            <button type="button" title="插入图片" @click="runEditor('image')"><Picture /></button>
            <button type="button" title="插入表格" @click="runEditor('table')"><Grid /></button>
            <button type="button" title="插入公式" @click="runEditor('formula')"><Operation /></button>
            <span class="toolbar-separator" />
            <div class="search-tool" :class="{ 'is-expanded': searchExpanded }">
              <button
                type="button"
                :class="{ active: searchExpanded }"
                :title="searchExpanded ? '收起查找' : '查找（Ctrl+F）'"
                aria-label="查找"
                :aria-expanded="searchExpanded"
                @click="toggleSearch"
              ><Search /></button>
              <input
                v-if="searchExpanded"
                ref="searchInput"
                v-model="searchKeyword"
                type="search"
                placeholder="查找文档内容"
                aria-label="查找文档内容"
                @keyup.enter="findInDocument"
                @keyup.esc="closeSearch"
              >
            </div>
          </div>
          <div class="toolbar-template-group">
            <span class="toolbar-template-label">录题模板</span>
            <el-select
              :model-value="activeEntryTemplate.id"
              class="entry-template-select"
              size="small"
              @change="selectEntryTemplate"
            >
              <el-option
                v-for="template in templateOptions"
                :key="template.id"
                :label="template.name"
                :value="template.id"
              />
            </el-select>
            <button
              type="button"
              class="entry-template-settings"
              title="设置录题模板"
              aria-label="设置录题模板"
              @click="templateDialogOpen = true"
            ><Setting /></button>
          </div>
        </div>

        <div ref="workspace" class="entry-document-workspace">
          <article
            class="entry-paper"
            :style="{ zoom: pageScale / 100 }"
            aria-label="自由文档录题纸张"
          >
            <div class="source-document-editor">
              <RichTextEditor
                ref="sourceEditor"
                v-model="source"
                toolbar-mode="hidden"
                :min-height="1000"
                :placeholder="templateExample"
                @focus="() => undefined"
                @format-change="(state) => { activeFormat = state }"
                @update:model-value="touch"
              />
            </div>
          </article>
        </div>

        <footer class="entry-statusbar">
          <span>行数：{{ sourceLineCount }}</span>
          <span>字数：{{ sourceCharacterCount }}</span>
          <strong>自由文档编辑模式</strong>
          <div>
            <button type="button" @click="setScale(pageScale - 5)">−</button>
            <input
              :value="pageScale"
              type="range"
              min="40"
              max="150"
              step="5"
              @input="setScale(Number(($event.target as HTMLInputElement).value))"
            >
            <button type="button" class="scale-value" @click="setScale(100)">{{ pageScale }}%</button>
            <button type="button" @click="setScale(pageScale + 5)">＋</button>
            <button type="button" class="fit-button" @click="fitPage">适合页面</button>
            <button type="button" class="fit-button" @click="fitWidth">适合宽度</button>
          </div>
        </footer>
      </section>
    </div>

    <DocumentEntryTemplateDialog
      v-model="templateDialogOpen"
      :templates="entryTemplates"
      :active-template-id="activeEntryTemplate.id"
      @saved="onTemplateSaved"
      @defaulted="onTemplateDefaulted"
      @deleted="onTemplateDeleted"
      @select="selectEntryTemplate"
    />
  </section>
</template>

<style scoped>
.document-entry-page {
  width: 0;
  height: 100%;
  flex: 1 1 0;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--tk-paper-desk);
  overflow: hidden;
}

.document-entry-page > :deep(.formula-compatibility-notice) {
  flex: 0 0 auto;
  margin: 8px 14px 0;
  max-height: 160px;
  overflow: auto;
}

.entry-page-header {
  flex: 0 0 58px;
  height: 58px;
  padding: 0 20px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
}

.toolbar-template-group {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex: 0 0 auto;
  padding-left: 8px;
  border-left: 1px solid var(--tk-border-subtle);
}

.toolbar-template-label {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
}

.entry-template-select {
  width: 148px;
}

.entry-template-settings {
  flex: 0 0 auto;
}

.entry-header-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.autosave-status {
  margin-right: 4px;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
}

.autosave-status i {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--tk-success);
}

.entry-workspace-shell {
  flex: 1 1 0;
  min-width: 0;
  min-height: 0;
  padding: 14px;
  display: block;
  overflow: hidden;
}

.entry-editor-main {
  height: 100%;
  min-width: 0;
  min-height: 0;
  display: grid;
  grid-template-rows: 42px minmax(0, 1fr) 36px;
  overflow: hidden;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
  background: var(--tk-paper-desk);
}

.entry-toolbar {
  position: relative;
  z-index: 12;
  padding: 4px 8px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  overflow: hidden;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
}

.entry-toolbar__scroll {
  flex: 1 1 0;
  min-width: 0;
  display: flex;
  align-items: center;
  flex-wrap: nowrap;
  gap: 3px;
  overflow-x: auto;
  scrollbar-width: none;
}

.entry-toolbar__scroll::-webkit-scrollbar {
  display: none;
}

.entry-toolbar button {
  box-sizing: border-box;
  min-width: 28px;
  height: 30px;
  padding: 0 7px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  border: 1px solid transparent;
  border-radius: var(--tk-radius-xs);
  background: transparent;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
  cursor: pointer;
}

.entry-toolbar button:hover:not(:disabled),
.entry-toolbar button.active {
  border-color: var(--tk-brand-200);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
}

.entry-toolbar button:disabled {
  cursor: not-allowed;
  opacity: 0.38;
}

.entry-toolbar button :deep(svg) {
  width: 16px;
  height: 16px;
}

.toolbar-separator {
  flex: 0 0 1px;
  width: 1px;
  height: 20px;
  margin: 0 2px;
  background: var(--tk-border-base);
}

.search-tool {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
}

.search-tool input {
  width: clamp(130px, 16vw, 180px);
  height: 28px;
  box-sizing: border-box;
  padding: 0 9px;
  border: 1px solid var(--tk-border-strong);
  border-radius: var(--tk-radius-xs);
  outline: none;
  background: var(--tk-bg-surface);
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-xs);
}

.search-tool input:focus {
  border-color: var(--tk-brand-600);
  box-shadow: 0 0 0 2px var(--tk-brand-glow);
}

.entry-document-workspace {
  min-width: 0;
  min-height: 0;
  padding: 20px 26px 32px;
  overflow: auto;
  text-align: center;
  background: var(--tk-paper-desk);
}

/* 自由文档纸面保持纯白黑字宋体保真，并在暗色模式下重置浅色局部 Token */
.entry-paper {
  color-scheme: light;
  --tk-bg-surface: #ffffff;
  --tk-bg-subtle: #f1f5fb;
  --tk-bg-hover: #edf2fb;
  --tk-bg-selected: #eaf1ff;
  --tk-ink-primary: #131c2e;
  --tk-ink-secondary: #37455d;
  --tk-ink-muted: #5d6e87;
  --tk-ink-subtle: #8292aa;
  --tk-border-subtle: rgb(15 23 42 / 6%);
  --tk-border-base: rgb(15 23 42 / 10%);
  --tk-border-strong: rgb(15 23 42 / 16%);
  --tk-border-solid: #e4eaf3;
  --tk-brand-50: #eef4ff;
  --tk-brand-100: #dce8ff;
  --tk-brand-200: #bfd4ff;
  --tk-brand-300: #93b6ff;
  --tk-brand-600: #1e5ce6;
  --tk-brand-700: #1648bd;
  --tk-brand-800: #143a96;
  --tk-brand-glow: rgb(30 92 230 / 16%);
  --tk-warning: #9a4e05;
  --tk-warning-soft: #fff7ed;
  --tk-warning-border: #fed7aa;
  --tk-danger: #cf2e2e;
  --tk-danger-soft: #fef2f2;
  --tk-danger-border: #fecaca;
  width: min(980px, calc(100% - 48px));
  min-height: 1123px;
  box-sizing: border-box;
  margin: 0 auto;
  padding: 72px 72px 82px;
  text-align: left;
  background: var(--tk-paper-bg);
  color: var(--tk-paper-ink);
  box-shadow: 0 6px 24px rgb(15 23 42 / 16%);
  transform-origin: top center;
}

.entry-paper :deep(.tiptap img) {
  box-sizing: border-box;
  background-color: transparent;
  border-radius: 0;
  padding: 0;
}

.source-document-editor :deep(.rich-editor) {
  border: 0;
  border-radius: 0;
  background: var(--tk-paper-bg);
  box-shadow: none;
}

.source-document-editor :deep(.rich-editor__content) {
  padding: 0;
  color: var(--tk-paper-ink);
}

.source-document-editor :deep(.tiptap) {
  min-height: 960px !important;
  color: var(--tk-paper-ink);
  font-family: SimSun, "宋体", serif;
  font-size: 16px;
  line-height: 1.8;
}

.source-document-editor :deep(.tiptap p) {
  margin: 0 0 8px;
}

.source-document-editor :deep(.tiptap p.is-editor-empty:first-child::before) {
  color: #9ca3af;
  font-family: "Microsoft YaHei", sans-serif;
  font-size: 14px;
  line-height: 1.85;
  white-space: pre-line;
}

.entry-statusbar {
  padding: 0 12px;
  display: grid;
  grid-template-columns: auto auto 1fr auto;
  align-items: center;
  gap: 16px;
  border-top: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-variant-numeric: tabular-nums;
}

.entry-statusbar > strong {
  justify-self: center;
  color: var(--tk-ink-muted);
  font-weight: 500;
}

.entry-statusbar > div {
  display: flex;
  align-items: center;
  gap: 5px;
}

.entry-statusbar button {
  height: 26px;
  padding: 0 7px;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--tk-ink-secondary);
  cursor: pointer;
}

.entry-statusbar button:hover {
  background: var(--tk-bg-hover);
}

.entry-statusbar input[type="range"] {
  width: 90px;
  accent-color: var(--tk-brand-600);
}

.entry-statusbar .scale-value {
  min-width: 44px;
}

.entry-statusbar .fit-button {
  border: 1px solid var(--tk-border-base);
  background: var(--tk-bg-surface);
}

@media (max-width: 1280px) {
  .autosave-status {
    display: none;
  }

  .entry-page-header {
    padding: 0 12px;
    gap: 8px;
  }

  .entry-page-header .tk-segmented__item {
    padding: 0 10px;
    font-size: var(--tk-text-xs);
  }

  .entry-toolbar button {
    padding: 0 5px;
  }
}
</style>

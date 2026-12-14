<script setup lang="ts">
import UnitSelect from '../components/UnitSelect.vue'
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import { onBeforeRouteLeave, useRoute, useRouter } from 'vue-router'
import { type UnlistenFn } from '@tauri-apps/api/event'
import { registerCloseGuard } from '../services/closeProtection'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Plus, Delete, Check, DocumentAdd, UploadFilled } from '@element-plus/icons-vue'
import Sortable from 'sortablejs'
import RichTextEditor from '../components/RichTextEditor.vue'
import FormulaCompatibilityNotice from '../components/FormulaCompatibilityNotice.vue'
import { questionFormulaFields } from '../utils/formulaCompatibility'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { useAppStore } from '../stores/app'
import { useQuestionBankStore } from '../stores/questionBank'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import {
  type QuestionDraft,
  type QuestionDuplicateCheck,
  type QuestionOption,
  type RichContent,
} from '../types/domain'
import { clonePlain } from '../utils/clonePlain'
import { emptyRichContent, plainTextRichContent, hasMeaningfulRichContent } from '../utils/richContent'
import { remapChoiceAnswer } from '../utils/choiceAnswer'
import { enabledQuestionTypes, isChoiceQuestionType, questionTypeBehavior, questionTypeLabel } from '../utils/questionTypes'
import { resolveTaxonomyDefault } from '../utils/taxonomyDefaults'
import { hasVisibleModalOverlay, isEventInsideModal } from '../utils/modalGuard'

const route = useRoute()
const router = useRouter()
const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const saving = ref(false)
const leavingAfterSave = ref(false)
const dirty = ref(false)
const lastAutosavedAt = ref<number | null>(null)
const editorReady = ref(false)
const autosaving = ref(false)
const hasPersistedDraft = ref(false)
const currentQuestionVersion = ref<number | null>(null)
const duplicateDialogOpen = ref(false)
const duplicateCheck = ref<QuestionDuplicateCheck | null>(null)
const optionListRoot = ref<HTMLElement>()
let autosaveTimer: ReturnType<typeof setInterval> | undefined
let unlistenCloseRequested: UnlistenFn | undefined
let optionSortable: Sortable | null = null
let lastAutosavedSnapshot: string | null = null
let lastCleanSnapshot: string | null = null
let activeAutosave: Promise<boolean> | null = null
let unmounted = false
type DuplicateAction = 'skip' | 'overwrite' | 'keep'
let resolveDuplicateAction: ((action: DuplicateAction) => void) | undefined

const emptyRich = (): RichContent => emptyRichContent()
const createOption = (position: number): QuestionOption => ({ id: crypto.randomUUID(), position, content: emptyRich() })

const draft = reactive<QuestionDraft>({
  type: 'single_choice',
  stem: emptyRich(),
  options: [createOption(0), createOption(1), createOption(2), createOption(3)],
  answer: emptyRich(),
  explanation: emptyRich(),
  subjectId: '',
  chapterId: '',
  tagIds: [],
  resourceRefs: [],
})

const isEditing = computed(() => Boolean(route.params.id))
const copySourceId = computed(() => (
  !isEditing.value && typeof route.query.copy === 'string' ? route.query.copy : null
))
const isCopying = computed(() => Boolean(copySourceId.value))
const chapterOptions = computed(() => appStore.subjects.find((subject) => subject.id === draft.subjectId)?.chapters ?? [])
const typeOptions = computed(() => {
  const enabled = enabledQuestionTypes(appStore.questionTypes)
  const current = appStore.questionTypes.find((definition) => definition.code === draft.type)
  return current && !enabled.some((definition) => definition.code === current.code)
    ? [current, ...enabled]
    : enabled
})
const needsOptions = computed(() => isChoiceQuestionType(draft.type, appStore.questionTypes))
const isJudgment = computed(() => draft.type === 'true_false')

function syncSidebarSelection() {
  if (isEditing.value) return
  const nextSubjectId = draft.subjectId || undefined
  const nextChapterId = draft.chapterId || undefined
  const nextUnitId = draft.unitId || undefined
  bankStore.filters.subjectId = nextSubjectId
  bankStore.filters.chapterId = nextChapterId
  bankStore.filters.unitId = nextUnitId
  bankStore.filters.unassignedUnit = false
  bankStore.filters.page = 1

  if (unmounted || leavingAfterSave.value) return
  const currentSubjectId = typeof route.query.subjectId === 'string' && route.query.subjectId
    ? route.query.subjectId
    : undefined
  const currentChapterId = typeof route.query.chapterId === 'string' && route.query.chapterId
    ? route.query.chapterId
    : undefined
  const currentUnitId = typeof route.query.unitId === 'string' && route.query.unitId
    ? route.query.unitId
    : undefined
  const hasUnassignedUnit = route.query.unassignedUnit !== undefined
  if (
    currentSubjectId === nextSubjectId
    && currentChapterId === nextChapterId
    && currentUnitId === nextUnitId
    && !hasUnassignedUnit
  ) {
    return
  }

  // 新增题分类变化时同步更新路由查询参数，确保之后从左侧分类树切回原分类时能正常触发监听
  const nextQuery = { ...route.query }
  delete nextQuery.unassignedUnit
  if (nextSubjectId) nextQuery.subjectId = nextSubjectId
  else delete nextQuery.subjectId
  if (nextChapterId) nextQuery.chapterId = nextChapterId
  else delete nextQuery.chapterId
  if (nextUnitId) nextQuery.unitId = nextUnitId
  else delete nextQuery.unitId
  void Promise.resolve(router.replace({
    ...(route.path ? { path: route.path } : {}),
    query: nextQuery,
  })).catch(() => undefined)
}

function touch() {
  if (!editorReady.value || dirty.value || lastCleanSnapshot === null) return

  const markDirtyWhenContentChanged = () => {
    if (!editorReady.value || dirty.value || lastCleanSnapshot === null) return
    dirty.value = serializeDraft() !== lastCleanSnapshot
  }

  // Some controls emit input/change while they are mounting or refreshing.
  // Compare the actual draft both now and after Vue has applied a genuine
  // v-model update so those no-op events do not create a false draft warning.
  markDirtyWhenContentChanged()
  if (!dirty.value) void nextTick().then(markDirtyWhenContentChanged)
}

function serializeDraft() {
  return JSON.stringify({ ...draft, options: [...draft.options] })
}

function hasMeaningfulQuestionContent(value: QuestionDraft) {
  return hasMeaningfulRichContent(value.stem)
    || value.options.some((option) => hasMeaningfulRichContent(option.content))
    || hasMeaningfulRichContent(value.answer)
    || hasMeaningfulRichContent(value.explanation)
    || (value.resourceRefs?.length ?? 0) > 0
}

function routeQuestionId() {
  return route.params.id ? String(route.params.id) : null
}

function updatePendingDraftCount(delta: number) {
  appStore.pendingDraftCount = Math.max(0, appStore.pendingDraftCount + delta)
}

async function persistLatestDraft(showFailure: boolean) {
  if (!hasMeaningfulQuestionContent(draft)) {
    if (!hasPersistedDraft.value) return true
    autosaving.value = true
    try {
      await deletePersistedDraft()
      return true
    } catch (reason) {
      if (showFailure) ElMessage.error(errorMessage(reason, '空白草稿清理失败，请检查本地数据库。'))
      return false
    } finally {
      autosaving.value = false
    }
  }
  const snapshot = serializeDraft()
  if (snapshot === lastAutosavedSnapshot) return true

  autosaving.value = true
  try {
    let tagSyncError: unknown = null
    if (persistedTagIds(draft.tagIds).length !== draft.tagIds.length) {
      try {
        await resolveDraftTagIds()
      } catch (reason) {
        tagSyncError = reason
      }
    }
    const draftForAutosave = clonePlain(draft)
    draftForAutosave.tagIds = persistedTagIds(draft.tagIds)
    const snapshotBeforeSave = tagSyncError === null
      ? serializeDraft()
      : JSON.stringify({ ...draftForAutosave, options: [...draftForAutosave.options] })
    const saved = await backend.saveQuestionDraft(draftForAutosave)
    if (!hasPersistedDraft.value) updatePendingDraftCount(1)
    hasPersistedDraft.value = true
    lastAutosavedAt.value = saved.autosavedAt
    // 仅记录保存前快照：既不吞掉保存期间新增输入，也不将未落库的新建标签误记为已保存
    lastAutosavedSnapshot = snapshotBeforeSave
    if (tagSyncError !== null) {
      if (showFailure) ElMessage.error(errorMessage(tagSyncError, '新建标签保存失败，草稿正文已保存，请重试。'))
      return false
    }
    return true
  } catch (reason) {
    if (showFailure) ElMessage.error(errorMessage(reason, '草稿自动保存失败，请检查本地数据库。'))
    return false
  } finally {
    autosaving.value = false
  }
}

async function autosave(showFailure = true) {
  if (!editorReady.value || !dirty.value || saving.value) return true

  // Multiple triggers (the 60-second timer, route navigation and window
  // closing) share one write. After each write, check the live editor again:
  // if the teacher typed while that request was pending, immediately persist
  // the newer snapshot before allowing navigation or shutdown to continue.
  while (editorReady.value && dirty.value && !saving.value) {
    if (activeAutosave) {
      if (!await activeAutosave) return false
      continue
    }
    if (!hasMeaningfulQuestionContent(draft) && !hasPersistedDraft.value) return true
    if (hasMeaningfulQuestionContent(draft) && serializeDraft() === lastAutosavedSnapshot) {
      return true
    }

    const operation = persistLatestDraft(showFailure)
    activeAutosave = operation
    let succeeded = false
    try {
      succeeded = await operation
    } finally {
      if (activeAutosave === operation) activeAutosave = null
    }
    if (!succeeded) return false
  }
  return true
}

async function deletePersistedDraft() {
  await backend.deleteQuestionDraft(routeQuestionId())
  if (hasPersistedDraft.value) updatePendingDraftCount(-1)
  hasPersistedDraft.value = false
  lastAutosavedAt.value = null
  lastAutosavedSnapshot = null
}

async function offerDraftRecovery() {
  const saved = await backend.getQuestionDraft(routeQuestionId())
  if (unmounted || !saved) return

  hasPersistedDraft.value = true
  lastAutosavedAt.value = saved.autosavedAt
  if (!isEditing.value && !hasMeaningfulQuestionContent(saved.payload)) {
    // Earlier builds could persist a visually empty new-question draft after
    // editor initialization or classification-only changes. Those selections
    // are not useful without actual question content, so remove it silently.
    await deletePersistedDraft()
    return
  }
  const staleMessage = '该草稿保存后，题目已经在其他窗口更新。恢复旧草稿后再次保存，会覆盖当前最新内容；请选择是否仍要恢复。'
  const copyMessage = '发现一份尚未完成的“新增题目”草稿。恢复它会放弃当前复制内容；选择继续复制则会删除旧草稿。'
  const normalMessage = isCopying.value ? copyMessage : '发现这道题的未保存草稿，是否恢复到编辑器？'
  let restoreConfirmed = false
  try {
    await ElMessageBox.confirm(saved.stale ? staleMessage : normalMessage, saved.stale ? '草稿已过期' : isCopying.value ? '已有新增题草稿' : '恢复草稿', {
      type: saved.stale ? 'warning' : 'info',
      confirmButtonText: saved.stale ? '仍然恢复旧草稿' : isCopying.value ? '恢复原有草稿' : '恢复草稿',
      cancelButtonText: saved.stale ? '使用最新题目' : isCopying.value ? '删除旧草稿并继续复制' : '放弃草稿',
      showClose: false,
      closeOnClickModal: false,
      closeOnPressEscape: false,
      distinguishCancelAndClose: true,
    })
    restoreConfirmed = true
  } catch (reason) {
    if (unmounted || reason !== 'cancel') return
    restoreConfirmed = false
  }
  if (unmounted) return
  if (!restoreConfirmed) {
    await deletePersistedDraft()
    return
  }

  const recovered = clonePlain(saved.payload)
  if (saved.stale && currentQuestionVersion.value !== null) {
    // The user explicitly chose the old draft after seeing the conflict warning.
    // Rebase only the lock version; the recovered content itself is unchanged.
    recovered.baseContentVersion = currentQuestionVersion.value
  }
  Object.assign(draft, { answerReviewRequired: false }, recovered)
  if (isCopying.value) await router.replace('/questions/new')
  dirty.value = true
  lastAutosavedSnapshot = saved.stale ? null : serializeDraft()
}

function newQuestionClassification() {
  const query = route.query
  const source = query.subjectId !== undefined || query.chapterId !== undefined || query.unitId !== undefined
    ? query : bankStore.filters
  return resolveTaxonomyDefault(appStore.subjects, source.subjectId, source.chapterId, source.unitId)
}

async function load() {
  if (route.params.id) {
    let question: Awaited<ReturnType<typeof bankStore.getById>>
    try {
      question = await bankStore.getById(String(route.params.id))
    } catch (reason) {
      if (!unmounted) {
        ElMessage.error(errorMessage(reason, '读取题目失败'))
        await router.replace('/questions')
      }
      return
    }
    if (unmounted) return
    if (!question) {
      ElMessage.error('没有找到这道题目')
      await router.replace('/questions')
      return
    }
    Object.assign(draft, {
      answerReviewRequired: false,
      questionId: question.id,
      type: question.type,
      stem: clonePlain(question.stem),
      options: clonePlain(question.options),
      answer: clonePlain(question.answer),
      explanation: clonePlain(question.explanation),
      subjectId: question.subjectId,
      chapterId: question.chapterId,
      unitId: question.unitId,
      tagIds: question.tags.map((tag) => tag.id),
      resourceRefs: clonePlain(question.resourceRefs ?? []),
      baseContentVersion: question.contentVersion,
    })
    currentQuestionVersion.value = question.contentVersion
  } else if (copySourceId.value) {
    let question: Awaited<ReturnType<typeof bankStore.getById>>
    try {
      question = await bankStore.getById(copySourceId.value)
    } catch (reason) {
      if (!unmounted) {
        ElMessage.error(errorMessage(reason, '读取题目失败'))
        await router.replace('/questions')
      }
      return
    }
    if (unmounted) return
    if (!question) {
      ElMessage.error('没有找到要复制的原题')
      await router.replace('/questions')
      return
    }
    const copiedOptions = question.options.map((option, position) => ({
      id: crypto.randomUUID(),
      position,
      content: clonePlain(option.content),
    }))
    const copiedOptionIds = new Map(question.options.map((option, index) => [
      option.id,
      copiedOptions[index]?.id,
    ]))
    Object.assign(draft, {
      answerReviewRequired: false,
      type: question.type,
      stem: clonePlain(question.stem),
      options: copiedOptions,
      answer: clonePlain(question.answer),
      explanation: clonePlain(question.explanation),
      subjectId: question.subjectId,
      chapterId: question.chapterId,
      unitId: question.unitId,
      tagIds: question.tags.map((tag) => tag.id),
      resourceRefs: (question.resourceRefs ?? []).map((entry) => ({
        ...clonePlain(entry),
        optionId: entry.contentSlot === 'option'
          ? copiedOptionIds.get(entry.optionId ?? '') ?? null
          : null,
      })),
    })
    dirty.value = true
  } else {
    const classification = newQuestionClassification()
    draft.subjectId = classification.subject?.id ?? ''
    draft.chapterId = classification.chapter?.id ?? ''
    draft.unitId = classification.unit?.id
  }

  lastCleanSnapshot = serializeDraft()
  try {
    await offerDraftRecovery()
  } catch (reason) {
    if (!unmounted) ElMessage.warning(errorMessage(reason, '读取本地草稿失败，已继续打开题目编辑器。'))
  }
  if (unmounted) return
  syncSidebarSelection()
  editorReady.value = true
}

watch(
  () => [route.query.subjectId, route.query.chapterId, route.query.unitId],
  () => {
    if (!editorReady.value || isEditing.value) return
    const classification = newQuestionClassification()
    const nextSubjectId = classification.subject?.id ?? ''
    const nextChapterId = classification.chapter?.id ?? ''
    if (draft.subjectId === nextSubjectId && draft.chapterId === nextChapterId && draft.unitId === classification.unit?.id) return
    draft.subjectId = nextSubjectId
    draft.chapterId = nextChapterId
    draft.unitId = classification.unit?.id
    syncSidebarSelection()
    touch()
  },
)

watch(
  () => [
    needsOptions.value ? 'choice' : 'other',
    draft.options.map((option) => option.id).join(','),
  ].join('|'),
  () => void initializeOptionSortable(),
  { flush: 'post' },
)

function warnBeforeBrowserClose(event: BeforeUnloadEvent) {
  if (!dirty.value || !hasMeaningfulQuestionContent(draft)) return
  event.preventDefault()
  event.returnValue = ''
}

async function registerCloseProtection() {
  window.addEventListener('beforeunload', warnBeforeBrowserClose)
  unlistenCloseRequested = registerCloseGuard(async () => {
    if (leavingAfterSave.value) return true
    if (saving.value) {
      ElMessage.warning('正在保存题目，请等待保存完成后再关闭软件。')
      return false
    }
    if (!dirty.value) return true
    if (!hasMeaningfulQuestionContent(draft)) {
      return !hasPersistedDraft.value || await autosave()
    }
    try {
      await ElMessageBox.confirm('当前题目还有未保存的修改。关闭软件前先保存本地草稿吗？', '关闭软件', {
        type: 'warning', confirmButtonText: '保存草稿并关闭', cancelButtonText: '继续编辑', closeOnClickModal: false,
      })
      return await autosave()
    } catch { return false }
  })
}

onMounted(() => {
  void load()
  void registerCloseProtection()
  void initializeOptionSortable()
  autosaveTimer = setInterval(() => { void autosave() }, 60000)
  window.addEventListener('keydown', onKeydown)
})

onBeforeUnmount(() => {
  unmounted = true
  optionSortable?.destroy()
  optionSortable = null
  clearInterval(autosaveTimer)
  unlistenCloseRequested?.()
  window.removeEventListener('beforeunload', warnBeforeBrowserClose)
  window.removeEventListener('keydown', onKeydown)
  resolveDuplicateAction?.('skip')
  resolveDuplicateAction = undefined
})

onBeforeRouteLeave(async () => {
  if (leavingAfterSave.value) return true
  if (saving.value) {
    ElMessage.warning('正在保存题目，请等待保存完成后再离开页面。')
    return false
  }
  if (!dirty.value) return true
  if (!hasMeaningfulQuestionContent(draft)) return await autosave()
  try {
    await ElMessageBox.confirm('当前题目还有未保存的修改，确定离开吗？草稿会保留。', '未保存内容', {
      type: 'warning',
      confirmButtonText: '保留草稿并离开',
      cancelButtonText: '继续编辑',
    })
    return await autosave()
  } catch {
    return false
  }
})

function onKeydown(event: KeyboardEvent) {
  if (event.isComposing || duplicateDialogOpen.value) return
  if (isEventInsideModal(event.target) || hasVisibleModalOverlay()) return
  if (
    (event.ctrlKey || event.metaKey)
    && !event.altKey
    && !event.shiftKey
    && event.key.toLowerCase() === 's'
  ) {
    event.preventDefault()
    void save()
  }
}

function onTypeChanged() {
  const before = [...draft.options]
  const defaults = appStore.questionTypes.find((definition) => definition.code === draft.type)?.defaultOptions ?? []
  if (isJudgment.value && defaults.length >= 2) {
    draft.options = defaults.map((content, position) => ({
      ...createOption(position),
      content: plainTextRichContent(content),
    }))
  } else if (needsOptions.value && draft.options.length < 2) {
    draft.options = (defaults.length >= 2 ? defaults : ['', '', '', '']).map((content, position) => ({
      ...createOption(position),
      content: content ? plainTextRichContent(content) : emptyRich(),
    }))
  }
  if (!needsOptions.value) {
    draft.options = []
    draft.resourceRefs = (draft.resourceRefs ?? []).filter((entry) => entry.contentSlot !== 'option')
    draft.answerReviewRequired = false
  } else if (before.length !== draft.options.length || before.some((option, index) => draft.options[index]?.id !== option.id)) {
    syncOptionAnswer(before)
  }
  touch()
}

function onSubjectChanged() {
  draft.unitId = undefined
  draft.chapterId = chapterOptions.value[0]?.id ?? ''
  syncSidebarSelection()
  touch()
}

function onChapterChanged() {
  draft.unitId = undefined
  syncSidebarSelection()
  touch()
}

function addOption() {
  draft.options.push(createOption(draft.options.length))
  touch()
}

function updateOptionContent(index: number, content: RichContent) {
  const option = draft.options[index]
  if (!option) return
  option.content = content
  touch()
}

function removeOption(index: number) {
  if (draft.options.length <= 2) {
    ElMessage.warning('选择题至少需要两个选项')
    return
  }
  const before = [...draft.options]
  const removed = draft.options[index]
  draft.options.splice(index, 1)
  if (removed) {
    draft.resourceRefs = (draft.resourceRefs ?? []).filter((entry) => entry.optionId !== removed.id)
  }
  draft.options.forEach((option, position) => { option.position = position })
  syncOptionAnswer(before)
  touch()
}

function moveOption(source: number, target: number) {
  if (source === target || source < 0 || target < 0) return
  if (source >= draft.options.length || target >= draft.options.length) return
  const before = [...draft.options]
  const [item] = draft.options.splice(source, 1)
  if (!item) return
  draft.options.splice(target, 0, item)
  draft.options.forEach((option, position) => { option.position = position })
  syncOptionAnswer(before)
  touch()
}

function syncOptionAnswer(before: QuestionOption[]) {
  if (draft.answerReviewRequired) return
  const result = remapChoiceAnswer(before, draft.options, draft.answer, questionTypeBehavior(draft.type, appStore.questionTypes) === 'single_choice')
  draft.answer = result.answer
  draft.answerReviewRequired = result.reviewRequired
  if (result.reviewRequired) ElMessage.warning('选项已变化，请按当前顺序重新填写或核对答案，并确认后再保存。')
}

function confirmOptionAnswer() {
  if (!hasMeaningfulRichContent(draft.answer)) {
    ElMessage.warning('请先填写当前选项对应的正确答案')
    return
  }
  const mapped = remapChoiceAnswer(draft.options, draft.options, draft.answer, questionTypeBehavior(draft.type, appStore.questionTypes) === 'single_choice')
  if (mapped.reviewRequired && !hasMeaningfulRichContent(mapped.answer)) {
    ElMessage.warning('答案字母超出了当前选项范围，请重新填写')
    return
  }
  draft.answerReviewRequired = false
  touch()
}

async function initializeOptionSortable() {
  await nextTick()
  optionSortable?.destroy()
  optionSortable = null

  if (!optionListRoot.value || !needsOptions.value || isJudgment.value || draft.options.length < 2) return
  optionSortable = new Sortable(optionListRoot.value, {
    animation: 180,
    draggable: '.option-item',
    handle: '.option-drag-handle',
    forceFallback: true,
    fallbackOnBody: true,
    fallbackTolerance: 4,
    chosenClass: 'is-drag-chosen',
    ghostClass: 'is-drag-ghost',
    dragClass: 'is-dragging',
    onEnd: (event) => {
      const source = event.oldDraggableIndex
      const target = event.newDraggableIndex
      if (source == null || target == null) return
      moveOption(source, target)
    },
  })
}

function validate() {
  if (!draft.type) return '请选择题型'
  if (!draft.subjectId) return '请选择学科'
  if (!draft.chapterId) return '请选择章节'
  if (!hasMeaningfulRichContent(draft.stem)) return '请填写题干'
  if (!hasMeaningfulRichContent(draft.answer)) return '请填写答案'
  if (draft.answerReviewRequired) return '选项已变化，请先核对并确认答案'
  if (needsOptions.value && draft.options.some((option) => !hasMeaningfulRichContent(option.content))) return '选择题的选项不能为空'
  return null
}

function askDuplicateAction(result: QuestionDuplicateCheck) {
  resolveDuplicateAction?.('skip')
  duplicateCheck.value = result
  duplicateDialogOpen.value = true
  return new Promise<DuplicateAction>((resolve) => {
    resolveDuplicateAction = resolve
  })
}

function chooseDuplicateAction(action: DuplicateAction) {
  const resolve = resolveDuplicateAction
  resolveDuplicateAction = undefined
  duplicateDialogOpen.value = false
  resolve?.(action)
}

function onDuplicateDialogClosed() {
  if (!resolveDuplicateAction) return
  const resolve = resolveDuplicateAction
  resolveDuplicateAction = undefined
  resolve('skip')
}

function persistedTagIds(rawIds: readonly string[]) {
  const byId = new Set(appStore.tags.map((tag) => tag.id))
  const byName = new Map(
    appStore.tags.map((tag) => [tag.name.trim().normalize('NFKC').toLowerCase(), tag.id]),
  )
  const existing: string[] = []
  for (const raw of rawIds) {
    if (byId.has(raw)) {
      if (!existing.includes(raw)) existing.push(raw)
      continue
    }
    const trimmed = String(raw ?? '').trim()
    if (!trimmed) continue
    const matchedId = byName.get(trimmed.normalize('NFKC').toLowerCase())
    if (matchedId && !existing.includes(matchedId)) existing.push(matchedId)
  }
  return existing
}

async function resolveDraftTagIds() {
  if (!draft.tagIds.length) return
  const snapshot = [...draft.tagIds]
  const byId = new Set(appStore.tags.map((tag) => tag.id))
  const byName = new Map(
    appStore.tags.map((tag) => [tag.name.trim().normalize('NFKC').toLowerCase(), tag.id]),
  )
  const resolvedMap = new Map<string, string>()
  for (const raw of snapshot) {
    if (byId.has(raw)) {
      resolvedMap.set(raw, raw)
      continue
    }
    const trimmed = String(raw ?? '').trim()
    if (!trimmed) continue
    const key = trimmed.normalize('NFKC').toLowerCase()
    const existingId = byName.get(key)
    if (existingId) {
      resolvedMap.set(raw, existingId)
      continue
    }
    const createdId = await appStore.createTag(trimmed)
    byId.add(createdId)
    byName.set(key, createdId)
    resolvedMap.set(raw, createdId)
  }
  // 基于最新 draft.tagIds 原地替换已创建条目并去重，保留 await 期间并发新增或删除的标签
  const merged: string[] = []
  for (const current of draft.tagIds) {
    const mapped = resolvedMap.get(current) ?? current
    const trimmed = String(mapped ?? '').trim()
    if (!trimmed) continue
    if (!merged.includes(mapped)) merged.push(mapped)
  }
  draft.tagIds = merged
}

async function save() {
  if (saving.value || leavingAfterSave.value) return
  const validationError = validate()
  if (validationError) {
    ElMessage.error(validationError)
    return
  }
  let savedAndLeaving = false
  saving.value = true
  try {
    if (activeAutosave) {
      await activeAutosave.catch(() => false)
    }
    if (unmounted) return
    const draftForDuplicateCheck = clonePlain(draft)
    draftForDuplicateCheck.tagIds = persistedTagIds(draft.tagIds)
    const duplicate = await backend.checkQuestionDuplicate(draftForDuplicateCheck)
    if (unmounted) return
    let duplicateAction: DuplicateAction = 'keep'
    if (duplicate.status !== 'none' && duplicate.candidate) {
      duplicateAction = await askDuplicateAction(duplicate)
      if (unmounted) return
      if (duplicateAction === 'skip') {
        ElMessage.info('已跳过本次保存；当前内容仍保留在编辑器和本地草稿中。')
        return
      }
    }

    await resolveDraftTagIds()
    if (unmounted) return
    const draftToSave = clonePlain(draft)
    draftToSave.tagIds = persistedTagIds(draftToSave.tagIds)
    if (duplicateAction === 'overwrite' && duplicate.candidate) {
      draftToSave.questionId = duplicate.candidate.id
      draftToSave.baseContentVersion = duplicate.candidate.contentVersion
    }
    const savedQuestion = await bankStore.save(draftToSave)
    if (unmounted) return
    if (duplicateAction !== 'overwrite') draft.baseContentVersion = savedQuestion.contentVersion
    lastCleanSnapshot = serializeDraft()
    dirty.value = false
    if (activeAutosave) {
      await activeAutosave.catch(() => false)
    }
    try {
      await deletePersistedDraft()
    } catch (reason) {
      if (!unmounted) {
        ElMessage.warning(errorMessage(reason, '题目已保存，但旧草稿清理失败；下次打开时请放弃该草稿。'))
      }
    }
    if (unmounted) return
    savedAndLeaving = true
    leavingAfterSave.value = true
    ElMessage.success(
      duplicateAction === 'overwrite'
        ? '已用当前内容覆盖题库中的原题'
        : isEditing.value ? '题目已更新' : isCopying.value ? '题目副本已保存' : '题目已保存',
    )
  } catch (reason) {
    if (!unmounted) ElMessage.error(errorMessage(reason, '保存失败，请稍后重试'))
  } finally {
    saving.value = false
  }
  if (savedAndLeaving && !unmounted) {
    try {
      await router.push('/questions')
    } finally {
      leavingAfterSave.value = false
    }
  }
}
</script>

<template>
  <section class="page-main editor-page" @input="touch" @change="touch">
    <div class="editor-actions-bar" role="toolbar" aria-label="题目保存操作">
      <div class="editor-actions-bar__left">
        <div v-if="!isEditing && !isCopying" class="tk-segmented entry-mode-switch" role="tablist" aria-label="录题方式切换">
          <button type="button" role="tab" aria-selected="true" class="tk-segmented__item is-active">
            单题精编
          </button>
          <button
            type="button"
            role="tab"
            aria-selected="false"
            class="tk-segmented__item"
            title="文档式批量录入"
            @click="router.push('/questions/document')"
          >
            <el-icon><DocumentAdd /></el-icon>文档式批量录入
          </button>
          <button
            type="button"
            role="tab"
            aria-selected="false"
            class="tk-segmented__item"
            title="Word / Excel 批量导入"
            @click="router.push({
              path: '/word-import',
              query: { subjectId: draft.subjectId, chapterId: draft.chapterId, unitId: draft.unitId || undefined },
            })"
          >
            <el-icon><UploadFilled /></el-icon>Word / Excel 批量导入
          </button>
        </div>
        <div class="autosave-status">
          <span class="status-dot" />
          <span v-if="autosaving">正在保存本地草稿…</span>
          <span v-else-if="lastAutosavedAt">草稿已于 {{ new Date(lastAutosavedAt).toLocaleTimeString('zh-CN') }} 保存</span>
          <span v-else>每 60 秒自动保存草稿</span>
        </div>
      </div>
      <div class="editor-actions-bar__right">
        <span class="tk-kbd-hint" aria-hidden="true"><kbd class="tk-kbd">Ctrl</kbd><kbd class="tk-kbd">S</kbd></span>
        <el-button type="primary" :icon="Check" :loading="saving" :disabled="saving || leavingAfterSave" title="保存题目（Ctrl+S）" @click="save">保存题目</el-button>
      </div>
    </div>

    <FormulaCompatibilityNotice :fields="questionFormulaFields(draft)" />

    <div class="editor-card surface">
      <div class="editor-grid editor-grid--meta">
        <el-form-item label="题型" required>
          <el-select v-model="draft.type" @change="onTypeChanged">
            <el-option v-for="type in typeOptions" :key="type.code" :label="type.name" :value="type.code" :disabled="!type.isEnabled" />
          </el-select>
        </el-form-item>
        <el-form-item label="学科" required>
          <el-select v-model="draft.subjectId" filterable @change="onSubjectChanged">
            <el-option v-for="subject in appStore.subjects" :key="subject.id" :label="subject.name" :value="subject.id" />
          </el-select>
        </el-form-item>
        <el-form-item label="章节" required>
          <el-select v-model="draft.chapterId" filterable @change="onChapterChanged">
            <el-option v-for="chapter in chapterOptions" :key="chapter.id" :label="chapter.name" :value="chapter.id" />
          </el-select>
        </el-form-item>
        <el-form-item label="单元（可选）">
          <UnitSelect v-model="draft.unitId" :chapter="chapterOptions.find((chapter) => chapter.id === draft.chapterId)" @change="syncSidebarSelection(); touch()" />
        </el-form-item>
        <el-form-item label="标签" class="editor-meta-tags">
          <el-select v-model="draft.tagIds" multiple filterable allow-create default-first-option placeholder="选择或输入新标签" @change="touch">
            <el-option v-for="tag in appStore.tags" :key="tag.id" :label="tag.name" :value="tag.id" />
          </el-select>
        </el-form-item>
      </div>

      <div class="form-section">
        <label>题干 <span>*</span></label>
        <RichTextEditor
          v-model="draft.stem"
          placeholder="请输入完整题干，可直接粘贴文字或图片"
          :min-height="130"
          toolbar-mode="hidden"
          context-tools
          @update:model-value="touch"
        />
      </div>

      <div v-if="needsOptions" class="form-section">
        <div class="form-section__heading">
          <label>选项 <span>*</span></label>
          <el-button v-if="!isJudgment" size="small" :icon="Plus" @click="addOption">新增选项</el-button>
        </div>
        <div ref="optionListRoot" class="option-list">
          <div v-for="(option, index) in draft.options" :key="option.id" class="option-item">
            <span
              v-if="!isJudgment"
              class="option-drag-handle"
              aria-label="拖动调整选项顺序"
              title="按住拖动调整顺序"
            >⠿</span>
            <div class="option-letter">{{ String.fromCharCode(65 + index) }}</div>
            <RichTextEditor
              :model-value="option.content"
              :placeholder="`选项 ${String.fromCharCode(65 + index)}`"
              :min-height="48"
              toolbar-mode="hidden"
              context-tools
              @update:model-value="updateOptionContent(index, $event)"
            />
            <div v-if="!isJudgment" class="option-actions">
              <el-button text circle size="small" type="danger" title="删除" @click="removeOption(index)"><el-icon><Delete /></el-icon></el-button>
            </div>
          </div>
        </div>
      </div>

      <div class="editor-grid editor-grid--content">
        <div class="form-section">
          <label>答案 <span>*</span></label>
          <div v-if="draft.answerReviewRequired" class="answer-review" role="alert">
            选项顺序或内容已变化，请按当前选项核对答案。
            <el-button size="small" type="warning" @click="confirmOptionAnswer">已核对答案</el-button>
          </div>
          <RichTextEditor
            v-model="draft.answer"
            placeholder="请输入标准答案；选择题可填写 A 或 A、B、C"
            :min-height="100"
            toolbar-mode="hidden"
            context-tools
            @update:model-value="touch"
          />
        </div>
        <div class="form-section">
          <label>解析</label>
          <RichTextEditor
            v-model="draft.explanation"
            placeholder="请输入解题思路、知识点或评分说明"
            :min-height="100"
            toolbar-mode="hidden"
            context-tools
            @update:model-value="touch"
          />
        </div>
      </div>
    </div>

    <el-dialog
      v-model="duplicateDialogOpen"
      :title="duplicateCheck?.status === 'exact' ? '发现完全重复题目' : '发现疑似重复题目'"
      width="760px"
      :close-on-click-modal="false"
      @closed="onDuplicateDialogClosed"
    >
      <template v-if="duplicateCheck?.candidate">
        <div class="duplicate-warning">
          系统根据题干、选项和答案判断为{{ duplicateCheck.status === 'exact' ? '完全重复' : '疑似重复' }}，请由您决定如何处理。
        </div>
        <div class="duplicate-compare">
          <article>
            <header><strong>正在保存的题目</strong><el-tag size="small">当前内容</el-tag></header>
            <QuestionStemSummary class="duplicate-compare__stem" :content="draft.stem" :lines="3" />
            <small>{{ questionTypeLabel(draft.type, appStore.questionTypes) }} · {{ chapterOptions.find((item) => item.id === draft.chapterId)?.name ?? '未选择章节' }}</small>
          </article>
          <article>
            <header>
              <strong>题库中的相似题</strong>
              <el-tag size="small" type="warning">相似度 {{ duplicateCheck.candidate.similarityPercent }}%</el-tag>
            </header>
            <QuestionStemSummary
              class="duplicate-compare__stem"
              :text="duplicateCheck.candidate.stemPreview"
              :lines="3"
            />
            <small>{{ questionTypeLabel(duplicateCheck.candidate.type, appStore.questionTypes) }} · {{ duplicateCheck.candidate.subjectName }} / {{ duplicateCheck.candidate.chapterName }}</small>
          </article>
        </div>
        <p v-if="isEditing" class="duplicate-note">
          选择“覆盖已有题目”会把当前内容写入上方相似题；您正在编辑的这条题目会保持修改前的已保存内容。
        </p>
      </template>
      <template #footer>
        <el-button @click="chooseDuplicateAction('skip')">取消本次录入</el-button>
        <el-button @click="chooseDuplicateAction('overwrite')">覆盖已有题目</el-button>
        <el-button type="primary" @click="chooseDuplicateAction('keep')">仍然录入新题</el-button>
      </template>
    </el-dialog>
  </section>
</template>

<style scoped>
.answer-review {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  margin-bottom: 10px;
  color: var(--tk-warning);
  background: var(--tk-warning-soft);
  border: 1px solid var(--tk-warning-border);
  border-radius: var(--tk-radius-sm);
  font-size: var(--tk-text-sm);
}

.editor-page {
  height: 100%;
}

.editor-page > :deep(.formula-compatibility-notice) {
  max-width: 1180px;
  margin: 0 auto 14px;
}

.editor-card {
  max-width: 1180px;
  margin: 0 auto;
  padding: 22px 24px 26px;
}

.editor-grid {
  display: grid;
  gap: 14px;
}

.duplicate-warning {
  padding: 12px 14px;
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

.duplicate-compare small,
.duplicate-note {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.7;
}

.duplicate-note {
  margin: 12px 0 0;
}

.editor-grid--meta {
  padding-bottom: 18px;
  border-bottom: 1px solid var(--tk-border-subtle);
  grid-template-columns: minmax(150px, 0.85fr) minmax(170px, 1fr) minmax(220px, 1.35fr) minmax(170px, 1fr);
}

.editor-meta-tags {
  grid-column: 1 / -1;
}

.editor-grid--content {
  grid-template-columns: 1fr 1fr;
}

.editor-grid :deep(.el-form-item) {
  margin-bottom: 0;
}

.editor-grid :deep(.el-select) {
  width: 100%;
}

.form-section {
  margin-top: 20px;
}

.form-section > label,
.form-section__heading label {
  margin-bottom: 8px;
  display: block;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.form-section label span {
  color: var(--tk-danger);
}

.form-section__heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.option-list {
  display: grid;
  gap: 10px;
}

.option-item {
  display: grid;
  grid-template-columns: 20px 34px minmax(0, 1fr) 36px;
  align-items: center;
  gap: 8px;
}

.option-drag-handle {
  display: grid;
  place-items: center;
  color: var(--tk-ink-subtle);
  cursor: grab;
  font-size: 16px;
  line-height: 1;
  touch-action: none;
  user-select: none;
}

.option-drag-handle:active {
  cursor: grabbing;
}

.option-letter {
  width: 32px;
  height: 32px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-sm);
  font-weight: 700;
}

.option-actions {
  display: flex;
  justify-content: center;
}

.option-item.is-drag-chosen {
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-50);
  box-shadow: inset 0 0 0 1px var(--tk-brand-300);
}

.option-item.is-drag-ghost {
  opacity: 0.35;
}

.option-item.is-dragging,
.option-item.sortable-fallback {
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-surface);
  box-shadow: var(--tk-shadow-md);
}

.editor-actions-bar {
  position: sticky;
  top: -20px;
  z-index: 6;
  min-height: 60px;
  margin: -20px -24px 20px;
  padding: 10px 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-glass);
  box-shadow: var(--tk-shadow-xs);
  backdrop-filter: blur(12px);
}

.editor-actions-bar__left {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 14px;
  min-width: 0;
}

.autosave-status {
  display: flex;
  align-items: center;
  gap: 8px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
}

.editor-actions-bar__right {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-shrink: 0;
}

@media (max-width: 1280px) {
  .editor-actions-bar {
    top: -16px;
    margin: -16px -18px 18px;
    padding: 10px 18px;
  }

  .editor-grid--meta {
    grid-template-columns: repeat(3, minmax(140px, 1fr));
  }
}

@media (max-width: 1120px) {
  .editor-grid--meta {
    grid-template-columns: repeat(2, 1fr);
  }
}
</style>

<script setup lang="ts">
import { computed, defineAsyncComponent, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { MagicStick, View, Delete, Top, Bottom, DocumentChecked, Back, Rank } from '@element-plus/icons-vue'
import SubjectTree from '../components/SubjectTree.vue'
import AppContextMenu from '../components/AppContextMenu.vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { usePaperReplacement } from '../composables/usePaperReplacement'
import { usePaperSortables, type PaperBuilderMode } from '../composables/usePaperSortables'
import { useAppStore } from '../stores/app'
import { configurePaperQuestionTypeOrder, usePaperStore } from '../stores/paper'
import { useQuestionBankStore } from '../stores/questionBank'
import { errorMessage } from '../services/errors'
import { backend } from '../services/backend'
import { applyPaperFormulaChange } from '../utils/paperFormula'
import type { PaperCanvasFormulaChange } from '../utils/paperLayout'
import {
  type Paper,
  type Question,
  type QuestionSummary,
  type QuestionType,
  type TemplateLayoutPreview,
  type WordTemplate,
} from '../types/domain'
import type { ContextMenuItem } from '../types/contextMenu'
import { effectiveQuestionTypes, enabledQuestionTypes, questionTypeLabel } from '../utils/questionTypes'
import { questionTypeBadgeClass } from '../utils/questionTypeTone'
import { resolvePaperBuilderEntryMode } from '../utils/paperBuilderNavigation'

const PaperExportDialog = defineAsyncComponent(() => import('../components/PaperExportDialog.vue'))
const PaperCanvasEditor = defineAsyncComponent(() => import('../components/PaperCanvasEditor.vue'))
const QuestionPreviewDrawer = defineAsyncComponent(() => import('../components/QuestionPreviewDrawer.vue'))
const RandomDrawDialog = defineAsyncComponent(() => import('../components/RandomDrawDialog.vue'))

const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const paperStore = usePaperStore()
const route = useRoute()
const mode = ref<PaperBuilderMode>('manual')
const exportDialogOpen = ref(false)
const previewTemplates = ref<WordTemplate[]>([])
const selectedPreviewTemplateId = ref('')
const previewTemplate = ref<TemplateLayoutPreview | null>(null)
const previewTemplateLoading = ref(false)
const previewTemplateError = ref('')
const previewEntering = ref(false)
const canvasEditorKey = ref(0)
const canvasEditorRef = ref<{ flushLayout?: () => void } | null>(null)
const autoSubjectId = ref('')
const autoChapterIds = ref<string[]>([])
const paperItemsRoot = ref<HTMLElement | null>(null)
const selectedListRoot = ref<HTMLElement | null>(null)
const questionPreviewOpen = ref(false)
const previewQuestion = ref<Question | null>(null)
const questionContextMenuOpen = ref(false)
const questionContextMenuX = ref(0)
const questionContextMenuY = ref(0)
const questionContextMenuTitle = ref('')
const contextQuestion = ref<QuestionSummary | Question | null>(null)
const questionContextMenuItems: ContextMenuItem[] = [
  { id: 'view-question', label: '查看试题内容' },
]
let previewTemplateLoadSequence = 0

const questionTypeDefinitions = computed(() => effectiveQuestionTypes(appStore.questionTypes))
const enabledTypeDefinitions = computed(() => enabledQuestionTypes(appStore.questionTypes))
const questionTypeCodes = computed(() => questionTypeDefinitions.value.map((definition) => definition.code))

function typeName(type: QuestionType) {
  return questionTypeLabel(type, appStore.questionTypes)
}

const batchDrawDialogOpen = ref(false)
const batchDrawDialogMounted = ref(false)

bankStore.initializeFilters({ deleted: false, pageSize: 50 })
paperStore.normalizeCurrentItems()

const typeCounts = computed(() => paperStore.current.items.reduce<Record<string, number>>((counts, item) => {
  counts[item.snapshot.type] = (counts[item.snapshot.type] ?? 0) + 1
  return counts
}, {}))
const groupedItems = computed(() => questionTypeCodes.value
  .map((type) => ({ type, items: paperStore.current.items.filter((item) => item.snapshot.type === type) }))
  .filter((group) => group.items.length))
const selectedPreviewTemplate = computed(() => previewTemplates.value.find(
  (template) => template.id === selectedPreviewTemplateId.value,
) ?? null)
const previewPageDescription = computed(() => {
  if (!previewTemplate.value) return '标准 A4 页面'
  const width = previewTemplate.value.page.widthTwips / 1440 * 25.4
  const height = previewTemplate.value.page.heightTwips / 1440 * 25.4
  const columns = previewTemplate.value.page.columnCount > 1
    ? `，${previewTemplate.value.page.columnCount} 栏`
    : '，单栏'
  const pageNumber = previewTemplate.value.pageNumberFormat ? '，保留动态页码' : ''
  return `${width.toFixed(1)} × ${height.toFixed(1)} 毫米${columns}${pageNumber}`
})

usePaperSortables({
  mode,
  selectedListRoot,
  paperItemsRoot,
  groupedItems,
  reorderItemsWithinType: (type, orderedIds) => paperStore.reorderItemsWithinType(type, orderedIds),
})

const {
  replacementDialogOpen,
  replacementTarget,
  replacementCandidates,
  replacementQuestionId,
  replacementLoading,
  replacementError,
  replacementPage,
  replacementPageSize,
  replacementPageItems,
  replacementScopeText,
  openReplacement,
  confirmReplacement,
  resetReplacementDialog,
} = usePaperReplacement({
  paperStore,
  bankStore,
  autoSubjectId,
  autoChapterIds,
})

function syncAutoScopeFromCurrentPaper() {
  const config = paperStore.current.generationConfig
  if (paperStore.current.compositionMode === 'automatic' && config) {
    autoSubjectId.value = config.subjectId ?? ''
    autoChapterIds.value = [...config.chapterIds]
  } else {
    autoSubjectId.value = ''
    autoChapterIds.value = []
  }
}

onMounted(() => {
  void bankStore.load()
  syncAutoScopeFromCurrentPaper()
  mode.value = resolvePaperBuilderEntryMode(
    route.query.view,
    paperStore.current.rowVersion > 0 || paperStore.current.items.length > 0,
  )
})

watch(() => paperStore.sessionSequence, () => {
  syncAutoScopeFromCurrentPaper()
})

watch(questionTypeCodes, (codes) => {
  configurePaperQuestionTypeOrder(codes)
  paperStore.normalizeCurrentItems()
}, { immediate: true })

function selectTree(payload: { subjectId?: string; chapterId?: string; unitId?: string; unassignedUnit?: boolean }) {
  bankStore.filters.subjectId = payload.subjectId
  bankStore.filters.chapterId = payload.chapterId
  bankStore.filters.unitId = payload.unitId
  bankStore.filters.unassignedUnit = Boolean(payload.unassignedUnit)
  bankStore.filters.page = 1
  void bankStore.load()
}

function applyManualFilters() {
  bankStore.filters.page = 1
  void bankStore.load()
}

function clearManualTags() {
  bankStore.filters.tagIds = []
  applyManualFilters()
}

function loadManualPage(page: number) {
  bankStore.filters.page = page
  void bankStore.load()
}

function changeManualPageSize(pageSize: number) {
  bankStore.filters.pageSize = pageSize
  bankStore.filters.page = 1
  void bankStore.load()
}

function openBatchDrawDialog() {
  batchDrawDialogMounted.value = true
  batchDrawDialogOpen.value = true
}

function addRandomQuestions(selected: Question[], paperId: string) {
  if (!batchDrawDialogOpen.value || paperStore.current.id !== paperId) return
  paperStore.current.compositionMode = 'manual'
  paperStore.current.generationConfig = null
  const added = paperStore.addQuestions(selected)
  if (!added) {
    ElMessage.warning('本次抽到的题目均已在右侧，未重复加入。')
  } else {
    ElMessage.success(`已随机抽取并加入 ${added} 道题`)
  }
}

function templateCanPreview(template: WordTemplate) {
  return template.fileAvailable
    && template.regionConfigured
    && template.packageKind === 'document'
    && template.analysisStatus !== 'failed'
}

function templateOptionLabel(template: WordTemplate) {
  if (!template.fileAvailable) return `${template.name}（文件缺失）`
  if (!template.regionConfigured) return `${template.name}（未配置试题区域）`
  if (template.packageKind !== 'document') return `${template.name}（不是 DOCX 文档）`
  if (template.analysisStatus === 'failed') return `${template.name}（分析失败）`
  return template.isDefault ? `${template.name}（默认）` : template.name
}

function invalidatePreview() {
  previewTemplateLoadSequence++
  previewEntering.value = false
  previewTemplateLoading.value = false
  previewTemplateError.value = ''
  previewTemplate.value = null
  selectedPreviewTemplateId.value = ''
  if (mode.value === 'preview') mode.value = 'manual'
}
watch(() => paperStore.sessionSequence, invalidatePreview, { flush: 'sync' })
onBeforeUnmount(invalidatePreview)

async function applyPreviewTemplate(templateId: string, resetLayout: boolean, requestSequence: number) {
  previewTemplateLoading.value = true
  previewTemplateError.value = ''
  try {
    const loadedPreview = templateId
      ? await backend.getTemplateLayoutPreview(templateId)
      : null
    if (requestSequence !== previewTemplateLoadSequence) return
    previewTemplate.value = loadedPreview
    selectedPreviewTemplateId.value = templateId
    if ((paperStore.current.preferredTemplateId ?? '') !== templateId) {
      paperStore.current.preferredTemplateId = templateId || null
      paperStore.current.updatedAt = Date.now()
    }
    if (resetLayout) {
      paperStore.current.layout = null
      paperStore.current.layoutUpdatedAt = Date.now()
    }
    // Entering preview loads the template before the canvas is mounted. Only
    // force a remount when an already-visible canvas changes templates.
    if (mode.value === 'preview') canvasEditorKey.value += 1
  } catch (reason) {
    if (requestSequence !== previewTemplateLoadSequence) return
    previewTemplateError.value = errorMessage(reason, '读取模板排版预览失败')
    throw reason
  } finally {
    if (requestSequence === previewTemplateLoadSequence) previewTemplateLoading.value = false
  }
}

async function loadPreviewTemplates(requestSequence: number) {
  previewTemplateLoading.value = true
  previewTemplateError.value = ''
  try {
    const [templates, settings] = await Promise.all([
      backend.listTemplates(),
      backend.getSettings(),
    ])
    if (requestSequence !== previewTemplateLoadSequence) return
    previewTemplates.value = templates
    const usable = templates.filter(templateCanPreview)
    const currentId = paperStore.current.preferredTemplateId ?? ''
    if (paperStore.current.layout) {
      if (currentId && !usable.some(template => template.id === currentId)) {
        selectedPreviewTemplateId.value = currentId
        previewTemplate.value = null
        previewTemplateError.value = '原排版模板不可用，已保留手工排版。可选择其他模板重新排版。'
        return
      }
      await applyPreviewTemplate(currentId, false, requestSequence)
      return
    }
    const target = usable.find((template) => template.id === currentId)
      ?? usable.find((template) => template.id === settings.defaultTemplateId)
      ?? usable.find((template) => template.isDefault)
      ?? usable[0]
    const targetId = target?.id ?? ''
    const changedTemplate = targetId !== currentId
    await applyPreviewTemplate(targetId, changedTemplate, requestSequence)
  } catch (reason) {
    if (requestSequence !== previewTemplateLoadSequence) return
    previewTemplateError.value = errorMessage(reason, '读取可用模板失败')
    ElMessage.error(previewTemplateError.value)
  } finally {
    if (requestSequence === previewTemplateLoadSequence) previewTemplateLoading.value = false
  }
}

async function enterPreview() {
  if (previewEntering.value) return
  const requestSequence = ++previewTemplateLoadSequence
  previewEntering.value = true
  try {
    // Loading first prevents a large paper from being laid out once without a
    // template and then immediately laid out a second time with the template.
    await loadPreviewTemplates(requestSequence)
    if (requestSequence === previewTemplateLoadSequence) mode.value = 'preview'
  } finally {
    if (requestSequence === previewTemplateLoadSequence) previewEntering.value = false
  }
}

async function changePreviewTemplate(templateId: string) {
  const previousId = paperStore.current.preferredTemplateId ?? ''
  if (templateId === previousId) return
  const requestSequence = ++previewTemplateLoadSequence
  if (paperStore.current.layout) {
    try {
      await ElMessageBox.confirm(
        '切换模板会按新模板重新生成当前画布，已经手工调整的分页和样式会被覆盖。是否继续？',
        '切换排版模板',
        {
          confirmButtonText: '切换并重新排版',
          cancelButtonText: '取消',
          type: 'warning',
        },
      )
    } catch {
      if (requestSequence === previewTemplateLoadSequence) selectedPreviewTemplateId.value = previousId
      return
    }
  }
  try {
    if (requestSequence !== previewTemplateLoadSequence) return
    await applyPreviewTemplate(templateId, true, requestSequence)
    if (requestSequence !== previewTemplateLoadSequence) return
    ElMessage.success(templateId ? '已按所选模板重新生成预览' : '已恢复标准 A4 排版')
  } catch (reason) {
    if (requestSequence !== previewTemplateLoadSequence) return
    selectedPreviewTemplateId.value = previousId
    ElMessage.error(errorMessage(reason, '切换模板失败'))
  }
}

async function readCandidate(question: QuestionSummary): Promise<Question> {
  const full = await backend.getQuestion(question.id)
  if (!full || full.deletedAt || full.contentVersion !== question.contentVersion) {
    await bankStore.load()
    throw new Error('题目已变更，列表已刷新，请重新选择')
  }
  return full
}

async function addQuestion(question: QuestionSummary) {
  const paperId = paperStore.current.id
  try {
    const full = await readCandidate(question)
    if (paperStore.current.id !== paperId) throw new Error('当前试卷已切换，请重新添加题目')
    paperStore.current.compositionMode = 'manual'
    paperStore.current.generationConfig = null
    const added = paperStore.addQuestions([full])
    if (added) ElMessage.success('已加入当前试卷')
  } catch (reason) { ElMessage.error(errorMessage(reason, '读取题目失败')) }
}

function openQuestionContextMenu(event: MouseEvent, question: QuestionSummary | Question) {
  const target = event.target as HTMLElement | null
  if (target?.closest('button, input, textarea, select, a, [contenteditable="true"], [role="button"], [role="textbox"]')) return
  event.preventDefault()
  contextQuestion.value = question
  questionContextMenuTitle.value = question.stem.plainText || '当前题目'
  questionContextMenuX.value = event.clientX
  questionContextMenuY.value = event.clientY
  questionContextMenuOpen.value = true
}

let previewRead = 0
onBeforeUnmount(() => { previewRead++ })
async function handleQuestionContextMenu(item: ContextMenuItem) {
  if (item.id !== 'view-question' || !contextQuestion.value) return
  const request = ++previewRead, question = contextQuestion.value
  try {
    // Paper rows carry an immutable snapshot; candidate rows load current details.
    const full = 'answer' in question ? question as Question : await readCandidate(question)
    if (request !== previewRead) return
    previewQuestion.value = full
    questionPreviewOpen.value = true
  } catch (reason) { ElMessage.error(errorMessage(reason, '读取题目失败')) }
}

let paperActionRevision = 0
watch([() => paperStore.sessionSequence, () => paperStore.transitioning], () => { paperActionRevision++ }, { flush: 'sync' })
onBeforeUnmount(() => { paperActionRevision++ })

async function clearPaper() {
  if (paperStore.transitioning || !paperStore.current.items.length) return
  const revision = paperActionRevision
  try {
    await ElMessageBox.confirm('清空当前试卷中的全部题目？题库原题不会被删除。', '清空当前试卷', {
      type: 'warning', confirmButtonText: '清空', cancelButtonText: '取消',
    })
  } catch {
    return
  }
  if (revision === paperActionRevision && !paperStore.transitioning) paperStore.clear()
}

async function savePaper(status: 'draft' | 'saved') {
  if (status === 'saved' && !paperStore.current.items.length) {
    ElMessage.warning('当前试卷还没有题目')
    return
  }
  canvasEditorRef.value?.flushLayout?.()
  try {
    const alreadySaved = paperStore.current.rowVersion > 0 && paperStore.current.status === status && !paperStore.isDirty
    const createsArchive = paperStore.current.status === 'saved'
    await paperStore.save(status)
    if (alreadySaved) ElMessage.info('试卷已保存，没有新的修改')
    else ElMessage.success(status === 'saved' ? (createsArchive ? '已另存为新试卷，原历史试卷保留' : '试卷与题目快照已保存到历史记录') : '试卷草稿已保存')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '保存试卷失败'))
  }
}

function onCanvasLayoutChanged() {
  const timestamp = Date.now()
  paperStore.current.layoutUpdatedAt = timestamp
  paperStore.current.updatedAt = timestamp
}

function onCanvasFormulaChanged(change: PaperCanvasFormulaChange) {
  if (!applyPaperFormulaChange(paperStore.current, change)) {
    ElMessage.error('公式未能写入当前试卷，请重新生成排版后重试。')
    return false
  }
  return true
}

function openExportDialog() {
  canvasEditorRef.value?.flushLayout?.()
  exportDialogOpen.value = true
}

async function preparePaperForExport(): Promise<Paper> {
  canvasEditorRef.value?.flushLayout?.()
  return paperStore.save('saved')
}

async function startNewPaper() {
  try {
    if (await paperStore.newPaper()) mode.value = 'manual'
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '未能新建试卷，当前编辑内容已保留'))
  }
}
</script>

<template>
  <div v-if="mode === 'manual'" class="app-page">
    <SubjectTree
        title="题目分类"
      :selected-subject-id="bankStore.filters.subjectId"
      :selected-chapter-id="bankStore.filters.chapterId"
      :selected-unit-id="bankStore.filters.unitId"
      :unassigned-unit="bankStore.filters.unassignedUnit"
      @select="selectTree"
    />
    <section class="page-main manual-page">
      <div class="paper-stepper surface" role="navigation" aria-label="组卷流程">
        <button type="button" class="paper-step is-active"><span>1</span>挑选试题</button>
        <i class="paper-step__line" aria-hidden="true" />
        <button type="button" class="paper-step" :disabled="!paperStore.current.items.length" @click="mode = 'edit'"><span>2</span>编排调序</button>
        <i class="paper-step__line" aria-hidden="true" />
        <button type="button" class="paper-step" :disabled="!paperStore.current.items.length || previewEntering" @click="enterPreview"><span>3</span>排版与导出</button>
      </div>
      <div class="manual-layout">
        <div class="candidate-card surface">
          <div class="candidate-filter">
            <el-input v-model="bankStore.filters.keyword" aria-label="搜索题目" placeholder="搜索题目" clearable @change="applyManualFilters" />
            <el-select v-model="bankStore.filters.type" aria-label="题型筛选" clearable placeholder="全部题型" @change="applyManualFilters">
              <el-option v-for="definition in enabledTypeDefinitions" :key="definition.code" :label="definition.name" :value="definition.code" />
            </el-select>
            <el-select
              v-model="bankStore.filters.tagIds"
              class="candidate-filter__tags"
              aria-label="标签筛选"
              multiple
              filterable
              collapse-tags
              collapse-tags-tooltip
              clearable
              :reserve-keyword="false"
              :multiple-limit="100"
              placeholder="按标签筛选"
              @change="applyManualFilters"
            >
              <el-option v-for="tag in appStore.tags" :key="tag.id" :label="tag.name" :value="tag.id" />
            </el-select>
            <el-select
              v-model="bankStore.filters.tagMatchMode"
              aria-label="多标签匹配方式"
              :disabled="bankStore.filters.tagIds.length < 2"
              title="全部标签：同时包含所有已选标签；任一标签：包含其中至少一个。"
              @change="applyManualFilters"
            >
              <el-option label="全部标签" value="all" />
              <el-option label="任一标签" value="any" />
            </el-select>
          </div>
          <div v-loading="bankStore.loading" class="candidate-list">
            <div v-if="bankStore.error" class="candidate-empty" role="alert">
              <span>{{ bankStore.error }}</span>
              <el-button type="primary" link @click="bankStore.load()">重新加载</el-button>
            </div>
            <template v-else>
              <div
                v-for="question in bankStore.questions"
                :key="question.id"
                class="candidate-row"
                @contextmenu="openQuestionContextMenu($event, question)"
              >
                <span :class="questionTypeBadgeClass(question.type, appStore.questionTypes)">{{ typeName(question.type) }}</span>
                <div>
                  <QuestionStemSummary class="candidate-row__stem" :content="question.stem" :lines="2" />
                  <span class="candidate-row__meta">{{ question.subjectName }} · {{ question.chapterName }} · {{ question.unitName || '未分单元' }}</span>
                  <div v-if="question.tags.length" class="candidate-row__tags">
                    <el-tag
                      v-for="tag in question.tags.slice(0, 2)"
                      :key="tag.id"
                      :title="tag.name"
                      size="small"
                      type="info"
                      effect="plain"
                    >{{ tag.name }}</el-tag>
                    <el-tooltip v-if="question.tags.length > 2" :content="question.tags.slice(2).map((tag) => tag.name).join('、')" placement="top">
                      <el-tag size="small" type="info" effect="plain" tabindex="0">+{{ question.tags.length - 2 }}</el-tag>
                    </el-tooltip>
                  </div>
                </div>
                <el-button
                  size="small"
                  :disabled="paperStore.selectedQuestionIds.has(question.id)"
                  @click="addQuestion(question)"
                >{{ paperStore.selectedQuestionIds.has(question.id) ? '已加入' : '加入' }}</el-button>
              </div>
              <div v-if="!bankStore.loading && !bankStore.questions.length" class="candidate-empty">
                <span>当前页没有符合条件的题目，可以调整筛选条件。</span>
                <el-button v-if="bankStore.filters.tagIds.length" type="primary" link @click="clearManualTags">清空标签筛选</el-button>
              </div>
            </template>
          </div>
          <div v-if="!bankStore.error" class="candidate-pagination">
            <span>共 {{ bankStore.total }} 道，当前第 {{ bankStore.filters.page }} 页</span>
            <el-pagination
              :current-page="bankStore.filters.page"
              :page-size="bankStore.filters.pageSize"
              :page-sizes="[20, 50, 100]"
              :total="bankStore.total"
              background
              layout="sizes, prev, pager, next"
              @current-change="loadManualPage"
              @size-change="changeManualPageSize"
            />
          </div>
        </div>
        <aside class="selected-panel surface">
          <div class="selected-panel__header">
            <strong>已选题目 <span>{{ paperStore.current.items.length }}</span></strong>
            <div class="selected-panel__actions">
              <el-button plain type="primary" size="small" :icon="MagicStick" @click="openBatchDrawDialog">随机抽题</el-button>
              <el-button text type="primary" size="small" :disabled="paperStore.saving || paperStore.transitioning" @click="startNewPaper">新建试卷</el-button>
              <el-button text type="danger" size="small" @click="clearPaper">清空题目</el-button>
            </div>
          </div>
          <el-input v-model="paperStore.current.title" placeholder="试卷标题（可稍后修改）" />
          <div v-if="groupedItems.length" class="selected-breakdown" aria-label="已选题型分布">
            <span v-for="group in groupedItems" :key="group.type" class="selected-breakdown__chip tabular-nums">
              {{ typeName(group.type) }} <b>{{ group.items.length }}</b>
            </span>
          </div>
          <div ref="selectedListRoot" class="selected-list">
            <div
              v-for="(item, index) in paperStore.current.items"
              :key="item.id"
              class="selected-row"
              :data-paper-item-id="item.id"
              :data-question-type="item.snapshot.type"
              title="长按题目区域约 0.4 秒后拖动排序"
              @contextmenu="openQuestionContextMenu($event, item.snapshot)"
            >
              <span>{{ index + 1 }}</span>
              <QuestionStemSummary :content="item.snapshot.stem" :lines="2" />
              <el-button text circle type="danger" :icon="Delete" @click="paperStore.removeItem(item.id)" />
            </div>
            <div v-if="!paperStore.current.items.length" class="selected-empty">从左侧加入题目后，会在这里显示。</div>
          </div>
          <el-button type="primary" :disabled="!paperStore.current.items.length" @click="mode = 'edit'">进入试卷编辑</el-button>
        </aside>
      </div>
    </section>
  </div>

  <section v-else-if="mode === 'edit'" class="page-main paper-edit-page">
    <div class="paper-stepper surface" role="navigation" aria-label="组卷流程">
      <button type="button" class="paper-step is-done" @click="mode = 'manual'"><span>1</span>挑选试题</button>
      <i class="paper-step__line is-done" aria-hidden="true" />
      <button type="button" class="paper-step is-active"><span>2</span>编排调序</button>
      <i class="paper-step__line" aria-hidden="true" />
      <button type="button" class="paper-step" :disabled="!paperStore.current.items.length || previewEntering" @click="enterPreview"><span>3</span>排版与导出</button>
    </div>
    <div class="paper-edit-toolbar" role="toolbar" aria-label="试卷编辑操作">
      <div class="paper-sort-tip">
        <el-icon><Rank /></el-icon>
        <span>长按题目的编号或内容区域约 0.4 秒并拖动，可调整同一题型内的试题顺序</span>
      </div>
      <div class="paper-edit-toolbar__actions">
        <el-button :icon="Back" @click="mode = 'manual'">返回选题</el-button>
        <el-button v-if="paperStore.current.status === 'draft'" :loading="paperStore.saving" @click="savePaper('draft')">保存草稿</el-button>
        <el-button :loading="paperStore.saving" @click="savePaper('saved')">{{ paperStore.current.status === 'saved' ? '另存为新试卷' : '保存到历史试卷' }}</el-button>
        <el-button type="primary" :icon="View" :loading="previewEntering" @click="enterPreview">排版与打印</el-button>
      </div>
    </div>
    <div class="paper-edit-layout">
      <div ref="paperItemsRoot" class="paper-items">
        <el-input v-model="paperStore.current.title" size="large" class="paper-title-input" />
        <section v-for="group in groupedItems" :key="group.type" class="paper-group surface">
          <h3>{{ typeName(group.type) }} <span>{{ group.items.length }} 题</span></h3>
          <div class="paper-sortable-list" :data-question-type="group.type">
            <div
              v-for="(item, itemIndex) in group.items"
              :key="item.id"
              class="paper-item-row"
              :data-paper-item-id="item.id"
              @contextmenu="openQuestionContextMenu($event, item.snapshot)"
            >
              <span class="paper-item-index">{{ item.position + 1 }}</span>
              <div class="paper-item-content" title="长按题目区域约 0.4 秒后拖动排序">
                <QuestionStemSummary class="paper-item-content__stem" :content="item.snapshot.stem" :lines="2" />
                <span>{{ item.snapshot.subjectName }} · {{ item.snapshot.chapterName }}</span>
              </div>
              <div class="paper-item-actions">
                <el-button text circle :icon="Top" :disabled="itemIndex === 0" @click="paperStore.moveItemWithinType(item.id, -1)" />
                <el-button text circle :icon="Bottom" :disabled="itemIndex === group.items.length - 1" @click="paperStore.moveItemWithinType(item.id, 1)" />
                <el-button text type="primary" @click="openReplacement(item)">替换</el-button>
                <el-button text type="danger" @click="paperStore.removeItem(item.id)">移除</el-button>
              </div>
            </div>
          </div>
        </section>
      </div>
      <aside class="paper-structure surface">
        <strong>试卷结构 <span>{{ paperStore.current.items.length }} 题</span></strong>
        <div v-for="definition in questionTypeDefinitions" :key="definition.code" class="summary-row">
          <span>{{ definition.name }}</span><strong>{{ typeCounts[definition.code] ?? 0 }} 题</strong>
        </div>
        <el-button type="primary" :icon="View" :loading="previewEntering" @click="enterPreview">排版与打印</el-button>
      </aside>
    </div>
  </section>

  <section v-else class="paper-preview-page">
    <div class="preview-toolbar">
      <el-button :icon="Back" @click="mode = 'edit'">返回修改</el-button>
      <strong>试卷排版与打印</strong>
      <div>
        <el-button v-if="paperStore.current.status === 'draft'" :loading="paperStore.saving" @click="savePaper('draft')">保存草稿</el-button>
        <el-button :loading="paperStore.saving" @click="savePaper('saved')">{{ paperStore.current.status === 'saved' ? '另存为新试卷' : '保存到历史试卷' }}</el-button>
        <el-button
          type="primary"
          :icon="DocumentChecked"
          :disabled="!paperStore.current.items.length"
          @click="openExportDialog"
        >{{ '导出 Word' }}</el-button>
      </div>
    </div>
    <div class="preview-workspace">
      <PaperCanvasEditor
        ref="canvasEditorRef"
        :key="canvasEditorKey"
        v-model="paperStore.current.layout"
        :paper="paperStore.current"
        :template-preview="previewTemplate"
        :question-types="questionTypeDefinitions"
        :apply-formula-change="onCanvasFormulaChanged"
        @changed="onCanvasLayoutChanged"
      >
        <template #settings>
          <aside class="preview-settings surface">
            <h3>排版内容</h3>
            <el-form-item label="排版模板">
              <el-select
                v-model="selectedPreviewTemplateId"
                :loading="previewTemplateLoading"
                placeholder="请选择模板"
                @change="changePreviewTemplate"
              >
                <el-option label="不使用模板（标准 A4）" value="" />
                <el-option
                  v-for="template in previewTemplates"
                  :key="template.id"
                  :label="templateOptionLabel(template)"
                  :value="template.id"
                  :disabled="!templateCanPreview(template)"
                />
              </el-select>
            </el-form-item>
            <el-alert
              v-if="previewTemplateError"
              :title="previewTemplateError"
              type="error"
              :closable="false"
              show-icon
            />
            <div v-if="selectedPreviewTemplate" class="template-preview-summary">
              <strong>{{ selectedPreviewTemplate.name }}</strong>
              <span>{{ previewPageDescription }}</span>
              <span>
                保留模板正文 {{ previewTemplate?.blocks.filter((block) => block.kind === 'static').length ?? 0 }}
                段，套用 {{ Object.keys(previewTemplate?.styleProfile?.roles ?? {}).length }} 类题目样式
              </span>
            </div>
            <el-form-item label="试卷标题"><el-input v-model="paperStore.current.title" /></el-form-item>
            <el-form-item label="显示内容">
              <el-select v-model="paperStore.current.exportContentMode">
                <el-option label="仅试卷" value="paper_only" />
                <el-option label="仅答案" value="answers_only" />
                <el-option label="试卷 + 答案" value="paper_and_answers" />
                <el-option label="试卷 + 答案 + 解析" value="paper_answers_explanations" />
              </el-select>
            </el-form-item>
            <div class="info-banner">中间区域会按所选模板（或标准 A4）生成可编辑分页稿。你在画布中调整的纸张尺寸、方向、分栏、字体字号、颜色对齐、分页符、表格、图片、页眉页脚与手工修改都会随试卷保存，并同步到打印和 Word 导出。</div>
            <div class="info-banner">Word/WPS 与画布采用不同的字体度量引擎，最终换页位置可能存在轻微差异，建议在 Word/WPS 中复核分页后再批量印制。软件不会生成 PDF。</div>
          </aside>
        </template>
      </PaperCanvasEditor>
    </div>
  </section>

  <RandomDrawDialog
    v-if="batchDrawDialogMounted"
    v-model="batchDrawDialogOpen"
    :paper-id="paperStore.current.id"
    :subjects="appStore.subjects"
    :tags="appStore.tags"
    :question-types="appStore.questionTypes"
    :excluded-question-ids="[...paperStore.selectedQuestionIds]"
    @add="addRandomQuestions"
  />

  <el-dialog
    v-model="replacementDialogOpen"
    title="替换题目"
    width="720px"
    destroy-on-close
    @closed="resetReplacementDialog"
  >
    <div class="replacement-dialog">
      <div class="replacement-source">
        <span>当前题目</span>
        <QuestionStemSummary
          class="replacement-source__stem"
          :content="replacementTarget?.snapshot.stem"
          :lines="2"
        />
        <small>{{ replacementScopeText }}</small>
      </div>
      <div v-loading="replacementLoading" class="replacement-candidates">
        <el-alert
          v-if="replacementError"
          :title="replacementError"
          type="error"
          :closable="false"
          show-icon
        />
        <el-radio-group v-else-if="replacementPageItems.length" v-model="replacementQuestionId" class="replacement-radio-list">
          <el-radio
            v-for="question in replacementPageItems"
            :key="question.id"
            :value="question.id"
            class="replacement-radio"
          >
            <QuestionStemSummary class="replacement-radio__stem" :content="question.stem" :lines="2" />
            <small>{{ question.subjectName }} · {{ question.chapterName }} · {{ question.unitName || '未分单元' }}</small>
          </el-radio>
        </el-radio-group>
        <el-empty
          v-else-if="!replacementLoading"
          description="当前筛选范围内没有同题型且未被选入试卷的新题"
          :image-size="72"
        />
      </div>
      <div v-if="replacementCandidates.length > replacementPageSize" class="replacement-pagination">
        <span>共 {{ replacementCandidates.length }} 道可替换题目</span>
        <el-pagination
          v-model:current-page="replacementPage"
          :page-size="replacementPageSize"
          :total="replacementCandidates.length"
          background
          layout="prev, pager, next"
        />
      </div>
    </div>
    <template #footer>
      <el-button @click="replacementDialogOpen = false">取消</el-button>
      <el-button
        type="primary"
        :disabled="replacementLoading || !replacementQuestionId"
        @click="confirmReplacement"
      >确认替换</el-button>
    </template>
  </el-dialog>

  <PaperExportDialog
    v-if="exportDialogOpen"
    v-model="exportDialogOpen"
    :paper="paperStore.current"
    :prepare-paper="preparePaperForExport"
  />
  <QuestionPreviewDrawer
    v-if="questionPreviewOpen"
    v-model="questionPreviewOpen"
    :question="previewQuestion"
    :show-add-to-paper="false"
  />
  <AppContextMenu
    v-model="questionContextMenuOpen"
    :x="questionContextMenuX"
    :y="questionContextMenuY"
    :title="questionContextMenuTitle"
    :items="questionContextMenuItems"
    @select="handleQuestionContextMenu"
  />
</template>

<style scoped>
.manual-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.paper-stepper {
  flex: 0 0 auto;
  padding: 8px 16px;
  display: flex;
  align-items: center;
  gap: 10px;
}

.paper-step {
  padding: 5px 12px;
  display: inline-flex;
  align-items: center;
  gap: 8px;
  border: 0;
  border-radius: var(--tk-radius-pill);
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  font-weight: 500;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.paper-step:hover:not(:disabled) {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.paper-step:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.paper-step span {
  width: 22px;
  height: 22px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.paper-step.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
  font-weight: 600;
}

.paper-step.is-active span {
  background: var(--tk-brand-btn);
  color: #ffffff;
}

.paper-step.is-done {
  color: var(--tk-ink-primary);
}

.paper-step.is-done span {
  background: var(--tk-success-soft);
  color: var(--tk-success);
}

.paper-step__line {
  width: 28px;
  height: 1.5px;
  border-radius: 2px;
  background: var(--tk-border-base);
}

.paper-step__line.is-done {
  background: var(--tk-brand-300);
}

.manual-layout,
.paper-edit-layout {
  min-height: 0;
  flex: 1;
  display: grid;
  gap: 14px;
}

.manual-layout {
  grid-template-columns: minmax(480px, 1fr) 336px;
}

@media (max-width: 1240px) {
  .manual-layout {
    grid-template-columns: minmax(340px, 1fr) 288px;
  }
}

@media (max-width: 1020px) {
  .manual-layout {
    grid-template-columns: minmax(300px, 1fr) 256px;
  }
}

.candidate-card,
.selected-panel {
  min-height: 0;
  overflow: hidden;
}

.candidate-card {
  display: flex;
  flex-direction: column;
}

.candidate-filter {
  padding: 12px 14px;
  display: grid;
  grid-template-columns: minmax(80px, 1fr) 104px 180px 108px;
  align-items: center;
  gap: 8px;
  border-bottom: 1px solid var(--tk-border-subtle);
}

.candidate-filter > * {
  min-width: 0;
  width: 100%;
}

/* Keep searchable multi-select tags on one line, including while typing. */
.candidate-filter__tags :deep(.el-select__selection) {
  flex-wrap: nowrap;
}

.candidate-filter__tags :deep(.el-select__selected-item) {
  min-width: 0;
}

.candidate-filter__tags :deep(.el-select__input-wrapper) {
  flex: 1 0 40px;
}

.candidate-filter__tags :deep(.el-select__input) {
  min-width: 0 !important;
}

.candidate-list {
  min-height: 0;
  flex: 1;
  overflow: auto;
}

.candidate-empty {
  padding: 64px 20px;
  display: grid;
  justify-items: center;
  gap: 12px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  text-align: center;
}

.candidate-pagination {
  min-height: 52px;
  padding: 8px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  border-top: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-variant-numeric: tabular-nums;
}

.candidate-row {
  min-height: 66px;
  padding: 12px 14px;
  display: grid;
  grid-template-columns: 82px minmax(0, 1fr) 64px;
  align-items: center;
  gap: 12px;
  border-bottom: 1px solid var(--tk-border-subtle);
  transition: background-color var(--tk-dur-fast) ease;
}

.candidate-row > .tk-type-badge {
  justify-self: start;
}

.candidate-row:hover {
  background: var(--tk-bg-hover);
}

.candidate-row > div {
  min-width: 0;
  display: grid;
  gap: 5px;
}

.candidate-row__stem {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 500;
}

.candidate-row__tags {
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 5px;
}

.candidate-row__tags .el-tag {
  min-width: 0;
  max-width: 128px;
}

.candidate-row__tags .el-tag:last-child {
  flex-shrink: 0;
}

.candidate-row__tags :deep(.el-tag__content) {
  overflow: hidden;
  text-overflow: ellipsis;
}

.candidate-row__meta {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.selected-panel {
  padding: 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.selected-panel__header {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.selected-panel__header strong span {
  color: var(--tk-brand-600);
  font-variant-numeric: tabular-nums;
}

.selected-panel__actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 4px;
}

.selected-breakdown {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.selected-breakdown__chip {
  padding: 3px 9px;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
}

.selected-breakdown__chip b {
  margin-left: 3px;
  color: var(--tk-brand-600);
}

.selected-list {
  min-height: 180px;
  flex: 1;
  overflow: auto;
  display: grid;
  align-content: start;
  gap: 7px;
}

.selected-row {
  padding: 9px 10px;
  display: grid;
  grid-template-columns: 26px minmax(0, 1fr) 28px;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-xs);
  cursor: grab;
  touch-action: pan-y;
  transition: border-color var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease;
}

.selected-row:hover {
  border-color: var(--tk-border-base);
  background: var(--tk-bg-hover);
}

.selected-row > span:first-child {
  width: 24px;
  height: 24px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-xs);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.selected-empty {
  padding: 64px 20px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  text-align: center;
}

.paper-edit-page {
  height: 100%;
  display: flex;
  flex-direction: column;
  gap: 12px;
  overflow: hidden;
}

.paper-edit-toolbar {
  min-height: 40px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
}

.paper-edit-toolbar__actions {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: 10px;
}

.selected-row.is-drag-chosen {
  border-color: var(--tk-brand-300);
  background: var(--tk-bg-selected);
  cursor: grabbing;
}

.selected-row.is-drag-ghost {
  opacity: 0.35;
}

.selected-row.is-dragging {
  box-shadow: var(--tk-shadow-md);
}

.paper-edit-layout {
  grid-template-columns: minmax(600px, 1fr) 296px;
  overflow: hidden;
}

.paper-items {
  min-height: 0;
  overflow-x: hidden;
  overflow-y: scroll;
  padding-right: 6px;
  display: grid;
  align-content: start;
  grid-auto-rows: max-content;
  gap: 12px;
  scrollbar-gutter: stable;
}

.paper-title-input :deep(.el-input__wrapper) {
  padding: 10px 14px;
  font-size: 16px;
  font-weight: 700;
}

.paper-group {
  min-height: max-content;
  overflow: hidden;
}

.paper-group h3 {
  margin: 0;
  padding: 12px 16px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.paper-group h3 span {
  margin-left: 8px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 500;
}

.paper-sortable-list {
  max-height: none;
  overflow: visible;
  display: flex;
  flex-direction: column;
}

.paper-item-row {
  flex: 0 0 auto;
  min-height: 66px;
  padding: 11px 14px;
  display: grid;
  grid-template-columns: 32px minmax(0, 1fr) 190px;
  align-items: center;
  gap: 12px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
  transition: background-color var(--tk-dur-fast) ease, box-shadow var(--tk-dur-fast) ease, opacity var(--tk-dur-fast) ease;
  cursor: grab;
  touch-action: pan-y;
}

.paper-item-row:hover {
  background: var(--tk-bg-hover);
}

.paper-item-row.is-drag-chosen {
  background: var(--tk-bg-selected);
  box-shadow: inset 0 0 0 1px var(--tk-brand-300);
  cursor: grabbing;
}

.paper-item-row.is-drag-ghost {
  opacity: 0.35;
}

.paper-item-row.is-dragging {
  box-shadow: var(--tk-shadow-lg);
}

.paper-item-index {
  width: 28px;
  height: 28px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-xs);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.paper-item-content {
  min-width: 0;
  display: grid;
  gap: 5px;
}

.paper-item-content__stem {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 500;
}

.paper-item-row span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.paper-item-actions {
  display: flex;
  justify-content: flex-end;
  cursor: default;
}

.paper-sort-tip {
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 7px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.paper-sort-tip span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.paper-sort-tip .el-icon {
  color: var(--tk-brand-600);
}

.paper-structure {
  min-height: 0;
  overflow: auto;
  padding: 18px;
  display: flex;
  flex-direction: column;
  gap: 13px;
}

.paper-structure > strong {
  margin-bottom: 4px;
  display: flex;
  justify-content: space-between;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.paper-structure > strong span {
  color: var(--tk-brand-600);
  font-variant-numeric: tabular-nums;
}

.summary-row {
  display: flex;
  justify-content: space-between;
  font-size: var(--tk-text-sm);
  color: var(--tk-ink-secondary);
}

.summary-row strong {
  color: var(--tk-ink-primary);
  font-variant-numeric: tabular-nums;
}

.paper-preview-page {
  height: 100%;
  display: grid;
  grid-template-rows: 56px minmax(0, 1fr);
  background: var(--tk-paper-desk);
}

.preview-toolbar {
  padding: 0 22px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
  color: var(--tk-ink-primary);
}

.preview-toolbar > div {
  display: flex;
  gap: 8px;
}

.preview-workspace {
  min-height: 0;
  overflow: hidden;
  padding: 14px;
}

.preview-settings {
  min-height: 100%;
  padding: 18px;
}

.preview-settings h3 {
  margin: 0 0 18px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
}

.preview-settings :deep(.el-select) {
  width: 100%;
}

.template-preview-summary {
  margin: -4px 0 18px;
  padding: 12px 14px;
  display: grid;
  gap: 4px;
  border: 1px solid var(--tk-brand-200);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-brand-50);
}

.template-preview-summary strong {
  color: var(--tk-brand-700);
  font-size: var(--tk-text-sm);
}

.template-preview-summary span {
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  line-height: 1.5;
}

.preview-settings :deep(.el-alert) {
  margin: -4px 0 16px;
}

.replacement-dialog {
  display: grid;
  gap: 14px;
}

.replacement-source {
  padding: 12px 14px;
  display: grid;
  gap: 6px;
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-subtle);
}

.replacement-source > span,
.replacement-source > small,
.replacement-radio small,
.replacement-pagination > span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.replacement-source__stem {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.replacement-candidates {
  min-height: 220px;
}

.replacement-radio-list {
  width: 100%;
  display: grid;
  gap: 8px;
}

.replacement-radio {
  width: 100%;
  height: auto;
  min-height: 50px;
  margin: 0;
  padding: 10px 12px;
  display: flex;
  align-items: flex-start;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-sm);
}

.replacement-radio :deep(.el-radio__label) {
  min-width: 0;
  display: grid;
  gap: 5px;
  white-space: normal;
}

.replacement-radio__stem {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 500;
}

.replacement-pagination {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
</style>

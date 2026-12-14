<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage, type TableInstance } from 'element-plus'
import { Delete, EditPen, View, RefreshLeft } from '@element-plus/icons-vue'
import AppContextMenu from '../components/AppContextMenu.vue'
import QuestionLibraryTools from '../components/QuestionLibraryTools.vue'
import QuestionHistoryDialog from '../components/QuestionHistoryDialog.vue'
import QuestionPreviewDrawer from '../components/QuestionPreviewDrawer.vue'
import QuestionBatchEditDialog from '../components/QuestionBatchEditDialog.vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { useConfirmedAction } from '../composables/useConfirmedAction'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { useAppStore } from '../stores/app'
import { usePaperStore } from '../stores/paper'
import { useQuestionBankStore } from '../stores/questionBank'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import {
  type Question,
  type QuestionSummary,
  type QuestionBatchEditRequest,
  type QuestionFilters,
} from '../types/domain'
import type { ContextMenuItem } from '../types/contextMenu'
import { formatDate as formatZhDate } from '../utils/formatters'
import { questionBankContextMenuItems } from '../utils/questionBankContextMenu'
import { effectiveQuestionTypes, questionTypeLabel } from '../utils/questionTypes'
import { questionTypeBadgeClass } from '../utils/questionTypeTone'
import { questionUsageFilterOptions } from '../utils/questionUsage'
import { hasVisibleModalOverlay, isEventInsideModal, resolveEventTargetElement } from '../utils/modalGuard'

const router = useRouter()
const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const paperStore = usePaperStore()
const table = ref<TableInstance>()
const previewOpen = ref(false)
const batchDialogOpen = ref(false)
const historyOpen=ref(false), historyQuestion=ref<QuestionSummary|null>(null)
function history(row:QuestionSummary){historyQuestion.value=row;historyOpen.value=true}
function applyPreset(filters: QuestionFilters) {
  if (bankStore.initializeFilters(filters)) ElMessage.warning('常用筛选中的单元已删除，已退回所属章节。')
  void bankStore.load()
}
function libraryChanged(){void Promise.all([bankStore.load(),appStore.refreshTaxonomy()])}
const batchBusy = ref(false)
const batchQuestions = ref<QuestionSummary[]>([])
const contextMenuOpen = ref(false)
const contextMenuX = ref(0)
const contextMenuY = ref(0)
const contextMenuTitle = ref('')
const contextMenuItems = ref<ContextMenuItem[]>([])
const contextQuestions = ref<QuestionSummary[]>([])
const recycleRetentionDays = ref(30)
let filterTimer: ReturnType<typeof setTimeout> | undefined
const lifecycle = useLifecycleGuard()
const addingToPaper = ref(false)

bankStore.initializeFilters({ deleted: false, pageSize: 100 })

const typeOptions = computed(() => effectiveQuestionTypes(appStore.questionTypes).map((definition) => ({
  value: definition.code,
  label: definition.name,
})))
const chapterOptions = computed(() => {
  if (!bankStore.filters.subjectId) return appStore.subjects.flatMap((subject) => subject.chapters)
  return appStore.subjects.find((subject) => subject.id === bankStore.filters.subjectId)?.chapters ?? []
})

onMounted(() => {
  void Promise.all([bankStore.load(), appStore.refreshTaxonomy()])
  void backend.getSettings()
    .then((settings) => {
      if (lifecycle.isActive()) recycleRetentionDays.value = settings.recycleRetentionDays
    })
    .catch(() => undefined)
  window.addEventListener('keydown', onKeydown)
})

onBeforeUnmount(() => {
  clearTimeout(filterTimer)
  window.removeEventListener('keydown', onKeydown)
})

function scheduleLoad() {
  clearTimeout(filterTimer)
  filterTimer = setTimeout(() => void bankStore.load(), 180)
}

function resetFilters() {
  clearTimeout(filterTimer)
  bankStore.resetFilters()
  void bankStore.load()
}

watch(
  () => [
    bankStore.filters.keyword,
    bankStore.filters.subjectId,
    bankStore.filters.chapterId,
    bankStore.filters.unitId,
    bankStore.filters.unassignedUnit,
    bankStore.filters.type,
    bankStore.filters.usage,
    bankStore.filters.tagIds.join(','),
  ],
  () => {
    bankStore.filters.page = 1
    scheduleLoad()
  },
)

watch(
  () => [bankStore.filters.page, bankStore.filters.pageSize],
  ([, pageSize], [, previousPageSize]) => {
    if (pageSize !== previousPageSize && bankStore.filters.page !== 1) {
      bankStore.filters.page = 1
      return
    }
    scheduleLoad()
  },
)

function onSelectionChange(items: QuestionSummary[]) {
  bankStore.selectedIds = items.map((item) => item.id)
}

async function openPreview(question: QuestionSummary) {
  const sequence = lifecycle.nextToken('preview')
  try {
    const detail = await backend.getQuestion(question.id)
    if (!lifecycle.isCurrent(sequence, 'preview')) return
    if (!detail || detail.deletedAt || detail.contentVersion !== question.contentVersion) {
      await bankStore.load()
      ElMessage.warning('题目已变化，请从刷新后的列表重新预览')
      return
    }
    bankStore.previewQuestion = detail
    previewOpen.value = true
  } catch (reason) {
    if (lifecycle.isCurrent(sequence, 'preview')) ElMessage.error(errorMessage(reason, '题目读取失败'))
  }
}

function addToPaper(question: QuestionSummary) {
  void addQuestionsToPaper([question])
}

async function addQuestionsToPaper(questions: QuestionSummary[]) {
  if (!lifecycle.isActive() || !questions.length || addingToPaper.value) return
  addingToPaper.value = true
  const paperId = paperStore.current.id
  try {
    const details: Question[] = await backend.getQuestions(questions.map(q => q.id))
    if (!lifecycle.isActive()) return
    if (paperStore.current.id !== paperId) throw new Error('当前试卷已切换，请重新添加题目')
    if (details.length !== questions.length || details.some((q, index) => q.deletedAt || q.id !== questions[index]?.id || q.contentVersion !== questions[index]?.contentVersion)) {
      await bankStore.load()
      throw new Error('所选题目已变化，请从刷新后的列表重新选择')
    }
    const added = paperStore.addQuestions(details)
    if (!added) {
      ElMessage.warning('所选题目已经在当前试卷中。')
      return
    }
    const omitted = questions.length - added
    ElMessage.success(omitted > 0
      ? `已加入 ${added} 道，跳过 ${omitted} 道已选题目。`
      : `已加入当前试卷，共 ${paperStore.current.items.length} 题`)
  } catch (reason) { if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '读取组卷题目失败')) }
  finally { addingToPaper.value = false }
}

function addSelectedToPaper() {
  const selected = selectedQuestions()
  addQuestionsToPaper(selected)
}

function selectedQuestions() {
  return bankStore.questions.filter((question) => bankStore.selectedIds.includes(question.id))
}

function openBatchEditFor(questions: QuestionSummary[]) {
  if (!questions.length) {
    ElMessage.warning('请先选择要批量编辑的题目')
    return
  }
  batchQuestions.value = [...questions]
  batchDialogOpen.value = true
}

function openBatchEdit() {
  openBatchEditFor(selectedQuestions())
}

async function applyBatchEdit(request: QuestionBatchEditRequest) {
  if (!lifecycle.isActive() || batchBusy.value) return
  batchBusy.value = true
  try {
    const result = await bankStore.batchEdit(request)
    if (!lifecycle.isActive()) return
    table.value?.clearSelection()
    batchDialogOpen.value = false
    batchQuestions.value = []
    ElMessage.success(`已更新 ${result.updatedCount} 道题`)
  } catch (reason) {
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '批量编辑未执行，请刷新后重试'))
  } finally {
    batchBusy.value = false
  }
}

const removing = ref(false)
const { runConfirmed: runRemoveConfirmed } = useConfirmedAction({ busy: removing, lifecycle })
async function removeQuestions(questions: QuestionSummary[]) {
  const ids = questions.map((question) => question.id)
  if (!ids.length) return
  await runRemoveConfirmed({
    message: `将 ${ids.length} 道题移入回收站？建议保留 ${recycleRetentionDays.value} 天，在手动永久删除前均可恢复。`,
    title: '移入回收站',
    confirmOptions: { type: 'warning', confirmButtonText: '移入回收站', cancelButtonText: '取消' },
    action: () => bankStore.moveToRecycle(ids),
    onSuccess: () => table.value?.clearSelection(),
    successMessage: '题目已移入回收站',
    errorFallback: '题目未能移入回收站，请重试。',
  })
}

async function removeSelected() {
  await removeQuestions(selectedQuestions())
}

async function copyQuestionStem(question: QuestionSummary) {
  try {
    await navigator.clipboard.writeText(question.stem.plainText)
    ElMessage.success('题干文字已复制')
  } catch {
    ElMessage.info(question.stem.plainText)
  }
}

function openQuestionContextMenu(row: QuestionSummary, _column: unknown, event: MouseEvent) {
  event.preventDefault()
  const selected = selectedQuestions()
  const useSelection = selected.length > 1 && selected.some((question) => question.id === row.id)
  contextQuestions.value = useSelection ? selected : [row]
  contextMenuTitle.value = useSelection
    ? `对已选 ${selected.length} 道题操作`
    : row.stem.plainText || '当前题目'
  contextMenuItems.value = questionBankContextMenuItems(useSelection ? selected.length : 1)
  contextMenuX.value = event.clientX
  contextMenuY.value = event.clientY
  contextMenuOpen.value = true
}

function handleQuestionContextMenu(item: ContextMenuItem) {
  const questions = [...contextQuestions.value]
  const question = questions[0]
  if (!question) return
  if (item.id === 'preview') openPreview(question)
  if (item.id === 'edit') void router.push(`/questions/${question.id}/edit`)
  if (item.id === 'copy-question') void router.push({ path: '/questions/new', query: { copy: question.id } })
  if (item.id === 'add-to-paper') addQuestionsToPaper(questions)
  if (item.id === 'batch-edit') openBatchEditFor(questions)
  if (item.id === 'copy-stem') void copyQuestionStem(question)
  if (item.id === 'recycle') void removeQuestions(questions)
  if (item.id === 'clear-selection') {
    table.value?.clearSelection()
    bankStore.selectedIds = []
  }
}

function onKeydown(event: KeyboardEvent) {
  if (event.isComposing) return
  if (event.key !== 'Delete' || !bankStore.selectedIds.length) return
  if (previewOpen.value || batchDialogOpen.value || historyOpen.value || contextMenuOpen.value) return
  if (isEventInsideModal(event.target) || hasVisibleModalOverlay()) return
  const target = resolveEventTargetElement(event.target)
  if (target?.closest('input, textarea, [contenteditable="true"], [role="textbox"]')) return
  event.preventDefault()
  void removeSelected()
}

function formatDate(value?: number | null) {
  return value ? formatZhDate(value) : '从未使用'
}
</script>

<template>
  <section class="page-main question-bank">
    <div class="filter-panel surface">
      <div class="filter-card">
        <el-input v-model="bankStore.filters.keyword" clearable placeholder="搜索题干、答案、解析或标签" class="filter-keyword" />
        <el-select v-model="bankStore.filters.type" clearable placeholder="全部题型">
          <el-option v-for="item in typeOptions" :key="item.value" :label="item.label" :value="item.value" />
        </el-select>
        <el-select v-model="bankStore.filters.chapterId" @change="bankStore.filters.unitId = undefined; bankStore.filters.unassignedUnit = false" clearable filterable placeholder="全部章节">
          <el-option v-for="chapter in chapterOptions" :key="chapter.id" :label="chapter.name" :value="chapter.id" />
        </el-select>
        <el-select v-model="bankStore.filters.tagIds" multiple collapse-tags clearable placeholder="全部标签">
          <el-option v-for="tag in appStore.tags" :key="tag.id" :label="tag.name" :value="tag.id" />
        </el-select>
        <el-select v-model="bankStore.filters.usage" placeholder="使用状态">
          <el-option
            v-for="option in questionUsageFilterOptions"
            :key="option.value"
            :label="option.label"
            :value="option.value"
          />
        </el-select>
        <el-button :icon="RefreshLeft" @click="resetFilters">重置</el-button>
      </div>
      <QuestionLibraryTools v-if="isDesktopRuntime()" :filters="bankStore.filters" @apply="applyPreset" @changed="libraryChanged" />
    </div>

    <QuestionHistoryDialog v-model="historyOpen" :question="historyQuestion" @restored="libraryChanged"/>

    <div class="table-card surface">
      <el-alert v-if="bankStore.error" :title="bankStore.error" type="error" show-icon :closable="false" />
      <el-table
        ref="table"
        v-loading="bankStore.loading"
        :data="bankStore.questions"
        row-key="id"
        height="100%"
        @selection-change="onSelectionChange"
        @row-dblclick="openPreview"
        @row-contextmenu="openQuestionContextMenu"
      >
          <el-table-column type="selection" width="46" />
          <el-table-column label="题型" width="96">
            <template #default="{ row }">
              <span :class="questionTypeBadgeClass(row.type, appStore.questionTypes)">{{ questionTypeLabel(row.type, appStore.questionTypes) }}</span>
            </template>
          </el-table-column>
          <el-table-column label="题目内容" min-width="320">
            <template #default="{ row }">
              <button type="button" class="stem-button" @click="openPreview(row)">
                <QuestionStemSummary :content="row.stem" :lines="2" />
              </button>
              <div v-if="row.tags.length" class="row-tags">
                <el-tag v-for="tag in row.tags" :key="tag.id" size="small" type="info" effect="plain">{{ tag.name }}</el-tag>
              </div>
            </template>
          </el-table-column>
          <el-table-column prop="subjectName" label="学科" width="120" show-overflow-tooltip />
          <el-table-column prop="chapterName" label="章节" min-width="150" show-overflow-tooltip />
          <el-table-column label="单元" min-width="120" show-overflow-tooltip>
            <template #default="{ row }"><span :class="{ muted: !row.unitName }">{{ row.unitName || '未分单元' }}</span></template>
          </el-table-column>
          <el-table-column label="最近使用" width="118">
            <template #default="{ row }"><span class="tabular-nums" :class="{ muted: !row.lastUsedAt }">{{ formatDate(row.lastUsedAt) }}</span></template>
          </el-table-column>
          <el-table-column label="更新时间" width="116">
            <template #default="{ row }"><span class="tabular-nums">{{ formatDate(row.updatedAt) }}</span></template>
          </el-table-column>
          <el-table-column label="操作" width="216" fixed="right">
            <template #default="{ row }">
              <el-button v-if="isDesktopRuntime()" link @click="history(row)">历史</el-button>
              <el-button link type="primary" :icon="View" @click="openPreview(row)">预览</el-button>
              <el-button link type="primary" @click="router.push(`/questions/${row.id}/edit`)">编辑</el-button>
              <el-button link type="primary" @click="router.push({ path: '/questions/new', query: { copy: row.id } })">复制</el-button>
            </template>
          </el-table-column>
          <template #empty>
            <div class="empty-table">
              <strong>还没有符合条件的题目</strong>
              <span>可以调整筛选条件，或新增、导入题目。</span>
              <div><el-button size="small" type="primary" @click="router.push('/questions/new')">新增题目</el-button></div>
            </div>
          </template>
      </el-table>
      <div class="pagination-row">
        <span class="tabular-nums">共 {{ bankStore.total }} 道题</span>
        <el-pagination
          v-model:current-page="bankStore.filters.page"
          v-model:page-size="bankStore.filters.pageSize"
          background
          layout="prev, pager, next"
          :total="bankStore.total"
        />
      </div>
    </div>

    <Transition name="dock-slide">
      <div v-if="bankStore.hasSelection" class="floating-dock" role="region" aria-label="批量题目操作">
        <span class="floating-dock__count tabular-nums">已选择 <strong>{{ bankStore.selectedIds.length }}</strong> 道题</span>
        <span class="floating-dock__divider" />
        <button type="button" class="floating-dock__btn floating-dock__btn--primary" @click="addSelectedToPaper">加入当前试卷</button>
        <button type="button" class="floating-dock__btn" :disabled="!bankStore.selectedIds.length" @click="openBatchEdit">
          <el-icon><EditPen /></el-icon>批量编辑
        </button>
        <button type="button" class="floating-dock__btn floating-dock__btn--danger" @click="removeSelected">
          <el-icon><Delete /></el-icon>移入回收站
        </button>
        <button type="button" class="floating-dock__btn floating-dock__btn--ghost" @click="table?.clearSelection(); bankStore.selectedIds = []">
          取消选择
        </button>
      </div>
    </Transition>

    <QuestionPreviewDrawer
      v-model="previewOpen"
      :question="bankStore.previewQuestion"
      @add-to-paper="addToPaper"
    />
    <QuestionBatchEditDialog
      v-model="batchDialogOpen"
      :questions="batchQuestions"
      :subjects="appStore.subjects"
      :tags="appStore.tags"
      :busy="batchBusy"
      @confirm="applyBatchEdit"
    />
    <AppContextMenu
      v-model="contextMenuOpen"
      :x="contextMenuX"
      :y="contextMenuY"
      :title="contextMenuTitle"
      :items="contextMenuItems"
      @select="handleQuestionContextMenu"
    />
  </section>
</template>

<style scoped>
.question-bank {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.filter-panel {
  padding: 12px 14px;
}

.filter-card {
  display: grid;
  grid-template-columns: minmax(220px, 1.5fr) repeat(4, minmax(124px, 0.72fr)) auto;
  gap: 8px;
}

.floating-dock__btn--primary {
  background: var(--tk-brand-btn);
  color: #ffffff;
}

.floating-dock__btn--primary:hover:not(:disabled) {
  background: var(--tk-brand-btn-hover);
}

.table-card {
  min-height: 0;
  flex: 1;
  display: grid;
  grid-template-rows: minmax(320px, 1fr) 52px;
  overflow: hidden;
}

.stem-button {
  width: 100%;
  max-width: 100%;
  padding: 0;
  overflow: hidden;
  border: 0;
  background: transparent;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 500;
  line-height: 1.55;
  text-align: left;
  transition: color var(--tk-dur-fast) ease;
}

.stem-button:hover {
  color: var(--tk-brand-600);
}

.row-tags {
  margin-top: 6px;
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
}

.pagination-row {
  padding: 0 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-top: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.empty-table {
  padding: 56px 0;
  color: var(--tk-ink-primary);
}

.empty-table strong {
  font-size: var(--tk-text-base);
}

.empty-table span {
  margin: 6px 0 16px;
  display: block;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
}

@media (max-width: 1280px) {
  .filter-card {
    grid-template-columns: 1.5fr repeat(3, 1fr);
  }
}
</style>

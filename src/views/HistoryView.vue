<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { ArrowLeft, Delete, DocumentChecked, EditPen, Files, Plus, Search } from '@element-plus/icons-vue'
import PageHeader from '../components/PageHeader.vue'
import PaperExportDialog from '../components/PaperExportDialog.vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { normalizePaperItems, usePaperStore } from '../stores/paper'
import { useAppStore } from '../stores/app'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { type Paper, type PaperItem, type PaperSummary } from '../types/domain'
import { formatDate, formatDateTime } from '../utils/formatters'
import { questionTypeLabel } from '../utils/questionTypes'

const router = useRouter()
const paperStore = usePaperStore()
const appStore = useAppStore()
const activeSection = ref<'all' | 'saved' | 'draft'>('all')
const keyword = ref('')
const subject = ref('')
const createdRange = ref<'all' | 'month' | 'quarter'>('all')
const currentPage = ref(1)
const pageSize = 50
const selectedPaper = ref<Paper | null>(null)
const selectedPapers = ref<PaperSummary[]>([])
const bulkDeleting = ref(false)
const historyTable = ref<{ clearSelection: () => void } | null>(null)
const exportDialogOpen = ref(false)

const subjects = computed(() => [...new Set(
  paperStore.papers.map((paper) => paper.subjectSummaryText).filter(Boolean),
)])
const filteredPapers = computed(() => {
  const query = keyword.value.trim().normalize('NFKC').toLocaleLowerCase('zh-CN')
  const now = Date.now()
  return paperStore.papers.filter((paper) => {
    if (activeSection.value !== 'all' && paper.status !== activeSection.value) return false
    if (query && !paper.title.normalize('NFKC').toLocaleLowerCase('zh-CN').includes(query)) return false
    if (subject.value && paper.subjectSummaryText !== subject.value) return false
    const timestamp = paper.savedAt ?? paper.updatedAt
    if (createdRange.value === 'month' && timestamp < now - 30 * 86400000) return false
    if (createdRange.value === 'quarter' && timestamp < now - 90 * 86400000) return false
    return true
  })
})
const pagePapers = computed(() => {
  const start = (currentPage.value - 1) * pageSize
  return filteredPapers.value.slice(start, start + pageSize)
})
const groupedQuestions = computed(() => {
  const groups = new Map<string, PaperItem[]>()
  for (const item of selectedPaper.value?.items ?? []) {
    const label = questionTypeLabel(item.snapshot.type, appStore.questionTypes)
    const current = groups.get(label) ?? []
    current.push(item)
    groups.set(label, current)
  }
  return [...groups.entries()]
})

function clearPaperSelection() {
  selectedPapers.value = []
  historyTable.value?.clearSelection()
}

watch([activeSection, keyword, subject, createdRange], () => {
  currentPage.value = 1
  clearPaperSelection()
})
watch(currentPage, clearPaperSelection)
watch(
  () => filteredPapers.value.length,
  (total) => { currentPage.value = Math.min(currentPage.value, Math.max(1, Math.ceil(total / pageSize))) },
)

onMounted(async () => {
  try {
    await paperStore.loadAllPapers()
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '加载试卷列表失败'))
  }
})

function compositionLabel(value: Paper['compositionMode']) {
  return value === 'automatic' ? '自动组卷' : '手动组卷'
}

let detailRequest = 0
function closeDetail() {
  detailRequest++
  selectedPaper.value = null
}
onBeforeUnmount(closeDetail)
async function openPaper(paper: PaperSummary) {
  const request = ++detailRequest
  try {
    const detail = await paperStore.readStored(paper.id)
    if (request === detailRequest) selectedPaper.value = detail
  } catch (reason) {
    if (request === detailRequest) ElMessage.error(errorMessage(reason, '读取试卷详情失败'))
  }
}

async function startPaper() {
  try {
    if (await paperStore.newPaper()) await router.push('/papers')
  } catch (reason) { ElMessage.error(errorMessage(reason, '未能开始新试卷，已保留当前内容')) }
}

async function reEdit(paper: PaperSummary | Paper) {
  try {
    if (paper.status === 'draft') {
      if (!(await paperStore.loadPaper(paper.id))) return
      ElMessage.success(`已继续编辑草稿“${paper.title}”`)
    } else {
      if (!(await paperStore.copyAndLoad(paper.id, paper.rowVersion))) return
      ElMessage.success(`已从“${paper.title}”创建可编辑副本`)
    }
    void router.push({ path: '/papers', query: { view: 'edit' } })
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '打开可编辑试卷失败'))
  }
}

const deletingPaper = ref(false)
let confirmingDelete = false

async function deletePaper(paper: PaperSummary | Paper) {
  if (deletingPaper.value || bulkDeleting.value || confirmingDelete) return
  confirmingDelete = true
  try {
    await ElMessageBox.confirm(
      `当前数据库结构没有试卷回收站，删除后不能恢复。确定永久删除“${paper.title}”吗？题库原题不会被删除。`,
      '永久删除试卷',
      { type: 'warning', confirmButtonText: '永久删除', cancelButtonText: '取消' },
    )
  } catch {
    return
  } finally {
    confirmingDelete = false
  }
  if (deletingPaper.value || bulkDeleting.value) return
  deletingPaper.value = true
  try {
    await paperStore.deleteStored(paper.id, paper.rowVersion)
    closeDetail()
    selectedPapers.value = selectedPapers.value.filter((item) => item.id !== paper.id)
    ElMessage.success('试卷及其题目快照已永久删除')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '删除试卷失败'))
  } finally {
    deletingPaper.value = false
  }
}

function updatePaperSelection(rows: PaperSummary[]) {
  selectedPapers.value = rows
}

async function deleteSelectedPapers() {
  if (!selectedPapers.value.length || bulkDeleting.value || deletingPaper.value || confirmingDelete) return
  const targets = [...selectedPapers.value]
  confirmingDelete = true
  try {
    await ElMessageBox.confirm(
      `确定永久删除选中的 ${targets.length} 份试卷吗？题库原题不会被删除，此操作无法恢复。`,
      '批量永久删除试卷',
      { type: 'warning', confirmButtonText: `删除 ${targets.length} 份`, cancelButtonText: '取消' },
    )
  } catch {
    return
  } finally {
    confirmingDelete = false
  }
  if (bulkDeleting.value || deletingPaper.value) return

  bulkDeleting.value = true
  try {
    await paperStore.deleteStoredBatch(targets)
    clearPaperSelection()
    ElMessage.success(`已永久删除 ${targets.length} 份试卷及其题目快照`)
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '批量删除试卷失败，未删除任何试卷'))
  } finally {
    bulkDeleting.value = false
  }
}

async function prepareSelectedPaperForExport(): Promise<Paper> {
  if (!selectedPaper.value) throw new Error('请先重新打开要导出的试卷。')
  const paper = selectedPaper.value
  if (paper.status === 'saved') return paper
  const saved = await backend.savePaper({
    ...paper,
    status: 'saved',
    items: normalizePaperItems(paper.items),
  })
  if (selectedPaper.value?.id === paper.id) selectedPaper.value = saved
  await paperStore.syncExternallySavedPaper(saved)
  await paperStore.loadAllPapers()
  return saved
}
</script>

<template>
  <div class="app-page">
    <aside class="page-sidebar history-sidebar">
      <div class="sidebar-title">历史试卷</div>
      <nav class="sidebar-menu">
        <button
          type="button"
          class="sidebar-menu__item"
          :class="{ 'is-active': activeSection === 'all' }"
          @click="activeSection = 'all'; closeDetail()"
        >
          <el-icon><Files /></el-icon><span>全部试卷</span>
        </button>
        <button
          type="button"
          class="sidebar-menu__item"
          :class="{ 'is-active': activeSection === 'saved' }"
          @click="activeSection = 'saved'; closeDetail()"
        >
          <el-icon><DocumentChecked /></el-icon><span>已保存试卷</span>
        </button>
        <button
          type="button"
          class="sidebar-menu__item"
          :class="{ 'is-active': activeSection === 'draft' }"
          @click="activeSection = 'draft'; closeDetail()"
        >
          <el-icon><EditPen /></el-icon><span>试卷草稿</span>
        </button>
      </nav>
      <div class="sidebar-note">
        历史试卷保存题目快照。题库原题后续修改或删除，不会影响已保存的试卷。
      </div>
    </aside>

    <section v-if="!selectedPaper" class="page-main history-page">
      <div class="surface filter-bar">
        <el-input v-model="keyword" clearable :prefix-icon="Search" placeholder="搜索试卷名称" />
        <el-select v-model="subject" clearable placeholder="全部学科">
          <el-option v-for="item in subjects" :key="item" :label="item" :value="item" />
        </el-select>
        <el-select v-model="createdRange" placeholder="创建时间">
          <el-option label="全部时间" value="all" />
          <el-option label="最近 30 天" value="month" />
          <el-option label="最近 90 天" value="quarter" />
        </el-select>
        <div class="filter-actions">
          <span class="filter-total">共 {{ filteredPapers.length }} 份试卷</span>
          <el-button type="primary" :icon="Plus" @click="startPaper">开始组卷</el-button>
        </div>
      </div>

      <div class="surface history-table">
        <el-table
          ref="historyTable"
          v-loading="paperStore.historyLoading || bulkDeleting"
          :data="pagePapers"
          height="100%"
          row-key="id"
          @selection-change="updatePaperSelection"
          @row-dblclick="openPaper"
        >
          <el-table-column type="selection" width="48" />
          <el-table-column label="标识" width="76">
            <template #default="{ row }">
              <div class="paper-badge" :class="row.status === 'saved' ? 'is-saved' : 'is-draft'">
                <el-icon><DocumentChecked v-if="row.status === 'saved'" /><EditPen v-else /></el-icon>
                <span class="tabular-nums">{{ row.questionCount }}</span>
              </div>
            </template>
          </el-table-column>
          <el-table-column label="试卷名称" min-width="320">
            <template #default="{ row }">
              <button class="paper-title" @click="openPaper(row)">{{ row.title }}</button>
              <div><el-tag size="small" type="primary" effect="light">题目快照</el-tag></div>
            </template>
          </el-table-column>
          <el-table-column prop="subjectSummaryText" label="所属学科" width="140">
            <template #default="{ row }">{{ row.subjectSummaryText || '尚未选题' }}</template>
          </el-table-column>
          <el-table-column label="题目数" width="96">
            <template #default="{ row }">{{ row.questionCount }} 题</template>
          </el-table-column>
          <el-table-column label="更新时间" width="126">
            <template #default="{ row }">{{ formatDate(row.updatedAt) }}</template>
          </el-table-column>
          <el-table-column label="状态" width="96">
            <template #default="{ row }">
              <el-tag size="small" :type="row.status === 'saved' ? 'success' : 'warning'">
                {{ row.status === 'saved' ? '已保存' : '草稿' }}
              </el-tag>
            </template>
          </el-table-column>
          <el-table-column label="操作" width="205" fixed="right">
            <template #default="{ row }">
              <el-button link type="primary" @click="openPaper(row)">查看</el-button>
              <el-button link type="primary" @click="reEdit(row)">{{ row.status === 'draft' ? '继续编辑' : '再次编辑' }}</el-button>
              <el-button link type="danger" @click="deletePaper(row)">删除</el-button>
            </template>
          </el-table-column>
          <template #empty>
            <div class="tk-empty-state">
              <div class="tk-empty-state__icon"><el-icon><Files /></el-icon></div>
              <strong>没有符合当前条件的历史试卷</strong>
              <p>完成选题并保存试卷后，系统会自动留存题目快照，随时可重新编辑或导出 Word。</p>
              <el-button type="primary" :icon="Plus" @click="startPaper">立即开始组卷</el-button>
            </div>
          </template>
        </el-table>
        <div class="table-footer">
          <span>本页 {{ pagePapers.length }} 条，共 {{ filteredPapers.length }} 条</span>
          <el-pagination v-model:current-page="currentPage" background layout="prev, pager, next" :page-size="pageSize" :total="filteredPapers.length" />
        </div>
      </div>

      <Transition name="dock-slide">
        <div v-if="selectedPapers.length" class="floating-dock" role="region" aria-label="批量操作">
          <span class="floating-dock__count">已选 <strong>{{ selectedPapers.length }}</strong> 份试卷</span>
          <span class="floating-dock__divider" />
          <button type="button" class="floating-dock__btn floating-dock__btn--danger" :disabled="bulkDeleting" @click="deleteSelectedPapers">
            <el-icon><Delete /></el-icon>批量删除
          </button>
          <button type="button" class="floating-dock__btn floating-dock__btn--ghost" @click="clearPaperSelection">
            取消选择
          </button>
        </div>
      </Transition>
    </section>

    <section v-else class="page-main detail-page">
      <div class="breadcrumb">历史试卷 / 试卷详情</div>
      <PageHeader :title="selectedPaper.title" :subtitle="`创建于 ${formatDateTime(selectedPaper.createdAt)} · ${selectedPaper.subjectSummaryText || '尚未选题'} · 共 ${selectedPaper.items.length} 题`">
        <el-button type="danger" plain :icon="Delete" @click="deletePaper(selectedPaper)">永久删除</el-button>
        <el-button @click="reEdit(selectedPaper)">{{ selectedPaper.status === 'draft' ? '继续编辑' : '再次编辑' }}</el-button>
        <el-button
          type="primary"
          :icon="DocumentChecked"
          :disabled="!selectedPaper.items.length"
          @click="exportDialogOpen = true"
        >导出 Word</el-button>
      </PageHeader>

      <div class="snapshot-banner">
        <span>✓</span> 当前内容来自历史题目快照，修改或删除题库原题不会影响本试卷。
      </div>

      <div class="detail-grid">
        <article class="surface question-panel">
          <div class="question-panel__top">
            <span>共 {{ selectedPaper.items.length }} 道题目快照</span>
          </div>
          <template v-if="groupedQuestions.length">
            <section v-for="([type, items], groupIndex) in groupedQuestions" :key="type" class="question-group">
              <h3>{{ groupIndex + 1 }}、{{ type }} <el-tag size="small">{{ items.length }} 题</el-tag></h3>
              <div v-for="item in items" :key="item.id" class="snapshot-question">
                <span class="question-number">{{ item.position + 1 }}</span>
                <div>
                  <QuestionStemSummary
                    class="snapshot-question__stem"
                    :content="item.snapshot.stem"
                    :lines="2"
                  />
                  <el-tag size="small" type="primary" effect="light">快照</el-tag>
                  <el-tag size="small" type="info" effect="light">{{ item.snapshot.chapterName }}</el-tag>
                </div>
              </div>
            </section>
          </template>
          <div v-else class="history-empty">这份草稿还没有题目快照</div>
        </article>

        <aside class="surface paper-info">
          <h3>试卷信息</h3>
          <dl>
            <div><dt>所属学科</dt><dd>{{ selectedPaper.subjectSummaryText || '尚未选题' }}</dd></div>
            <div><dt>题目总数</dt><dd>{{ selectedPaper.items.length }}</dd></div>
            <div><dt>组卷方式</dt><dd>{{ compositionLabel(selectedPaper.compositionMode) }}</dd></div>
            <div><dt>当前状态</dt><dd>{{ selectedPaper.status === 'saved' ? '已保存' : '草稿' }}</dd></div>
            <div><dt>创建时间</dt><dd>{{ formatDateTime(selectedPaper.createdAt) }}</dd></div>
            <div><dt>最近保存</dt><dd>{{ selectedPaper.lastSavedAt ? formatDateTime(selectedPaper.lastSavedAt) : '尚未保存' }}</dd></div>
          </dl>
          <el-button class="back-button" :icon="ArrowLeft" @click="closeDetail()">返回试卷列表</el-button>
        </aside>
      </div>
    </section>

    <PaperExportDialog
      v-if="selectedPaper"
      v-model="exportDialogOpen"
      :paper="selectedPaper"
      :prepare-paper="prepareSelectedPaperForExport"
    />
  </div>
</template>

<style scoped>
.history-sidebar {
  padding-top: 2px;
}

.history-sidebar .sidebar-menu__item .el-icon {
  font-size: 16px;
}

.sidebar-note {
  margin: 18px 12px;
  padding: 13px 14px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-surface);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.7;
}

.history-page,
.detail-page {
  display: flex;
  flex-direction: column;
}

.breadcrumb {
  margin-bottom: 8px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.filter-bar {
  margin-bottom: 12px;
  padding: 12px 14px;
  display: grid;
  grid-template-columns: minmax(220px, 1.3fr) 150px 150px auto;
  align-items: center;
  gap: 10px;
}

.filter-actions {
  justify-self: end;
  display: flex;
  align-items: center;
  gap: 12px;
  flex-shrink: 0;
}

.filter-total {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
  flex-shrink: 0;
}

.history-table {
  min-height: 430px;
  flex: 1;
  display: grid;
  grid-template-rows: minmax(360px, 1fr) 52px;
  overflow: hidden;
}

.paper-badge {
  position: relative;
  width: 42px;
  height: 46px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
  border-radius: 10px;
  font-size: 16px;
}

.paper-badge.is-saved {
  border: 1px solid var(--tk-brand-200);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
}

.paper-badge.is-draft {
  border: 1px solid var(--tk-warning-border);
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
}

.paper-badge span {
  font-size: 11px;
  font-weight: 700;
  line-height: 1;
}

.paper-title {
  margin: 0 0 6px;
  padding: 0;
  border: 0;
  background: none;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
  font-weight: 600;
  text-align: left;
  transition: color var(--tk-dur-fast) ease;
}

.paper-title:hover {
  color: var(--tk-brand-600);
}

.table-footer {
  padding: 0 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-top: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-variant-numeric: tabular-nums;
}

.snapshot-banner {
  margin-bottom: 14px;
  padding: 11px 14px;
  border: 1px solid var(--tk-violet-border);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-violet-soft);
  color: var(--tk-violet);
  font-size: var(--tk-text-sm);
}

.snapshot-banner span {
  margin-right: 8px;
  font-weight: 700;
}

.detail-grid {
  min-height: 0;
  flex: 1;
  display: grid;
  grid-template-columns: minmax(0, 1fr) 290px;
  gap: 14px;
}

.question-panel {
  min-height: 500px;
  padding: 18px 20px;
  overflow: auto;
}

.question-panel__top {
  margin-bottom: 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.question-group h3 {
  margin: 18px 0 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.snapshot-question {
  margin-bottom: 8px;
  padding: 12px 14px;
  display: flex;
  gap: 12px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-sidebar);
}

.question-number {
  width: 24px;
  height: 24px;
  flex: 0 0 24px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-xs);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.snapshot-question__stem {
  margin: 1px 0 8px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
}

.snapshot-question .el-tag + .el-tag {
  margin-left: 6px;
}

.paper-info {
  align-self: stretch;
  padding: 20px;
}

.paper-info h3 {
  margin: 0 0 14px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
}

.paper-info dl {
  margin: 0;
}

.paper-info dl div {
  padding: 11px 0;
  display: flex;
  justify-content: space-between;
  gap: 12px;
  border-bottom: 1px solid var(--tk-border-subtle);
  font-size: var(--tk-text-sm);
}

.paper-info dt {
  color: var(--tk-ink-muted);
}

.paper-info dd {
  margin: 0;
  color: var(--tk-ink-primary);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  text-align: right;
}

.back-button {
  width: 100%;
  margin-top: 18px;
}

.history-empty {
  padding: 70px 0;
  color: var(--tk-ink-muted);
  text-align: center;
}

@media (max-width: 1280px) {
  .filter-bar {
    grid-template-columns: minmax(160px, 1fr) 132px 132px auto;
  }

  .filter-total {
    display: none;
  }

  .detail-grid {
    grid-template-columns: minmax(0, 1fr) 250px;
  }
}
</style>

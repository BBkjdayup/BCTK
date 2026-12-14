<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { ElMessage } from 'element-plus'
import { Delete, RefreshLeft } from '@element-plus/icons-vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { useConfirmedAction } from '../composables/useConfirmedAction'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { useQuestionBankStore } from '../stores/questionBank'
import { useAppStore } from '../stores/app'
import { type QuestionSummary } from '../types/domain'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { questionTypeLabel } from '../utils/questionTypes'
import { questionTypeBadgeClass } from '../utils/questionTypeTone'

const store = useQuestionBankStore()
const appStore = useAppStore()
const retentionDays = ref(30)
const actionBusy = ref(false)
const recycleTable = ref<{ clearSelection: () => void } | null>(null)
const lifecycle = useLifecycleGuard()
const { runConfirmed } = useConfirmedAction({ busy: actionBusy, lifecycle })
store.initializeFilters({ deleted: true, pageSize: 100 })

function clearSelection() {
  store.selectedIds = []
  recycleTable.value?.clearSelection()
}

function changePage() {
  clearSelection()
  void store.load()
}

onMounted(() => {
  void store.load()
  void backend.getSettings()
    .then((settings) => {
      if (lifecycle.isActive()) retentionDays.value = settings.recycleRetentionDays
    })
    .catch(() => undefined)
})

function onSelectionChange(items: QuestionSummary[]) {
  store.selectedIds = items.map((item) => item.id)
}

async function restore(ids: string[]) {
  if (!lifecycle.isActive() || !ids.length || actionBusy.value) return
  actionBusy.value = true
  try {
    await store.restore(ids)
    if (!lifecycle.isActive()) return
    clearSelection()
    ElMessage.success(`已恢复 ${ids.length} 道题`)
  } catch (reason) {
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '恢复题目失败，请重试。'))
  } finally {
    actionBusy.value = false
  }
}

async function permanentlyDelete(ids: string[]) {
  if (!ids.length) return
  await runConfirmed({
    message: `永久删除选中的 ${ids.length} 道题？此操作无法撤销，软件会同时检查相关图片是否仍被历史试卷引用。`,
    title: '永久删除确认',
    confirmOptions: {
      type: 'error',
      confirmButtonText: '永久删除',
      cancelButtonText: '取消',
      confirmButtonClass: 'el-button--danger',
    },
    action: () => store.permanentlyDelete(ids),
    onSuccess: clearSelection,
    successMessage: '题目已永久删除',
    errorFallback: '题目未能永久删除，请重试。',
  })
}

function daysRemaining(deletedAt?: number | null) {
  if (!deletedAt) return retentionDays.value
  return Math.max(0, retentionDays.value - Math.floor((Date.now() - deletedAt) / 86400000))
}
</script>

<template>
  <section class="page-main recycle-page">
      <div class="recycle-note">
        <span>参考保留 {{ retentionDays }} 天，永久删除前均可恢复。</span>
      </div>

      <div v-if="store.error" class="surface" role="alert">
        <p>读取回收站失败：{{ store.error }}</p>
        <el-button :loading="store.loading" @click="store.load()">重试</el-button>
      </div>
      <div v-else class="surface recycle-table">
        <el-table ref="recycleTable" v-loading="store.loading" :data="store.questions" row-key="id" height="100%" @selection-change="onSelectionChange">
          <el-table-column type="selection" width="48" />
          <el-table-column label="题型" width="100">
            <template #default="{ row }">
              <span :class="questionTypeBadgeClass(row.type, appStore.questionTypes)">
                {{ questionTypeLabel(row.type, appStore.questionTypes) }}
              </span>
            </template>
          </el-table-column>
          <el-table-column label="题目内容" min-width="360">
            <template #default="{ row }">
              <QuestionStemSummary :content="row.stem" :lines="2" />
            </template>
          </el-table-column>
          <el-table-column prop="subjectName" label="学科" width="130" />
          <el-table-column prop="chapterName" label="章节" min-width="170" show-overflow-tooltip />
          <el-table-column label="距建议清理" width="120">
            <template #default="{ row }"><el-tag size="small" type="warning" effect="plain">{{ daysRemaining(row.deletedAt) > 0 ? `${daysRemaining(row.deletedAt)} 天` : '已到参考期限' }}</el-tag></template>
          </el-table-column>
          <el-table-column label="操作" width="160" fixed="right">
            <template #default="{ row }">
              <el-button link type="primary" @click="restore([row.id])">恢复</el-button>
              <el-button link type="danger" @click="permanentlyDelete([row.id])">永久删除</el-button>
            </template>
          </el-table-column>
          <template #empty>
            <div v-if="!store.loading" class="tk-empty-state">
              <div class="tk-empty-state__icon"><el-icon><Delete /></el-icon></div>
              <strong>回收站是空的</strong>
              <p>删除的题目会先暂存在这里，永久删除前随时可以一键还原。</p>
            </div>
          </template>
        </el-table>
        <div v-if="!store.loading" class="pagination-row">
          <span>共 {{ store.total }} 道题</span>
          <el-pagination
            v-model:current-page="store.filters.page"
            background
            layout="prev, pager, next"
            :page-size="store.filters.pageSize"
            :total="store.total"
            @current-change="changePage"
          />
        </div>
      </div>

      <Transition name="dock-slide">
        <div v-if="!store.error && !store.loading && store.selectedIds.length" class="floating-dock" role="region" aria-label="回收站批量操作">
          <span class="floating-dock__count">已选 <strong>{{ store.selectedIds.length }}</strong> 道题</span>
          <span class="floating-dock__divider" />
          <button type="button" class="floating-dock__btn" :disabled="actionBusy" @click="restore([...store.selectedIds])">
            <el-icon><RefreshLeft /></el-icon>批量恢复
          </button>
          <button type="button" class="floating-dock__btn floating-dock__btn--danger" :disabled="actionBusy" @click="permanentlyDelete([...store.selectedIds])">
            <el-icon><Delete /></el-icon>永久删除
          </button>
          <button type="button" class="floating-dock__btn floating-dock__btn--ghost" @click="clearSelection">
            取消选择
          </button>
        </div>
      </Transition>
  </section>
</template>

<style scoped>
.recycle-note {
  margin-bottom: 12px;
  padding: 12px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border: 1px solid var(--tk-brand-200);
  border-radius: var(--tk-radius-md);
  background: var(--tk-brand-50);
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  line-height: 1.65;
}

.recycle-page {
  display: flex;
  flex-direction: column;
}

.recycle-table {
  min-height: 380px;
  flex: 1;
  display: grid;
  grid-template-rows: minmax(320px, 1fr) 52px;
  overflow: hidden;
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
  font-variant-numeric: tabular-nums;
}
</style>

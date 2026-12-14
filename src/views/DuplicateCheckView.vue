<script setup lang="ts">
import { computed, h, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { CopyDocument } from '@element-plus/icons-vue'
import PageHeader from '../components/PageHeader.vue'
import QuestionPreviewDrawer from '../components/QuestionPreviewDrawer.vue'
import DuplicateStemSummary from '../components/DuplicateStemSummary.vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import { createQuestionStemLoader } from '../services/questionStemLoader'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import { useQuestionBankStore } from '../stores/questionBank'
import type { Question, QuestionDuplicateMergeReceipt, QuestionDuplicateGroup, QuestionDuplicateScanResult } from '../types/domain'
import { reconcileDuplicateCheckTab, type DuplicateCheckTab } from '../utils/duplicateCheckTabs'
import { questionTypeLabel } from '../utils/questionTypes'

const route = useRoute()
const router = useRouter()
const appStore = useAppStore()
const bankStore = useQuestionBankStore()
const loading = ref(false)
const operationGroupId = ref<string | null>(null)
const result = ref<QuestionDuplicateScanResult | null>(null)
const loadError = ref('')
const activeTab = ref<DuplicateCheckTab>('exact')
const keepers = ref<Record<string, string>>({})
const latestMerge = ref<QuestionDuplicateMergeReceipt | null>(null)
let mergeReceiptRevision = 0
let unmounted = false
let operationGeneration = 0
onMounted(async () => {
  const revision = mergeReceiptRevision
  try {
    const receipt = await backend.latestQuestionDuplicateMerge()
    if (!unmounted && revision === mergeReceiptRevision) latestMerge.value = receipt
  } catch (reason) {
    if (!unmounted && revision === mergeReceiptRevision) ElMessage.warning(errorMessage(reason, '读取上次归并记录失败'))
  }
})
const previewOpen = ref(false)
const previewQuestion = ref<Question | null>(null)
let previewRequest = 0
watch(previewOpen, open => { if (!open) previewRequest++ }, { flush: 'sync' })
let scanSequence = 0
let activeScanId: string | undefined
function stopBackendScan() {
  if (activeScanId) void backend.cancelQuestionDuplicateScan(activeScanId).catch(() => undefined)
  activeScanId = undefined
}
let stemLoader = createQuestionStemLoader((ids) => backend.getQuestionStemSummaries(ids))
onBeforeUnmount(() => {
  unmounted = true
  previewRequest++
  scanSequence += 1
  operationGeneration += 1
  mergeReceiptRevision += 1
  operationGroupId.value = null
  loading.value = false
  stopBackendScan()
  stemLoader.dispose()
})

function loadStem(member: QuestionDuplicateGroup['members'][number]) {
  return stemLoader.load(member.id, member.contentVersion)
}

function queryText(value: unknown) {
  return typeof value === 'string' ? value : ''
}

const subjectId = computed(() => queryText(route.query.subjectId))
const chapterId = computed(() => queryText(route.query.chapterId))
const unitId = computed(() => queryText(route.query.unitId))
const unassignedUnit = computed(() => route.query.unassignedUnit === '1')
const subject = computed(() => appStore.subjects.find((entry) => entry.id === subjectId.value))
const chapter = computed(() => chapterId.value
  ? subject.value?.chapters.find((entry) => entry.id === chapterId.value)
  : undefined)
const unit = computed(() => chapter.value?.units?.find((item) => item.id === unitId.value))
const hasRequestedScope = computed(() => Boolean(subjectId.value))
const scopeIsValid = computed(() => Boolean(subject.value && (!chapterId.value || chapter.value) && (!unitId.value || unit.value)))
const scopeName = computed(() => chapter.value
  ? `${subject.value?.name ?? ''} / ${chapter.value.name}${unit.value ? ` / ${unit.value.name}` : unassignedUnit.value ? ' / 未分单元' : ''}`
  : subject.value?.name ?? '未选择范围')
const groups = computed(() => activeTab.value === 'exact'
  ? result.value?.exactGroups ?? []
  : result.value?.suspectedGroups ?? [])

function isInScope(member: QuestionDuplicateGroup['members'][number]) {
  if (member.subjectId !== subjectId.value) return false
  return (!chapterId.value || member.chapterId === chapterId.value)
    && (!unitId.value || member.unitId === unitId.value)
    && (!unassignedUnit.value || !member.unitId)
}

function resetKeepers(scanResult: QuestionDuplicateScanResult) {
  const next: Record<string, string> = {}
  for (const group of [...scanResult.exactGroups, ...scanResult.suspectedGroups]) {
    const current = keepers.value[group.id]
    next[group.id] = group.members.some((member) => member.id === current)
      ? current
      : group.members[0]?.id ?? ''
  }
  keepers.value = next
}

async function scan() {
  if (unmounted) return
  stopBackendScan()
  previewRequest++
  previewOpen.value = false
  const requestSequence = ++scanSequence
  stemLoader.dispose()
  stemLoader = createQuestionStemLoader((ids) => backend.getQuestionStemSummaries(ids))
  result.value = null
  loadError.value = ''
  if (!hasRequestedScope.value) {
    return
  }
  if (!scopeIsValid.value) {
    loadError.value = '要检查的学科、章节或单元已经不存在，请在左侧重新选择。'
    return
  }
  bankStore.filters.subjectId = subjectId.value
  bankStore.filters.chapterId = chapterId.value || undefined
  bankStore.filters.unitId = unitId.value || undefined
  bankStore.filters.unassignedUnit = unassignedUnit.value
  bankStore.filters.page = 1
  loading.value = true
  const scanId = crypto.randomUUID()
  activeScanId = scanId
  try {
    const scanResult = await backend.scanQuestionDuplicates({
      subjectId: subjectId.value,
      chapterId: chapterId.value || undefined,
      ...(unitId.value ? { unitId: unitId.value } : {}),
      ...(unassignedUnit.value ? { unassignedUnit: true } : {}),
    }, scanId)
    if (unmounted || requestSequence !== scanSequence) return
    result.value = scanResult
    resetKeepers(scanResult)
    activeTab.value = reconcileDuplicateCheckTab(activeTab.value, scanResult)
  } catch (reason) {
    if (unmounted || requestSequence !== scanSequence) return
    loadError.value = errorMessage(reason, '题目查重失败')
  } finally {
    if (activeScanId === scanId) activeScanId = undefined
    if (!unmounted && requestSequence === scanSequence) loading.value = false
  }
}

function cancelScan() {
  stopBackendScan()
  previewRequest++
  scanSequence += 1
  loading.value = false
  void router.push('/questions')
}

async function openPreview(questionId: string) {
  const request = ++previewRequest
  try {
    const question = await backend.getQuestion(questionId)
    if (unmounted || request !== previewRequest) return
    if (!question) {
      ElMessage.warning('这道题已经不存在，请重新查重')
      return
    }
    previewQuestion.value = question
    previewOpen.value = true
  } catch (reason) {
    if (!unmounted && request === previewRequest) ElMessage.error(errorMessage(reason, '读取题目失败'))
  }
}

async function recycleDuplicates(group: QuestionDuplicateGroup) {
  const keeperId = keepers.value[group.id]
  const recycleIds = group.members.filter((member) => member.id !== keeperId).map((member) => member.id)
  if (!keeperId || !recycleIds.length) return
  const keeper = group.members.find((member) => member.id === keeperId)
  if (!keeper || operationGroupId.value) return
  const sequence = scanSequence
  const opGeneration = ++operationGeneration
  operationGroupId.value = group.id
  let fullMembers: Question[] = []
  try {
    if (group.members.length > 500) throw new Error('本组超过 500 道题，请先缩小整理范围')
    for (let offset = 0; offset < group.members.length; offset += 100) {
      const batch = await backend.getQuestions(group.members.slice(offset, offset + 100).map(m => m.id))
      if (unmounted || opGeneration !== operationGeneration || sequence !== scanSequence) {
        if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
        return
      }
      fullMembers.push(...batch)
    }
    const versions = new Map(group.members.map(m => [m.id, m.contentVersion]))
    if (fullMembers.length !== group.members.length || fullMembers.some(q => q.deletedAt || q.contentVersion !== versions.get(q.id))) throw new Error('题目已变更，请重新查重后再处理')
  } catch (reason) {
    if (!unmounted && opGeneration === operationGeneration) {
      if (sequence === scanSequence) ElMessage.error(errorMessage(reason, '题干读取失败，请重新检查后再处理'))
      operationGroupId.value = null
    }
    return
  }
  if (unmounted || opGeneration !== operationGeneration || sequence !== scanSequence) {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
    return
  }
  const fullKeeper = fullMembers.find(q => q.id === keeperId)!
  const mergedTags = [...new Map(fullMembers.flatMap(q => q.tags).map(tag => [tag.id, tag.name])).values()]
  const classifications = [...new Set(fullMembers.map(q => `${q.subjectName} / ${q.chapterName} / ${q.unitName || '未分单元'}`))]
  try {
    await ElMessageBox.confirm(
      h('div', [
        h('p', group.duplicateKind === 'suspected' ? '这些题仅为疑似重复，请确认内容差异可以舍弃。保留以下题目：' : '保留以下题目：'),
        h(QuestionStemSummary, { content: fullKeeper.stem, lines: 3 }),
        h('p', `归并后标签：${mergedTags.join('、') || '无'}（共 ${mergedTags.length} 个）`),
        h('p', `保留分类：${fullKeeper.subjectName} / ${fullKeeper.chapterName} / ${fullKeeper.unitName || '未分单元'}。`),
        ...(classifications.length > 1 ? [h('p', `本组分类不同：${classifications.join('；')}。其他分类保留在回收站中的原题上。`)] : []),
        h('p', `其余 ${recycleIds.length} 道题移入回收站。归并后可撤销，历史试卷快照保持不变。`),
      ]),
      '确认处理重复题',
      {
        type: 'warning',
        confirmButtonText: '归并标签并回收',
        cancelButtonText: '取消',
      },
    )
  } catch {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
    return
  }
  if (unmounted || opGeneration !== operationGeneration || sequence !== scanSequence) {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
    return
  }
  operationGroupId.value = group.id
  try {
    const receipt = await backend.mergeQuestionDuplicates({ keeperId, duplicateKind: group.duplicateKind,
      members: group.members.map(m => ({ id: m.id, expectedContentVersion: m.contentVersion })),
    })
    if (unmounted || opGeneration !== operationGeneration) return
    mergeReceiptRevision += 1
    latestMerge.value = receipt
    ElMessage.success(`已保留 1 道题，其余 ${recycleIds.length} 道已移入回收站`)
    try {
      await appStore.refreshTaxonomy()
      if (unmounted || opGeneration !== operationGeneration || sequence !== scanSequence) return
      await scan()
    } catch (reason) {
      if (!unmounted && opGeneration === operationGeneration) {
        ElMessage.warning(errorMessage(reason, '题目已归并，但列表刷新失败，请重新检查'))
      }
    }
  } catch (reason) {
    if (!unmounted && opGeneration === operationGeneration) {
      ElMessage.error(errorMessage(reason, '处理重复题失败'))
    }
  } finally {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
  }
}

async function undoMerge() {
  if (!latestMerge.value || operationGroupId.value) return
  const sequence = scanSequence
  const opGeneration = ++operationGeneration
  const mergeId = latestMerge.value.id
  operationGroupId.value = 'undo'
  try {
    await backend.undoQuestionDuplicateMerge(mergeId)
    if (unmounted || opGeneration !== operationGeneration) return
    mergeReceiptRevision += 1
    latestMerge.value = null
    ElMessage.success('已恢复重复题及保留题原有的标签')
    try {
      await appStore.refreshTaxonomy()
      if (unmounted || opGeneration !== operationGeneration || sequence !== scanSequence) return
      await scan()
    } catch (reason) {
      if (!unmounted && opGeneration === operationGeneration) {
        ElMessage.warning(errorMessage(reason, '归并已撤销，但列表刷新失败，请重新检查'))
      }
    }
  } catch (reason) {
    if (!unmounted && opGeneration === operationGeneration) {
      ElMessage.error(errorMessage(reason, '撤销归并失败'))
    }
  } finally {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
  }
}

async function ignoreSuspected(group: QuestionDuplicateGroup) {
  const [first, second] = group.members
  if (!first || !second || operationGroupId.value) return
  const sequence = scanSequence
  const opGeneration = ++operationGeneration
  operationGroupId.value = group.id
  try {
    await backend.ignoreQuestionDuplicate({
      firstQuestionId: first.id,
      firstContentVersion: first.contentVersion,
      secondQuestionId: second.id,
      secondContentVersion: second.contentVersion,
    })
    if (unmounted || opGeneration !== operationGeneration) return
    ElMessage.success('已标记为非重复；其中任一题修改后会自动重新检查')
    if (sequence !== scanSequence) return
    await scan()
  } catch (reason) {
    if (!unmounted && opGeneration === operationGeneration) {
      ElMessage.error(errorMessage(reason, '标记非重复失败'))
    }
  } finally {
    if (!unmounted && opGeneration === operationGeneration) operationGroupId.value = null
  }
}

function formatTime(timestamp: number) {
  return new Date(timestamp).toLocaleString('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  })
}

watch(
  () => [route.query.subjectId, route.query.chapterId, route.query.unitId, route.query.unassignedUnit, appStore.subjects.length],
  () => void scan(),
  { immediate: true },
)
</script>

<template>
  <main class="page-main duplicate-check-page">
    <PageHeader
      title="题目查重"
      :subtitle="`检查范围：${scopeName}；范围内题目会与整个题库的未删除题目比较。`"
    >
      <el-button @click="router.push('/questions')">返回题库</el-button>
      <el-button type="primary" :loading="loading" :disabled="!scopeIsValid" @click="scan">重新检查</el-button>
    </PageHeader>
    <el-alert v-if="latestMerge" type="info" :closable="false">
      <template #title>最近一次归并回收了 {{ latestMerge.recycledCount }} 道题，保留题共 {{ latestMerge.mergedTagCount }} 个标签。
        <el-button link type="primary" :disabled="!!operationGroupId || loading" @click="undoMerge">撤销这次归并</el-button>
      </template>
    </el-alert>

    <section v-if="loading" class="surface scan-state" aria-live="polite">
      <el-progress :percentage="100" :indeterminate="true" :duration="1.5" />
      <h2>正在检查重复题目</h2>
      <p>题目较多时可能需要一些时间。检查期间不会修改任何题目。</p>
      <el-button @click="cancelScan">取消检查</el-button>
    </section>

    <section v-else-if="!hasRequestedScope" class="surface tk-empty-state scope-picker-state">
      <div class="tk-empty-state__icon"><el-icon><CopyDocument /></el-icon></div>
      <strong>请先选择要查重的学科或章节</strong>
      <p>选中范围后，系统会将其中的题目与整个题库的全部未删除题目比对，找出完全重复与疑似重复项。</p>
      <div v-if="appStore.subjects.length" class="scope-quick-list">
        <el-button
          v-for="item in appStore.subjects"
          :key="item.id"
          plain
          type="primary"
          @click="router.push({ path: '/duplicate-check', query: { subjectId: item.id } })"
        >
          检查「{{ item.name }}」
        </el-button>
      </div>
      <el-button v-else type="primary" @click="router.push('/questions')">返回题库</el-button>
    </section>

    <el-alert
      v-else-if="loadError"
      :title="loadError"
      type="error"
      show-icon
      :closable="false"
    />

    <template v-else-if="result">
      <section class="scan-summary" aria-label="查重结果摘要">
        <div class="surface summary-item"><strong>{{ result.scannedQuestionCount }}</strong><span>范围内题目</span></div>
        <div class="surface summary-item"><strong>{{ result.comparedQuestionCount }}</strong><span>题库活跃题目</span></div>
        <div class="surface summary-item summary-item--exact"><strong>{{ result.exactGroups.length }}</strong><span>完全重复组</span></div>
        <div class="surface summary-item summary-item--suspected"><strong>{{ result.suspectedGroups.length }}</strong><span>疑似重复组</span></div>
      </section>

      <section class="surface result-panel">
        <el-tabs v-model="activeTab">
          <el-tab-pane :label="`完全重复（${result.exactGroups.length}）`" name="exact" />
          <el-tab-pane :label="`疑似重复（${result.suspectedGroups.length}）`" name="suspected" />
        </el-tabs>

        <div v-if="!groups.length" class="empty-result">
          <el-empty :description="activeTab === 'exact' ? '没有发现完全重复题目' : '没有发现疑似重复题目'" />
        </div>

        <div v-else class="duplicate-groups">
          <article v-for="(group, groupIndex) in groups" :key="group.id" class="duplicate-group">
            <header class="duplicate-group__header">
              <div>
                <strong>{{ activeTab === 'exact' ? `完全重复组 ${groupIndex + 1}` : `疑似重复组 ${groupIndex + 1}` }}</strong>
                <span v-if="activeTab === 'suspected'">相似度 {{ group.similarityPercent }}%</span>
                <span v-else>内容指纹一致</span>
              </div>
              <small>请选择要保留的题目</small>
            </header>

            <el-radio-group v-model="keepers[group.id]" class="duplicate-members">
              <div
                v-for="member in group.members"
                :key="member.id"
                class="duplicate-member"
                :class="{ 'is-keeper': keepers[group.id] === member.id }"
              >
                <el-radio :value="member.id" size="large">保留此题</el-radio>
                <div class="duplicate-member__content">
                  <div class="duplicate-member__meta">
                    <el-tag v-if="isInScope(member)" size="small" type="primary">检查范围内</el-tag>
                    <el-tag size="small" effect="plain">{{ questionTypeLabel(member.type, appStore.questionTypes) }}</el-tag>
                    <span>{{ member.subjectName }} / {{ member.chapterName }} / {{ member.unitName || '未分单元' }}</span>
                  </div>
                  <DuplicateStemSummary
                    :key="`${scanSequence}:${member.id}:${member.contentVersion}`"
                    class="duplicate-member__stem"
                    :load="() => loadStem(member)"
                  />
                  <small>创建：{{ formatTime(member.createdAt) }} · 最近修改：{{ formatTime(member.updatedAt) }}</small>
                </div>
                <el-button @click="openPreview(member.id)">查看内容</el-button>
              </div>
            </el-radio-group>

            <footer class="duplicate-group__actions">
              <el-button
                v-if="activeTab === 'suspected'"
                :loading="operationGroupId === group.id"
                @click="ignoreSuspected(group)"
              >
                标记为非重复
              </el-button>
              <el-button
                type="danger"
                plain
                :loading="operationGroupId === group.id"
                @click="recycleDuplicates(group)"
              >
                保留所选题目，其余移入回收站
              </el-button>
            </footer>
          </article>
        </div>
      </section>

      <el-alert
        class="result-note"
        title="“疑似重复”只表示文字相似，不会自动删除；每道范围内题目最多比较 256 个最接近的候选。标记为非重复后，只要其中一道题被修改，这一对题目就会重新参与检查。"
        type="info"
        show-icon
        :closable="false"
      />
    </template>

    <QuestionPreviewDrawer
      v-model="previewOpen"
      :question="previewQuestion"
      :show-add-to-paper="false"
    />
  </main>
</template>

<style scoped>
.duplicate-check-page {
  overflow: auto;
}

.scan-state {
  min-height: 260px;
  padding: 44px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  text-align: center;
}

.scan-state .el-progress {
  width: min(460px, 80%);
}

.scan-state h2 {
  margin: 26px 0 8px;
  color: var(--tk-ink-primary);
  font-size: 18px;
}

.scan-state p {
  margin: 0 0 20px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-base);
}

.scope-picker-state {
  min-height: 300px;
}

.scope-quick-list {
  margin-top: 6px;
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 10px;
}

.scan-summary {
  margin-bottom: 16px;
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
}

.summary-item {
  padding: 16px 18px;
  display: flex;
  align-items: baseline;
  gap: 10px;
}

.summary-item strong {
  color: var(--tk-brand-600);
  font-size: 26px;
  font-variant-numeric: tabular-nums;
}

.summary-item span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
}

.summary-item--exact strong { color: var(--tk-danger); }
.summary-item--suspected strong { color: var(--tk-warning); }

.result-panel {
  padding: 8px 20px 20px;
}

.duplicate-groups {
  display: grid;
  gap: 16px;
}

.duplicate-group {
  overflow: hidden;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
}

.duplicate-group__header {
  padding: 14px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
}

.duplicate-group__header div {
  display: flex;
  align-items: baseline;
  gap: 10px;
}

.duplicate-group__header span,
.duplicate-group__header small {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.duplicate-members {
  width: 100%;
  display: block;
}

.duplicate-member {
  min-height: 92px;
  padding: 14px 16px;
  display: grid;
  grid-template-columns: 100px minmax(0, 1fr) auto;
  align-items: center;
  gap: 14px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
}

.duplicate-member.is-keeper {
  background: var(--tk-bg-selected);
  box-shadow: inset 3px 0 var(--tk-brand-600);
}

.duplicate-member__content {
  min-width: 0;
}

.duplicate-member__meta {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 7px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.duplicate-member__stem {
  margin: 8px 0;
  overflow: hidden;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
  font-weight: 600;
  line-height: 1.55;
}

.duplicate-member__content > small {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.duplicate-group__actions {
  padding: 12px 16px;
  display: flex;
  justify-content: flex-end;
  gap: 10px;
  background: var(--tk-bg-sidebar);
}

.duplicate-group__actions :deep(.el-button + .el-button) {
  margin-left: 0;
}

.empty-result {
  min-height: 260px;
  display: grid;
  place-items: center;
}

.result-note {
  margin-top: 16px;
}

@media (max-width: 1000px) {
  .scan-summary { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .duplicate-member { grid-template-columns: 90px minmax(0, 1fr); }
  .duplicate-member > .el-button { grid-column: 2; justify-self: start; }
}
</style>

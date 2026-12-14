<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { DataBoard, Histogram, PieChart, PriceTag } from '@element-plus/icons-vue'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { QuestionSummary, QuestionType } from '../types/domain'
import { readAllPages } from '../utils/boundedPages'
import { effectiveQuestionTypes } from '../utils/questionTypes'
import { questionTypeChartColor } from '../utils/questionTypeTone'

type StatisticsSection = 'overview' | 'types' | 'subjects' | 'tags'
type Period = 'settings' | '30' | '90' | 'all'
type RecentMetric = 'added' | 'used'

interface DistributionItem {
  id: string
  label: string
  value: number
  color: string
}

interface ChapterStatistics {
  id: string
  name: string
  subject: string
  count: number
}

interface TagStatistics {
  id: string
  name: string
  count: number
}

const PAGE_SIZE = 100
const MAX_PAGES = 10_000
const MAX_ITEMS = PAGE_SIZE * MAX_PAGES
const DISTRIBUTION_COLORS = [
  'var(--tk-chart-1)',
  'var(--tk-chart-3)',
  'var(--tk-chart-2)',
  'var(--tk-chart-4)',
  'var(--tk-chart-6)',
  'var(--tk-chart-5)',
]
const DONUT_RADIUS = 68
const DONUT_CIRCUMFERENCE = 2 * Math.PI * DONUT_RADIUS
const hoveredSubjectId = ref<string | null>(null)
const appStore = useAppStore()
const activeSection = ref<StatisticsSection>('overview')
const period = ref<Period>('settings')
const recentAddedDays = ref(30)
const recentUsedDays = ref(30)
const questions = ref<QuestionSummary[]>([])
const loading = ref(false)
const loadError = ref<string | null>(null)
let loadSequence = 0
let disposed = false

/** 统计页卸载或触发新一轮加载时用于短路中止旧分页读取 */
class StaleStatisticsLoadError extends Error {}

function isCurrentLoad(sequence: number) {
  return !disposed && sequence === loadSequence
}

async function loadQuestions() {
  const sequence = ++loadSequence
  loading.value = true
  loadError.value = null

  try {
    // 使用轻量摘要接口分页拉取全部未删除题目，避免水合选项/答案/解析与富文本 JSON
    const loaded = await readAllPages(
      async (page, pageSize) => {
        if (!isCurrentLoad(sequence)) throw new StaleStatisticsLoadError()
        const result = await backend.listQuestionSummaries({
          keyword: '',
          tagIds: [],
          tagMatchMode: 'all',
          usage: 'all',
          deleted: false,
          page,
          pageSize,
        })
        if (!isCurrentLoad(sequence)) throw new StaleStatisticsLoadError()
        return result
      },
      { pageSize: PAGE_SIZE, maxPages: MAX_PAGES, maxItems: MAX_ITEMS },
      {},
      (_code, reason, { maxItems, maxPages }) => {
        const messages = {
          parameters: '题库统计分页参数无效。',
          response: '题库返回了无效的分页数据，请重新加载。',
          limit: `题目数量超过单次统计安全上限（${maxItems.toLocaleString('zh-CN')} 道或 ${maxPages.toLocaleString('zh-CN')} 页），请先清理题库后重试。`,
          total: '统计期间题库内容发生了变化，请重新加载。',
          duplicate: '题库分页返回了重复题目，请重新加载。',
          incomplete: '题库分页提前结束或题目数量与总数不一致，请重新加载。',
          pages: `题目分页超过 ${maxPages.toLocaleString('zh-CN')} 页，已停止加载以避免无限请求。`,
        }
        return new Error(messages[reason])
      },
    )
    if (!isCurrentLoad(sequence)) return
    questions.value = loaded
  } catch (reason) {
    if (reason instanceof StaleStatisticsLoadError || !isCurrentLoad(sequence)) return
    questions.value = []
    loadError.value = errorMessage(reason, '统计数据加载失败。')
  } finally {
    if (isCurrentLoad(sequence)) loading.value = false
  }
}

onMounted(() => {
  void loadQuestions()
  void backend.getSettings()
    .then((settings) => {
      recentAddedDays.value = settings.recentAddedDays
      recentUsedDays.value = settings.recentUsedDays
    })
    .catch(() => undefined)
})

onBeforeUnmount(() => {
  disposed = true
  loadSequence += 1
})

const periodOptions = computed<Array<{ value: Period; label: string }>>(() => [
  { value: 'settings', label: `按设置（新增 ${recentAddedDays.value} 天 / 使用 ${recentUsedDays.value} 天）` },
  { value: '30', label: '最近 30 天' },
  { value: '90', label: '最近 90 天' },
  { value: 'all', label: '全部时间' },
])

function selectedDays(metric: RecentMetric): number | null {
  if (period.value === 'all') return null
  if (period.value === 'settings') {
    return metric === 'added' ? recentAddedDays.value : recentUsedDays.value
  }
  return Number(period.value)
}

function metricPeriodLabel(metric: RecentMetric) {
  const days = selectedDays(metric)
  return days === null ? '全部时间' : `最近 ${days} 天`
}

function isInSelectedPeriod(timestamp: number | null | undefined, metric: RecentMetric) {
  if (timestamp == null || !Number.isFinite(timestamp)) return false
  const days = selectedDays(metric)
  return days === null || timestamp >= Date.now() - days * 24 * 60 * 60 * 1000
}

const typeData = computed<DistributionItem[]>(() => {
  const definitions = effectiveQuestionTypes(appStore.questionTypes)
  const counts = new Map<QuestionType, number>(definitions.map((definition) => [definition.code, 0]))
  for (const question of questions.value) counts.set(question.type, (counts.get(question.type) ?? 0) + 1)
  return definitions.map((definition, index) => ({
    id: definition.code,
    label: definition.name,
    value: counts.get(definition.code) ?? 0,
    color: questionTypeChartColor(definition.code, definitions, index),
  }))
})

const subjectData = computed<DistributionItem[]>(() => {
  const subjects = [...appStore.subjects].sort((a, b) => a.sortOrder - b.sortOrder)
  const subjectIds = new Set(subjects.map((subject) => subject.id))
  const counts = new Map(subjects.map((subject) => [subject.id, 0]))
  let uncategorizedCount = 0

  for (const question of questions.value) {
    if (subjectIds.has(question.subjectId)) counts.set(question.subjectId, (counts.get(question.subjectId) ?? 0) + 1)
    else uncategorizedCount += 1
  }

  const data = subjects
    .map((subject, index) => ({
      id: subject.id,
      label: subject.name,
      value: counts.get(subject.id) ?? 0,
      color: DISTRIBUTION_COLORS[index % DISTRIBUTION_COLORS.length],
    }))
    .filter((item) => item.value > 0)

  if (uncategorizedCount > 0) {
    data.push({
      id: '__uncategorized__',
      label: '未分类学科',
      value: uncategorizedCount,
      color: 'var(--tk-chart-8)',
    })
  }
  return data
})

const chapterData = computed<ChapterStatistics[]>(() => {
  const chapterLookup = new Map<string, { name: string; subject: string; sortOrder: number }>()
  for (const subject of appStore.subjects) {
    for (const chapter of subject.chapters) {
      chapterLookup.set(chapter.id, {
        name: chapter.name,
        subject: subject.name,
        sortOrder: chapter.sortOrder,
      })
    }
  }

  const counts = new Map<string, number>()
  let uncategorizedCount = 0
  for (const question of questions.value) {
    if (chapterLookup.has(question.chapterId)) counts.set(question.chapterId, (counts.get(question.chapterId) ?? 0) + 1)
    else uncategorizedCount += 1
  }

  const data = [...counts.entries()].map(([id, count]) => {
    const chapter = chapterLookup.get(id)!
    return { id, name: chapter.name, subject: chapter.subject, count, sortOrder: chapter.sortOrder }
  })
  if (uncategorizedCount > 0) {
    data.push({ id: '__uncategorized__', name: '未分类章节', subject: '未分类学科', count: uncategorizedCount, sortOrder: Number.MAX_SAFE_INTEGER })
  }

  return data
    .sort((a, b) => b.count - a.count || a.sortOrder - b.sortOrder || a.name.localeCompare(b.name, 'zh-CN'))
    .map(({ id, name, subject, count }) => ({ id, name, subject, count }))
})

const unitData = computed(() => {
  const counts = new Map<string, { id: string; name: string; path: string; count: number }>()
  for (const question of questions.value) {
    const id = question.unitId || `unassigned:${question.chapterId}`
    const entry = counts.get(id) ?? { id, name: question.unitName || '未分单元', path: `${question.subjectName} / ${question.chapterName}`, count: 0 }
    entry.count += 1
    counts.set(id, entry)
  }
  return [...counts.values()].sort((a, b) => b.count - a.count || a.path.localeCompare(b.path, 'zh-CN') || a.name.localeCompare(b.name, 'zh-CN'))
})

const tagData = computed<TagStatistics[]>(() => {
  const tags = [...appStore.tags]
  const knownTagIds = new Set(tags.map((tag) => tag.id))
  const counts = new Map(tags.map((tag) => [tag.id, 0]))
  const missingTags = new Map<string, string>()

  for (const question of questions.value) {
    const uniqueTags = new Map(question.tags.map((tag) => [tag.id, tag]))
    for (const tag of uniqueTags.values()) {
      if (knownTagIds.has(tag.id)) counts.set(tag.id, (counts.get(tag.id) ?? 0) + 1)
      else missingTags.set(tag.id, tag.name)
    }
  }

  const data = tags.map((tag) => ({ id: tag.id, name: tag.name, count: counts.get(tag.id) ?? 0 }))
  for (const [id, name] of missingTags) {
    const count = questions.value.filter((question) => question.tags.some((tag) => tag.id === id)).length
    data.push({ id, name, count })
  }
  return data.sort((a, b) => b.count - a.count || a.name.localeCompare(b.name, 'zh-CN'))
})

const totalQuestions = computed(() => questions.value.length)
const newlyAddedCount = computed(() => questions.value.filter((question) => isInSelectedPeriod(question.createdAt, 'added')).length)
const usedInPeriodCount = computed(() => questions.value.filter((question) => isInSelectedPeriod(question.lastUsedAt, 'used')).length)
const neverUsedCount = computed(() => questions.value.filter((question) => question.lastUsedAt == null).length)
const neverUsedPercent = computed(() => totalQuestions.value === 0 ? 0 : (neverUsedCount.value / totalQuestions.value) * 100)
const maxTypeValue = computed(() => Math.max(0, ...typeData.value.map((item) => item.value)))
const maxChapterCount = computed(() => Math.max(0, ...chapterData.value.map((item) => item.count)))

function relativeHeight(value: number, maximum: number) {
  return maximum <= 0 ? 0 : (value / maximum) * 100
}

function chartBarHeight(value: number, maximum: number) {
  if (maximum <= 0 || value <= 0) return 0
  // 预留顶部 14% 呼吸空间，避免最高柱顶死参考线
  return Math.max(4, (value / maximum) * 86)
}

function percentage(value: number, total: number) {
  return total <= 0 ? '0.0' : ((value / total) * 100).toFixed(1)
}

const donutSegments = computed(() => {
  if (totalQuestions.value === 0 || subjectData.value.length === 0) return []
  let offset = 0
  return subjectData.value.map((item) => {
    const ratio = item.value / totalQuestions.value
    const length = ratio * DONUT_CIRCUMFERENCE
    const segment = {
      ...item,
      length,
      offset,
      percent: (ratio * 100).toFixed(1),
    }
    offset += length
    return segment
  })
})

const activeDonutLabel = computed(() => {
  if (!hoveredSubjectId.value) return { value: totalQuestions.value, caption: '题目总数' }
  const target = donutSegments.value.find((item) => item.id === hoveredSubjectId.value)
  return target
    ? { value: target.value, caption: `${target.label} · ${target.percent}%` }
    : { value: totalQuestions.value, caption: '题目总数' }
})

const metrics = computed(() => [
  { label: '题目总数', value: totalQuestions.value, note: '当前全部未删除题目', tone: 'primary' },
  { label: '期间新增', value: newlyAddedCount.value, note: metricPeriodLabel('added'), tone: 'success' },
  { label: '期间使用', value: usedInPeriodCount.value, note: `${metricPeriodLabel('used')}内最近使用过`, tone: 'violet' },
  { label: '从未使用', value: neverUsedCount.value, note: `占题库 ${neverUsedPercent.value.toFixed(1)}%`, tone: 'warning' },
])

</script>

<template>
  <div class="app-page">
    <aside class="page-sidebar statistics-sidebar">
      <div class="sidebar-title">题库统计</div>
      <nav class="sidebar-menu" aria-label="统计页面导航">
        <button type="button" class="sidebar-menu__item" :class="{ 'is-active': activeSection === 'overview' }" :aria-current="activeSection === 'overview' ? 'page' : undefined" @click="activeSection = 'overview'">
          <el-icon><DataBoard /></el-icon><span>总览</span>
        </button>
        <button type="button" class="sidebar-menu__item" :class="{ 'is-active': activeSection === 'types' }" :aria-current="activeSection === 'types' ? 'page' : undefined" @click="activeSection = 'types'">
          <el-icon><Histogram /></el-icon><span>题型分析</span>
        </button>
        <button type="button" class="sidebar-menu__item" :class="{ 'is-active': activeSection === 'subjects' }" :aria-current="activeSection === 'subjects' ? 'page' : undefined" @click="activeSection = 'subjects'">
          <el-icon><PieChart /></el-icon><span>分类统计</span>
        </button>
        <button type="button" class="sidebar-menu__item" :class="{ 'is-active': activeSection === 'tags' }" :aria-current="activeSection === 'tags' ? 'page' : undefined" @click="activeSection = 'tags'">
          <el-icon><PriceTag /></el-icon><span>标签使用</span>
        </button>
      </nav>
    </aside>

    <section class="page-main statistics-page" :aria-busy="loading">
      <div class="statistics-toolbar">
        <div class="period-switch" role="group" aria-label="统计时间范围">
          <button
            v-for="option in periodOptions"
            :key="option.value"
            type="button"
            :class="{ 'is-active': period === option.value }"
            :aria-pressed="period === option.value"
            :aria-label="`显示${option.label}的新增和使用统计`"
            @click="period = option.value"
          >
            {{ option.label }}
          </button>
        </div>
      </div>

      <div v-if="loading" class="surface state-card" role="status" aria-live="polite">
        <el-skeleton :rows="7" animated />
        <span class="sr-only">正在加载全部题目并生成统计数据</span>
      </div>

      <div v-else-if="loadError" class="surface state-card state-card--error" role="alert">
        <strong>统计数据加载失败</strong>
        <p>{{ loadError }}</p>
        <el-button type="primary" aria-label="重新加载统计数据" @click="loadQuestions">重新加载</el-button>
      </div>

      <template v-else>
        <div class="metric-grid" aria-label="题库统计摘要">
          <article v-for="item in metrics" :key="item.label" class="surface metric-card" :class="`metric-card--${item.tone}`">
            <span>{{ item.label }}</span>
            <strong :class="`is-${item.tone}`">{{ item.value }}</strong>
            <small :class="`is-${item.tone}`">{{ item.note }}</small>
          </article>
        </div>

        <div v-if="totalQuestions === 0" class="surface state-card empty-card" role="status">
          <strong>题库中还没有题目</strong>
          <p>录入或导入题目后，这里会自动显示真实的题型、学科、章节、单元和标签统计。</p>
        </div>

        <div v-else-if="activeSection === 'overview'" class="overview-grid">
          <article class="surface chart-card type-chart-card" role="img" :aria-label="`题型数量分布，共 ${totalQuestions} 道题`">
            <header><h2>各题型数量</h2><p>当前全部未删除题目</p></header>
            <div class="vertical-bars" aria-hidden="true">
              <div v-for="item in typeData" :key="item.id" class="vertical-bar">
                <strong>{{ item.value }}</strong>
                <div class="bar-track"><i :class="{ 'is-empty': item.value === 0 }" :style="{ height: `${chartBarHeight(item.value, maxTypeValue)}%`, background: item.color }" /></div>
                <span>{{ item.label.replace('题', '') }}</span>
              </div>
            </div>
          </article>

          <article class="surface chart-card subject-chart-card" :aria-label="`学科分布，共 ${totalQuestions} 道题`">
            <header><h2>学科分布</h2><p>悬停或聚焦图例可查看单项占比</p></header>
            <div class="donut-wrap" @mouseleave="hoveredSubjectId = null">
              <div class="svg-donut">
                <svg viewBox="0 0 180 180" aria-hidden="true">
                  <circle class="svg-donut__track" cx="90" cy="90" :r="DONUT_RADIUS" />
                  <circle
                    v-for="seg in donutSegments"
                    :key="seg.id"
                    class="svg-donut__seg"
                    :class="{ 'is-dimmed': hoveredSubjectId && hoveredSubjectId !== seg.id }"
                    cx="90"
                    cy="90"
                    :r="DONUT_RADIUS"
                    :style="{ stroke: seg.color }"
                    :stroke-dasharray="`${donutSegments.length > 1 ? Math.max(0, seg.length - 1.5) : seg.length} ${DONUT_CIRCUMFERENCE}`"
                    :stroke-dashoffset="-seg.offset"
                    @mouseenter="hoveredSubjectId = seg.id"
                    @mouseleave="hoveredSubjectId = null"
                  />
                </svg>
                <div class="svg-donut__center" aria-live="polite">
                  <strong class="tabular-nums">{{ activeDonutLabel.value }}</strong>
                  <span>{{ activeDonutLabel.caption }}</span>
                </div>
              </div>
              <div class="legend">
                <button
                  v-for="item in subjectData"
                  :key="item.id"
                  type="button"
                  class="legend-item"
                  :class="{ 'is-active': hoveredSubjectId === item.id }"
                  @mouseenter="hoveredSubjectId = item.id"
                  @mouseleave="hoveredSubjectId = null"
                  @focus="hoveredSubjectId = item.id"
                  @blur="hoveredSubjectId = null"
                ><i :style="{ background: item.color }" />{{ item.label }}（{{ item.value }}）</button>
              </div>
            </div>
          </article>

          <article class="surface chart-card chapter-card">
            <header><h2>章节题量排行</h2><p>当前全部学科</p></header>
            <div class="chapter-list">
              <div v-for="item in chapterData.slice(0, 4)" :key="item.id">
                <p><span>{{ item.name }}</span><strong>{{ item.count }}</strong></p>
                <el-progress :percentage="relativeHeight(item.count, maxChapterCount)" :show-text="false" :stroke-width="6" />
              </div>
            </div>
          </article>
        </div>

        <div v-else-if="activeSection === 'types'" class="surface detail-card">
          <header class="detail-card__header">
            <div><h2>题型构成</h2><p>共 {{ totalQuestions }} 道题</p></div>
            <el-tag effect="plain">{{ typeData.filter((item) => item.value > 0).length }} 种已使用题型</el-tag>
          </header>
          <div class="horizontal-bars" aria-label="题型数量条形图">
            <div v-for="item in typeData" :key="item.id" class="horizontal-bar">
              <span>{{ item.label }}</span>
              <div><i :style="{ width: `${relativeHeight(item.value, maxTypeValue)}%`, background: item.color }" /></div>
              <strong>{{ item.value }} 题</strong>
            </div>
          </div>
          <el-table :data="typeData" class="statistics-table" aria-label="题型统计表">
            <el-table-column prop="label" label="题型" />
            <el-table-column label="题目数量"><template #default="{ row }">{{ row.value }} 题</template></el-table-column>
            <el-table-column label="题库占比"><template #default="{ row }">{{ percentage(row.value, totalQuestions) }}%</template></el-table-column>
          </el-table>
        </div>

        <div v-else-if="activeSection === 'subjects'" class="subject-detail-grid">
          <article class="surface detail-card subject-detail">
            <header class="detail-card__header"><div><h2>学科题量</h2><p>题目按所属学科统计</p></div></header>
            <div class="donut-wrap donut-wrap--large" @mouseleave="hoveredSubjectId = null">
              <div class="svg-donut svg-donut--large" :aria-label="`学科分布，共 ${totalQuestions} 道题`">
                <svg viewBox="0 0 180 180" aria-hidden="true">
                  <circle class="svg-donut__track" cx="90" cy="90" :r="DONUT_RADIUS" />
                  <circle
                    v-for="seg in donutSegments"
                    :key="seg.id"
                    class="svg-donut__seg"
                    :class="{ 'is-dimmed': hoveredSubjectId && hoveredSubjectId !== seg.id }"
                    cx="90"
                    cy="90"
                    :r="DONUT_RADIUS"
                    :style="{ stroke: seg.color }"
                    :stroke-dasharray="`${donutSegments.length > 1 ? Math.max(0, seg.length - 1.5) : seg.length} ${DONUT_CIRCUMFERENCE}`"
                    :stroke-dashoffset="-seg.offset"
                    @mouseenter="hoveredSubjectId = seg.id"
                    @mouseleave="hoveredSubjectId = null"
                  />
                </svg>
                <div class="svg-donut__center" aria-live="polite">
                  <strong class="tabular-nums">{{ activeDonutLabel.value }}</strong>
                  <span>{{ activeDonutLabel.caption }}</span>
                </div>
              </div>
              <div class="subject-legend">
                <button
                  v-for="item in subjectData"
                  :key="item.id"
                  type="button"
                  class="subject-legend__item"
                  :class="{ 'is-active': hoveredSubjectId === item.id }"
                  @mouseenter="hoveredSubjectId = item.id"
                  @mouseleave="hoveredSubjectId = null"
                  @focus="hoveredSubjectId = item.id"
                  @blur="hoveredSubjectId = null"
                >
                  <span><i :style="{ background: item.color }" />{{ item.label }}</span>
                  <strong class="tabular-nums">{{ item.value }} 题</strong>
                </button>
              </div>
            </div>
          </article>
          <article class="surface detail-card">
            <header class="detail-card__header"><div><h2>章节排行</h2><p>按题目数量从高到低</p></div></header>
            <div class="rank-list">
              <div v-for="(item, index) in chapterData" :key="item.id">
                <span class="rank">{{ index + 1 }}</span>
                <div><strong>{{ item.name }}</strong><small>{{ item.subject }}</small></div>
                <b>{{ item.count }} 题</b>
              </div>
            </div>
          </article>
          <article class="surface detail-card unit-detail">
            <header class="detail-card__header"><div><h2>单元题量</h2><p>未分单元题目按所属章节分别统计</p></div></header>
            <div class="rank-list"><div v-for="(item, index) in unitData" :key="item.id">
              <span class="rank">{{ index + 1 }}</span><div><strong>{{ item.name }}</strong><small>{{ item.path }}</small></div><b>{{ item.count }} 题</b>
            </div></div>
          </article>
        </div>

        <div v-else class="surface detail-card">
          <header class="detail-card__header">
            <div><h2>标签使用排行</h2><p>按当前关联题目数从高到低</p></div>
            <span class="muted">共 {{ tagData.length }} 个标签</span>
          </header>
          <div v-if="tagData.length" class="tag-grid">
            <article v-for="tag in tagData" :key="tag.id" class="tag-stat">
              <span>{{ tag.name }}</span>
              <strong>{{ tag.count }}</strong>
              <small>{{ tag.count > 0 ? `占题库 ${percentage(tag.count, totalQuestions)}%` : '尚未用于任何题目' }}</small>
            </article>
          </div>
          <div v-else class="inline-empty" role="status">当前还没有标签。</div>
          <div class="info-banner">标签统计只展示当前真实关联情况，不会自动合并或删除已有标签。</div>
        </div>
      </template>
    </section>
  </div>
</template>

<style scoped>
.statistics-sidebar {
  padding-top: 2px;
}

.statistics-sidebar .sidebar-menu__item .el-icon {
  font-size: 16px;
}

.statistics-page {
  display: flex;
  flex-direction: column;
}

.statistics-toolbar {
  margin-bottom: 16px;
  display: flex;
  justify-content: flex-end;
}

.period-switch {
  display: inline-flex;
  padding: 3px;
  gap: 2px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: 10px;
  background: var(--tk-bg-subtle);
}

.period-switch button {
  min-height: 32px;
  padding: 0 14px;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: var(--tk-ink-muted);
  cursor: pointer;
  font-size: var(--tk-text-xs);
  font-weight: 500;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease, box-shadow var(--tk-dur-fast) ease;
}

.period-switch button:hover,
.period-switch button:focus-visible {
  color: var(--tk-ink-primary);
}

.period-switch button.is-active {
  background: var(--tk-bg-surface);
  color: var(--tk-brand-600);
  font-weight: 600;
  box-shadow: var(--tk-shadow-xs);
}

.metric-grid {
  margin-bottom: 16px;
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 14px;
}

.metric-card {
  position: relative;
  min-height: 118px;
  padding: 18px 20px;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.metric-card::before {
  position: absolute;
  top: 0;
  right: 0;
  left: 0;
  height: 3px;
  background: var(--tk-border-subtle);
  content: '';
}

.metric-card--primary::before {
  background: linear-gradient(90deg, var(--tk-brand-600), var(--tk-brand-400));
}

.metric-card--success::before {
  background: linear-gradient(90deg, var(--tk-success), #22c55e);
}

.metric-card--violet::before {
  background: linear-gradient(90deg, var(--tk-violet), #8b5cf6);
}

.metric-card--warning::before {
  background: linear-gradient(90deg, var(--tk-warning), #f59e0b);
}

.metric-card > span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  font-weight: 500;
}

.metric-card strong {
  margin-top: 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-xl);
  font-weight: 750;
  font-variant-numeric: tabular-nums;
  line-height: 1.1;
  letter-spacing: -0.02em;
}

.metric-card small {
  margin-top: 8px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.metric-card .is-primary { color: var(--tk-brand-600); }
.metric-card strong.is-success { color: var(--tk-success); }
.metric-card strong.is-violet { color: var(--tk-violet); }
.metric-card small.is-warning { color: var(--tk-warning); font-weight: 500; }

.state-card {
  min-height: 320px;
  padding: 32px;
}

.state-card--error,
.empty-card {
  display: grid;
  place-items: center;
  align-content: center;
  text-align: center;
}

.state-card--error strong,
.empty-card strong {
  color: var(--tk-ink-primary);
  font-size: 17px;
}

.state-card--error p,
.empty-card p {
  max-width: 560px;
  margin: 8px 0 18px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
}

.overview-grid {
  min-height: 430px;
  flex: 1;
  display: grid;
  grid-template-columns: 1.28fr 1.02fr 0.88fr;
  gap: 14px;
}

.chart-card,
.detail-card {
  padding: 20px;
}

.chart-card header h2,
.detail-card__header h2 {
  margin: 0;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-md);
  font-weight: 700;
}

.chart-card header p,
.detail-card__header p {
  margin: 4px 0 0;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.vertical-bars {
  height: 296px;
  margin-top: 22px;
  padding: 10px 14px 0;
  display: flex;
  align-items: flex-end;
  justify-content: space-around;
  gap: 8px;
  overflow-x: auto;
  border-bottom: 1px solid var(--tk-border-base);
  background-image: repeating-linear-gradient(
    to top,
    transparent 0,
    transparent 58px,
    var(--tk-border-subtle) 58px,
    var(--tk-border-subtle) 59px
  );
}

.vertical-bar {
  flex: 1 0 46px;
  max-width: 72px;
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
}

.vertical-bar strong {
  margin-bottom: 6px;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.bar-track {
  min-height: 0;
  flex: 1;
  width: 28px;
  display: flex;
  align-items: flex-end;
}

.bar-track i {
  width: 100%;
  min-height: 4px;
  border-radius: 6px 6px 2px 2px;
  opacity: 0.92;
  transition: transform var(--tk-dur-fast) var(--tk-ease-out), opacity var(--tk-dur-fast) ease;
}

.bar-track i.is-empty {
  min-height: 0;
  opacity: 0;
}

.vertical-bar:hover .bar-track i {
  opacity: 1;
  transform: translateY(-2px);
}

.vertical-bar span {
  padding: 10px 0 0;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  font-weight: 500;
  white-space: nowrap;
}

.donut-wrap {
  min-height: 330px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
}

.svg-donut {
  position: relative;
  width: 184px;
  height: 184px;
  flex: 0 0 auto;
}

.svg-donut--large {
  width: 210px;
  height: 210px;
}

.svg-donut svg {
  width: 100%;
  height: 100%;
  transform: rotate(-90deg);
}

.svg-donut__track {
  fill: none;
  stroke: var(--tk-bg-subtle);
  stroke-width: 22;
}

.svg-donut__seg {
  fill: none;
  stroke-width: 22;
  cursor: pointer;
  transition: opacity var(--tk-dur-fast) ease, stroke-width var(--tk-dur-fast) ease;
}

.svg-donut__seg:hover {
  stroke-width: 25;
}

.svg-donut__seg.is-dimmed {
  opacity: 0.32;
}

.svg-donut__center {
  position: absolute;
  inset: 28px;
  display: grid;
  place-items: center;
  align-content: center;
  text-align: center;
  pointer-events: none;
}

.svg-donut__center strong {
  color: var(--tk-ink-primary);
  font-size: 26px;
  font-weight: 750;
  line-height: 1.1;
}

.svg-donut__center span {
  max-width: 110px;
  margin-top: 4px;
  overflow: hidden;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.legend {
  margin-top: 22px;
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 8px 12px;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
}

.legend-item {
  padding: 3px 8px;
  display: inline-flex;
  align-items: center;
  border: 0;
  border-radius: var(--tk-radius-pill);
  background: transparent;
  color: inherit;
  cursor: pointer;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.legend-item:hover,
.legend-item:focus-visible,
.legend-item.is-active {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.legend i,
.subject-legend i {
  width: 8px;
  height: 8px;
  margin-right: 6px;
  display: inline-block;
  border-radius: 50%;
}

.chapter-list {
  margin-top: 20px;
}

.chapter-list > div {
  margin-bottom: 18px;
}

.chapter-list p {
  margin: 0 0 8px;
  display: flex;
  justify-content: space-between;
  gap: 10px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
}

.chapter-list p span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chapter-list p strong {
  font-variant-numeric: tabular-nums;
}

.detail-card {
  min-height: 460px;
}

.detail-card__header {
  margin-bottom: 22px;
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
}

.horizontal-bars {
  margin-bottom: 26px;
  display: grid;
  gap: 14px;
}

.horizontal-bar {
  display: grid;
  grid-template-columns: 120px minmax(200px, 1fr) 76px;
  align-items: center;
  gap: 14px;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
}

.horizontal-bar > div {
  height: 10px;
  overflow: hidden;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-bg-subtle);
}

.horizontal-bar i {
  height: 100%;
  display: block;
  border-radius: var(--tk-radius-pill);
}

.horizontal-bar strong {
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.statistics-table {
  border-top: 1px solid var(--tk-border-subtle);
}

.subject-detail-grid {
  display: grid;
  grid-template-columns: 1fr 1.2fr;
  gap: 14px;
}

.donut-wrap--large {
  min-height: 0;
  flex-direction: row;
  gap: 36px;
}

.subject-legend {
  min-width: 190px;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.subject-legend__item {
  position: relative;
  width: 100%;
  padding: 10px 8px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  text-align: left;
  cursor: pointer;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.subject-legend__item:not(:last-child)::after {
  position: absolute;
  right: 8px;
  bottom: -1px;
  left: 8px;
  height: 1px;
  background: var(--tk-border-subtle);
  content: '';
  pointer-events: none;
}

.subject-legend__item:hover::after,
.subject-legend__item:focus-visible::after,
.subject-legend__item.is-active::after {
  opacity: 0;
}

.subject-legend__item > span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.subject-legend__item strong {
  flex-shrink: 0;
  white-space: nowrap;
}

.subject-legend__item:hover,
.subject-legend__item:focus-visible,
.subject-legend__item.is-active {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.rank-list > div {
  padding: 12px 0;
  display: grid;
  grid-template-columns: 30px 1fr auto;
  align-items: center;
  gap: 12px;
  border-bottom: 1px solid var(--tk-border-subtle);
}

.rank {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-xs);
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.rank-list strong,
.rank-list small {
  display: block;
}

.rank-list strong {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
}

.rank-list small {
  margin-top: 3px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.rank-list b {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-variant-numeric: tabular-nums;
}

.tag-grid {
  margin-bottom: 18px;
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 12px;
}

.tag-stat {
  padding: 16px 18px;
  display: grid;
  grid-template-columns: 1fr auto;
  gap: 8px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-primary);
}

.tag-stat span {
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.tag-stat strong {
  color: var(--tk-brand-600);
  font-size: 20px;
  font-variant-numeric: tabular-nums;
}

.tag-stat small {
  grid-column: 1 / -1;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.inline-empty {
  padding: 36px;
  color: var(--tk-ink-muted);
  text-align: center;
}

.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  padding: 0;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  border: 0;
}

@media (max-width: 1320px) {
  .donut-wrap--large {
    flex-direction: column;
    gap: 20px;
  }

  .subject-legend {
    width: 100%;
  }
}

@media (max-width: 1200px) {
  .overview-grid {
    grid-template-columns: 1fr 1fr;
  }

  .chapter-card {
    grid-column: 1 / -1;
  }

  .metric-card {
    padding: 16px;
  }

  .tag-grid {
    grid-template-columns: repeat(3, 1fr);
  }
}

@media (max-width: 1020px) {
  .metric-grid,
  .subject-detail-grid {
    grid-template-columns: repeat(2, 1fr);
  }

  .subject-detail-grid {
    grid-template-columns: 1fr;
  }
}
</style>

<style scoped>
.unit-detail { grid-column: 1 / -1; }
</style>

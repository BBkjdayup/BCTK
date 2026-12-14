<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ElMessage } from 'element-plus'
import {
  Search,
  ArrowDown,
  ArrowRight,
  Setting,
  Download,
  PriceTag,
  Delete,
  Tickets,
  Plus,
  MoreFilled,
  CopyDocument,
  Fold,
  Expand,
} from '@element-plus/icons-vue'
import AppContextMenu from './AppContextMenu.vue'
import { useTaxonomyActions } from '../composables/useTaxonomyActions'
import { useAppStore } from '../stores/app'
import { sidebarCollapsed, toggleSidebarCollapsed } from '../utils/appearance'
import type { Chapter, Subject, Unit } from '../types/domain'
import type { ContextMenuItem } from '../types/contextMenu'

const props = withDefaults(defineProps<{
  selectedSubjectId?: string
  selectedChapterId?: string
  selectedUnitId?: string | null
  unassignedUnit?: boolean
  title?: string
}>(), {
  title: '题目分类',
})

const emit = defineEmits<{
  select: [payload: { subjectId?: string; chapterId?: string; unitId?: string; unassignedUnit?: boolean }]
}>()

const route = useRoute()
const router = useRouter()
const appStore = useAppStore()
const {
  promptRenameSubject,
  confirmDeleteSubject,
  promptCreateChapter,
  promptRenameChapter,
  confirmDeleteChapter,
  promptCreateUnit,
  promptRenameUnit,
  confirmDeleteUnit,
} = useTaxonomyActions()
const keyword = ref('')
const expanded = ref(new Set(appStore.subjects.map((subject) => subject.id)))
const contextMenuOpen = ref(false)
const contextMenuX = ref(0)
const contextMenuY = ref(0)
const contextMenuItems = ref<ContextMenuItem[]>([])
const contextSubject = ref<Subject>()
const contextChapter = ref<Chapter>()
const contextUnit = ref<Unit>()

watch(() => [props.selectedSubjectId, props.selectedChapterId, props.selectedUnitId, props.unassignedUnit], () => {
  if (props.selectedUnitId || props.unassignedUnit) {
    expanded.value = new Set([...expanded.value, ...[props.selectedSubjectId, props.selectedChapterId].filter((id): id is string => Boolean(id))])
  }
}, { immediate: true })

const visibleSubjects = computed(() => {
  const value = keyword.value.trim().toLocaleLowerCase('zh-CN')
  if (!value) return appStore.subjects
  return appStore.subjects.map((subject) => {
    if (subject.name.toLocaleLowerCase('zh-CN').includes(value)) return subject
    return { ...subject, chapters: subject.chapters.flatMap((chapter) => {
      if (chapter.name.toLocaleLowerCase('zh-CN').includes(value)) return [chapter]
      const units = chapter.units?.filter((unit) => unit.name.toLocaleLowerCase('zh-CN').includes(value)) ?? []
      return units.length ? [{ ...chapter, units }] : []
    }) }
  }).filter((subject) => subject.chapters.length || subject.name.toLocaleLowerCase('zh-CN').includes(value))
})

function isExpanded(id: string) { return Boolean(keyword.value.trim()) || expanded.value.has(id) }
function unassignedCount(chapter: Chapter) {
  const original = appStore.subjects.flatMap((subject) => subject.chapters).find((item) => item.id === chapter.id) ?? chapter
  return Math.max(0, original.questionCount - (original.units ?? []).reduce((sum, unit) => sum + unit.questionCount, 0))
}
async function createUnit(chapter: Chapter) {
  if (await promptCreateUnit(chapter)) {
    expanded.value = new Set([...expanded.value, chapter.subjectId, chapter.id])
  }
}
async function renameUnit(chapter: Chapter, unit: Unit) {
  await promptRenameUnit(chapter, unit, {
    promptTitle: '重命名单元',
    successMessage: '单元名称已更新',
    errorFallback: '更新单元失败',
  })
}
async function deleteUnit(unit: Unit) {
  await confirmDeleteUnit(unit)
}
function openUnitContextMenu(event: MouseEvent, subject: Subject, chapter: Chapter, unit: Unit) {
  openChapterContextMenu(event, subject, chapter)
  contextUnit.value = unit
  contextMenuItems.value = [
    { id: 'new-question', label: '在该单元新增题目' },
    { id: 'word-import', label: '批量导入到该单元' },
    { id: 'duplicate-check', label: '检查本单元重复题', disabled: !unit.questionCount },
    { id: 'view', label: '查看本单元题目' },
    { id: 'rename', label: '重命名单元' },
    { id: 'manage-order', label: '管理单元顺序' },
    { id: 'delete', label: '删除单元', danger: true, disabled: Boolean(unit.questionCount), hint: unit.questionCount ? '请先移走题目' : undefined },
  ]
}

function toggle(subjectId: string) {
  const next = new Set(expanded.value)
  if (next.has(subjectId)) next.delete(subjectId)
  else next.add(subjectId)
  expanded.value = next
}

function expandAll() {
  expanded.value = new Set(appStore.subjects.flatMap((subject) => [subject.id, ...subject.chapters.map((chapter) => chapter.id)]))
}

function collapseAll() {
  expanded.value = new Set()
}

async function createChapter(subject: Subject) {
  if (await promptCreateChapter(subject)) {
    expanded.value = new Set([...expanded.value, subject.id])
  }
}

async function renameSubject(subject: Subject) {
  await promptRenameSubject(subject, '重命名学科')
}

async function renameChapter(subject: Subject, chapter: Chapter) {
  await promptRenameChapter(subject, chapter, '重命名章节')
}

async function deleteSubject(subject: Subject) {
  await confirmDeleteSubject(subject)
}

async function deleteChapter(chapter: Chapter) {
  await confirmDeleteChapter(chapter)
}

function openSubjectContextMenu(event: MouseEvent, subject: Subject) {
  event.preventDefault()
  contextUnit.value = undefined
  contextSubject.value = subject
  contextChapter.value = undefined
  const hasNoChapter = subject.chapters.length === 0
  contextMenuItems.value = [
    {
      id: 'new-question',
      label: '在该学科新增题目',
      disabled: hasNoChapter,
      hint: hasNoChapter ? '请先新建章节' : undefined,
    },
    { id: 'new-chapter', label: '新建章节' },
    {
      id: 'word-import',
      label: '批量导入到该学科',
      disabled: hasNoChapter,
      hint: hasNoChapter ? '请先新建章节' : undefined,
    },
    {
      id: 'duplicate-check',
      label: '检查本学科重复题',
      disabled: subject.questionCount === 0,
      hint: subject.questionCount === 0 ? '该学科还没有题目' : undefined,
    },
    { id: 'rename', label: '重命名学科' },
    { id: 'manage-order', label: '管理学科、章节与单元顺序' },
    {
      id: 'delete',
      label: '删除学科',
      danger: true,
      disabled: Boolean(subject.chapters.length || subject.questionCount),
      hint: subject.chapters.length || subject.questionCount ? '请先移走题目并删除章节' : undefined,
    },
  ]
  const coords = resolveContextMenuCoords(event)
  contextMenuX.value = coords.x
  contextMenuY.value = coords.y
  contextMenuOpen.value = true
}

function resolveContextMenuCoords(event: MouseEvent) {
  if (event.clientX !== 0 || event.clientY !== 0) {
    return { x: event.clientX, y: event.clientY }
  }
  const el = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
  if (el) {
    const rect = el.getBoundingClientRect()
    return { x: Math.round(rect.left + rect.width / 2), y: Math.round(rect.bottom + 4) }
  }
  return { x: 120, y: 120 }
}

function openChapterContextMenu(event: MouseEvent, subject: Subject, chapter: Chapter) {
  event.preventDefault()
  contextUnit.value = undefined
  contextSubject.value = subject
  contextChapter.value = chapter
  contextMenuItems.value = [
    { id: 'new-question', label: '在该章节新增题目' },
    { id: 'word-import', label: '批量导入到该章节' },
    {
      id: 'duplicate-check',
      label: '检查本章节重复题',
      disabled: chapter.questionCount === 0,
      hint: chapter.questionCount === 0 ? '该章节还没有题目' : undefined,
    },
    { id: 'view', label: '查看本章节题目' },
    { id: 'new-unit', label: '新建单元' },
    { id: 'rename', label: '重命名章节' },
    { id: 'manage-order', label: '管理章节顺序' },
    {
      id: 'delete',
      label: '删除章节',
      danger: true,
      disabled: chapter.questionCount > 0 || Boolean(chapter.units?.length),
      hint: chapter.questionCount ? `请先移走其中 ${chapter.questionCount} 道题` : chapter.units?.length ? '请先删除空单元' : undefined,
    },
  ]
  const coords = resolveContextMenuCoords(event)
  contextMenuX.value = coords.x
  contextMenuY.value = coords.y
  contextMenuOpen.value = true
}

function openDuplicateCheck() {
  const fallbackSubject = props.selectedSubjectId || appStore.subjects[0]?.id
  if (!fallbackSubject) {
    ElMessage.warning('请先创建学科并录入题目后再进行重复检查')
    return
  }
  const hasSelectedSubject = Boolean(props.selectedSubjectId)
  void router.push({
    path: '/duplicate-check',
    query: {
      subjectId: fallbackSubject,
      ...(hasSelectedSubject && props.selectedChapterId ? { chapterId: props.selectedChapterId } : {}),
      ...(hasSelectedSubject && props.selectedUnitId ? { unitId: props.selectedUnitId } : {}),
      ...(hasSelectedSubject && props.unassignedUnit ? { unassignedUnit: '1' } : {}),
    },
  })
}

function handleContextMenu(item: ContextMenuItem) {
  const subject = contextSubject.value
  const chapter = contextChapter.value
  const unit = contextUnit.value
  if (!subject) return
  const defaultChapter = chapter ?? subject.chapters[0]
  if (item.id === 'new-question' && defaultChapter) {
    void router.push({
      path: '/questions/new',
      query: { subjectId: subject.id, chapterId: defaultChapter.id, ...(unit ? { unitId: unit.id } : {}) },
    })
  }
  if (item.id === 'word-import' && defaultChapter) {
    void router.push({
      path: '/word-import',
      query: { subjectId: subject.id, chapterId: defaultChapter.id, ...(unit ? { unitId: unit.id } : {}) },
    })
  }
  if (item.id === 'duplicate-check') {
    void router.push({
      path: '/duplicate-check',
      query: {
        subjectId: subject.id,
        ...(chapter ? { chapterId: chapter.id } : {}),
        ...(unit ? { unitId: unit.id } : {}),
      },
    })
  }
  if (item.id === 'new-unit' && chapter) void createUnit(chapter)
  if (item.id === 'new-chapter') void createChapter(subject)
  if (item.id === 'view' && chapter) emit('select', { subjectId: subject.id, chapterId: chapter.id, unitId: unit?.id })
  if (item.id === 'rename') {
    if (unit && chapter) void renameUnit(chapter, unit)
    else if (chapter) void renameChapter(subject, chapter)
    else void renameSubject(subject)
  }
  if (item.id === 'manage-order') void router.push('/taxonomy')
  if (item.id === 'delete') {
    if (unit) void deleteUnit(unit)
    else if (chapter) void deleteChapter(chapter)
    else void deleteSubject(subject)
  }
}
</script>

<template>
  <aside class="subject-tree page-sidebar" :class="{ 'is-collapsed': sidebarCollapsed }">
    <template v-if="sidebarCollapsed">
      <div class="subject-tree__collapsed">
        <button
          type="button"
          class="sidebar-icon-btn"
          title="展开分类侧栏"
          aria-label="展开分类侧栏"
          @click="toggleSidebarCollapsed"
        >
          <el-icon><Expand /></el-icon>
        </button>
        <span class="collapsed-title">{{ title }}</span>
      </div>
    </template>

    <template v-else>
      <div class="subject-tree__heading">
        <strong>{{ title }}</strong>
        <div class="subject-tree__heading-actions">
          <button
            type="button"
            class="sidebar-icon-btn taxonomy-manage-button"
            :class="{ 'is-active': route.path === '/taxonomy' }"
            title="管理学科、章节与单元"
            aria-label="管理学科、章节与单元"
            @click="router.push('/taxonomy')"
          >
            <el-icon><Setting /></el-icon>
          </button>
          <button
            type="button"
            class="sidebar-icon-btn"
            title="收起分类侧栏"
            aria-label="收起分类侧栏"
            @click="toggleSidebarCollapsed"
          >
            <el-icon><Fold /></el-icon>
          </button>
        </div>
      </div>

      <div class="subject-tree__search">
        <el-input v-model="keyword" size="small" clearable placeholder="搜索学科、章节或单元">
          <template #prefix><el-icon><Search /></el-icon></template>
        </el-input>
      </div>

      <div class="subject-tree__tools">
        <button type="button" @click="expandAll">展开全部</button>
        <span aria-hidden="true">·</span>
        <button type="button" @click="collapseAll">收起全部</button>
      </div>

      <div class="subject-tree__tree">
        <button
          type="button"
          class="tree-row tree-row--root"
          :class="{ 'is-active': !props.selectedSubjectId && !props.selectedChapterId }"
          @click="emit('select', {})"
        >
          <span class="tree-label">全部题目</span>
          <span class="tree-count tabular-nums">{{ appStore.questionCount }}</span>
        </button>

        <div v-for="subject in visibleSubjects" :key="subject.id" class="tree-group">
          <div
            class="tree-row tree-row--subject"
            :class="{ 'is-active': props.selectedSubjectId === subject.id && !props.selectedChapterId }"
            @contextmenu.stop="openSubjectContextMenu($event, subject)"
          >
            <button type="button" class="tree-toggle" :aria-label="expanded.has(subject.id) ? '收起' : '展开'" @click="toggle(subject.id)">
              <el-icon><ArrowDown v-if="isExpanded(subject.id)" /><ArrowRight v-else /></el-icon>
            </button>
            <button type="button" class="tree-label" :title="subject.name" @click="emit('select', { subjectId: subject.id })">{{ subject.name }}</button>
            <div class="tree-row__quick">
              <button type="button" class="tree-quick-btn" title="新建章节" aria-label="新建章节" @click.stop="createChapter(subject)">
                <el-icon><Plus /></el-icon>
              </button>
              <button type="button" class="tree-quick-btn" title="更多操作" aria-label="更多操作" @click.stop="openSubjectContextMenu($event, subject)">
                <el-icon><MoreFilled /></el-icon>
              </button>
            </div>
            <span class="tree-count tabular-nums">{{ subject.questionCount }}</span>
          </div>

          <div v-if="isExpanded(subject.id)" class="tree-children">
            <div v-for="chapter in subject.chapters" :key="chapter.id" class="tree-chapter-wrap">
              <div
                class="tree-row tree-row--chapter"
                :class="{ 'is-active': props.selectedChapterId === chapter.id && !props.selectedUnitId && !props.unassignedUnit }"
                @contextmenu.stop="openChapterContextMenu($event, subject, chapter)"
              >
                <button type="button" class="tree-toggle" :aria-label="isExpanded(chapter.id) ? '收起章节' : '展开章节'" @click="toggle(chapter.id)">
                  <el-icon><ArrowDown v-if="isExpanded(chapter.id)" /><ArrowRight v-else /></el-icon>
                </button>
                <button type="button" class="tree-label" :title="chapter.name" @click="emit('select', { subjectId: subject.id, chapterId: chapter.id })">{{ chapter.name }}</button>
                <div class="tree-row__quick">
                  <button type="button" class="tree-quick-btn" title="新建单元" aria-label="新建单元" @click.stop="createUnit(chapter)">
                    <el-icon><Plus /></el-icon>
                  </button>
                  <button type="button" class="tree-quick-btn" title="更多操作" aria-label="更多操作" @click.stop="openChapterContextMenu($event, subject, chapter)">
                    <el-icon><MoreFilled /></el-icon>
                  </button>
                </div>
                <span class="tree-count tabular-nums">{{ chapter.questionCount }}</span>
              </div>

              <div v-if="isExpanded(chapter.id) && ((chapter.units && chapter.units.length) || (unassignedCount(chapter) && !keyword.trim()))" class="tree-units">
                <button
                  v-for="unit in chapter.units ?? []"
                  :key="unit.id"
                  type="button"
                  class="tree-row tree-row--unit"
                  :class="{ 'is-active': props.selectedUnitId === unit.id }"
                  :title="unit.name"
                  @click="emit('select', { subjectId: subject.id, chapterId: chapter.id, unitId: unit.id })"
                  @contextmenu.stop="openUnitContextMenu($event, subject, chapter, unit)"
                >
                  <span class="tree-label">{{ unit.name }}</span>
                  <span class="tree-count tabular-nums">{{ unit.questionCount }}</span>
                </button>
                <button
                  v-if="unassignedCount(chapter) && !keyword.trim()"
                  type="button"
                  class="tree-row tree-row--unit tree-row--muted"
                  :class="{ 'is-active': props.selectedChapterId === chapter.id && props.unassignedUnit }"
                  @click="emit('select', { subjectId: subject.id, chapterId: chapter.id, unassignedUnit: true })"
                >
                  <span class="tree-label">未分单元</span>
                  <span class="tree-count tabular-nums">{{ unassignedCount(chapter) }}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>

      <nav class="management-shortcuts" aria-label="题库管理工具">
        <button
          type="button"
          :class="{ 'is-active': route.path === '/tags' }"
          :aria-current="route.path === '/tags' ? 'page' : undefined"
          @click="router.push('/tags')"
        >
          <span class="management-shortcuts__icon"><el-icon><PriceTag /></el-icon></span>
          <span>标签管理</span>
        </button>
        <button
          type="button"
          :class="{ 'is-active': route.path === '/question-types' }"
          :aria-current="route.path === '/question-types' ? 'page' : undefined"
          @click="router.push('/question-types')"
        >
          <span class="management-shortcuts__icon"><el-icon><Tickets /></el-icon></span>
          <span>题型管理</span>
        </button>
        <button
          type="button"
          :class="{ 'is-active': route.path === '/duplicate-check' }"
          :aria-current="route.path === '/duplicate-check' ? 'page' : undefined"
          @click="openDuplicateCheck"
        >
          <span class="management-shortcuts__icon"><el-icon><CopyDocument /></el-icon></span>
          <span>重复检查</span>
        </button>
        <button
          type="button"
          :class="{ 'is-active': route.path === '/recycle-bin' }"
          :aria-current="route.path === '/recycle-bin' ? 'page' : undefined"
          @click="router.push('/recycle-bin')"
        >
          <span class="management-shortcuts__icon"><el-icon><Delete /></el-icon></span>
          <span>回收站</span>
        </button>
        <button type="button" class="management-shortcuts__export" @click="router.push('/settings/general')">
          <span class="management-shortcuts__icon"><el-icon><Download /></el-icon></span>
          <span>题库导出</span>
        </button>
      </nav>
    </template>

    <AppContextMenu
      v-model="contextMenuOpen"
      :x="contextMenuX"
      :y="contextMenuY"
      :items="contextMenuItems"
      @select="handleContextMenu"
    />
  </aside>
</template>

<style scoped>
.subject-tree {
  padding-bottom: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.subject-tree.is-collapsed {
  width: 44px;
  flex: 0 0 44px;
}

.subject-tree__collapsed {
  height: 100%;
  padding: 12px 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 14px;
}

.collapsed-title {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 600;
  writing-mode: vertical-rl;
  letter-spacing: 0.14em;
}

.subject-tree__heading {
  flex: 0 0 50px;
  height: 50px;
  padding: 0 12px 0 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.subject-tree__heading-actions {
  display: flex;
  align-items: center;
  gap: 2px;
}

.sidebar-icon-btn {
  width: 28px;
  height: 28px;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: var(--tk-radius-xs);
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: 15px;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.sidebar-icon-btn:hover,
.sidebar-icon-btn.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
}

.subject-tree__search {
  flex: 0 0 auto;
  padding: 0 12px 8px;
}

.subject-tree__tools {
  flex: 0 0 auto;
  padding: 2px 16px 8px;
  display: flex;
  align-items: center;
  gap: 8px;
  color: var(--tk-ink-subtle);
  font-size: var(--tk-text-xs);
}

.subject-tree__tools button {
  padding: 2px 4px;
  border: 0;
  border-radius: 4px;
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: inherit;
}

.subject-tree__tools button:hover {
  background: var(--tk-bg-hover);
  color: var(--tk-brand-600);
}

.subject-tree__tree {
  min-height: 0;
  flex: 1;
  overflow: auto;
  padding: 0 8px 10px;
}

.tree-row {
  position: relative;
  width: 100%;
  min-height: 34px;
  margin: 1px 0;
  padding: 0 8px;
  display: flex;
  align-items: center;
  gap: 4px;
  border: 0;
  border-radius: var(--tk-radius-sm);
  background: transparent;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
  text-align: left;
  transition:
    background-color var(--tk-dur-fast) var(--tk-ease-out),
    color var(--tk-dur-fast) var(--tk-ease-out);
}

.tree-row:hover {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.tree-row.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
  font-weight: 600;
}

.tree-row--root {
  justify-content: space-between;
  padding: 0 10px;
  margin-bottom: 4px;
}

.tree-row--subject {
  padding-left: 4px;
  font-weight: 500;
}

.tree-children {
  margin-left: 14px;
  padding-left: 8px;
  border-left: 1px solid var(--tk-border-subtle);
}

.tree-row--chapter {
  padding-left: 4px;
}

.tree-units {
  margin-left: 14px;
  padding-left: 8px;
  border-left: 1px solid var(--tk-border-subtle);
}

.tree-row--unit {
  padding-left: 10px;
}

.tree-row--muted {
  color: var(--tk-ink-muted);
}

.tree-toggle {
  width: 22px;
  height: 26px;
  flex: 0 0 22px;
  padding: 0;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--tk-ink-subtle);
  font-size: 12px;
}

.tree-toggle:hover {
  background: var(--tk-border-subtle);
  color: var(--tk-ink-primary);
}

.tree-label {
  min-width: 0;
  flex: 1;
  overflow: hidden;
  border: 0;
  background: transparent;
  color: inherit;
  font-size: inherit;
  font-weight: inherit;
  text-align: left;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.tree-row__quick {
  display: none;
  align-items: center;
  gap: 2px;
  flex-shrink: 0;
}

.tree-row:hover .tree-row__quick,
.tree-row:focus-within .tree-row__quick {
  display: flex;
}

.tree-quick-btn {
  width: 22px;
  height: 22px;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: 5px;
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: 12px;
}

.tree-quick-btn:hover {
  background: var(--tk-bg-surface);
  color: var(--tk-brand-600);
}

.tree-count {
  padding: 1px 6px;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 500;
  flex-shrink: 0;
}

.tree-row.is-active .tree-count {
  background: var(--tk-brand-100);
  color: var(--tk-brand-700);
}

/* 清晰舒适的 2 列题库工具区（取代 10px 挤压 4 宫格） */
.management-shortcuts {
  margin: 8px 10px 10px;
  padding: 8px;
  flex: 0 0 auto;
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 4px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: 10px;
  background: var(--tk-bg-surface);
}

.management-shortcuts button {
  min-width: 0;
  min-height: 34px;
  padding: 5px 8px;
  display: flex;
  align-items: center;
  gap: 7px;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  font-weight: 500;
  text-align: left;
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.management-shortcuts button.management-shortcuts__export {
  grid-column: 1 / -1;
  border-top: 1px solid var(--tk-border-subtle);
  border-radius: 0 0 7px 7px;
  margin-top: 2px;
  padding-top: 7px;
}

.management-shortcuts button:hover,
.management-shortcuts button.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
}

.management-shortcuts button.is-active {
  font-weight: 600;
}

.management-shortcuts__icon {
  width: 22px;
  height: 22px;
  flex: 0 0 22px;
  display: grid;
  place-items: center;
  border-radius: 6px;
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-muted);
  font-size: 13px;
}

.management-shortcuts button:hover .management-shortcuts__icon,
.management-shortcuts button.is-active .management-shortcuts__icon {
  background: var(--tk-brand-100);
  color: var(--tk-brand-600);
}
</style>

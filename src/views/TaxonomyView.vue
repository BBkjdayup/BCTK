<script setup lang="ts">
import UnitManager from '../components/UnitManager.vue'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { ElMessage } from 'element-plus'
import { Delete, EditPen, MoreFilled, Plus } from '@element-plus/icons-vue'
import Sortable from 'sortablejs'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { useTaxonomyActions } from '../composables/useTaxonomyActions'
import { useAppStore } from '../stores/app'
import { errorMessage } from '../services/errors'
import type { Chapter, Subject } from '../types/domain'
import { buildTaxonomyOrderItems } from '../utils/taxonomyOrder'

const appStore = useAppStore()
const lifecycle = useLifecycleGuard()
const {
  promptCreateSubject,
  promptRenameSubject,
  confirmDeleteSubject,
  promptCreateChapter,
  promptRenameChapter,
  confirmDeleteChapter,
} = useTaxonomyActions({ lifecycle })
const selectedSubjectId = ref<string>()
const selectedChapterId = ref<string>()
const selectedChapter = computed(() => orderedChapters.value.find((chapter) => chapter.id === selectedChapterId.value))
const subjectListRoot = ref<HTMLElement>()
const chapterListRoot = ref<HTMLElement>()
const reordering = ref(false)
let subjectSortable: Sortable | null = null
let chapterSortable: Sortable | null = null

const orderedSubjects = computed<Subject[]>(() =>
  [...appStore.subjects].sort((left: Subject, right: Subject) => left.sortOrder - right.sortOrder),
)
const selectedSubject = computed<Subject | undefined>(() =>
  appStore.subjects.find((subject: Subject) => subject.id === selectedSubjectId.value),
)
const orderedChapters = computed<Chapter[]>(() =>
  [...(selectedSubject.value?.chapters ?? [])].sort(
    (left: Chapter, right: Chapter) => left.sortOrder - right.sortOrder,
  ),
)

watch(
  () => orderedSubjects.value.map((subject: Subject) => subject.id).join(','),
  () => {
    if (!selectedSubject.value) selectedSubjectId.value = orderedSubjects.value[0]?.id
  },
  { immediate: true },
)

watch(orderedChapters, (chapters) => {
  if (!chapters.some((chapter) => chapter.id === selectedChapterId.value)) selectedChapterId.value = chapters[0]?.id
}, { immediate: true })

async function addSubject() {
  const createdId = await promptCreateSubject()
  if (createdId) selectedSubjectId.value = createdId
}

async function editSubject(subject: Subject) {
  await promptRenameSubject(subject, '编辑学科')
}

async function deleteSubject(subject: Subject) {
  await confirmDeleteSubject(subject, { alertWhenBlocked: true })
}

async function addChapter() {
  const subject = selectedSubject.value
  if (!subject) {
    ElMessage.warning('请先新增或选择一个学科')
    return
  }
  await promptCreateChapter(subject)
}

async function editChapter(chapter: Chapter) {
  const subject = selectedSubject.value
  if (!subject) return
  await promptRenameChapter(subject, chapter, '编辑章节')
}

async function deleteChapter(chapter: Chapter) {
  if (!selectedSubject.value) return
  await confirmDeleteChapter(chapter, { alertWhenBlocked: true })
}

function destroyTaxonomySortables() {
  subjectSortable?.destroy()
  chapterSortable?.destroy()
  subjectSortable = null
  chapterSortable = null
}

function setSortablesDisabled(disabled: boolean) {
  subjectSortable?.option('disabled', disabled)
  chapterSortable?.option('disabled', disabled)
}

function orderedElementIds(container: HTMLElement, attribute: 'subjectId' | 'chapterId') {
  return [...container.children]
    .map((element) => (element as HTMLElement).dataset[attribute])
    .filter((id): id is string => Boolean(id))
}

async function saveDraggedSubjectOrder(orderedIds: string[]) {
  const originalIds = orderedSubjects.value.map((subject) => subject.id)
  const items = buildTaxonomyOrderItems(orderedIds, originalIds)
  if (!items) {
    subjectSortable?.sort(originalIds)
    ElMessage.warning('学科列表已发生变化，请刷新后重新排序')
    return
  }

  reordering.value = true
  setSortablesDisabled(true)
  try {
    await appStore.saveSubjectOrder(items)
    if (lifecycle.isActive()) ElMessage.success('学科顺序已保存')
  } catch (reason) {
    if (lifecycle.isActive()) subjectSortable?.sort(originalIds)
    await appStore.refreshTaxonomy()
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '保存学科排序失败'))
  } finally {
    reordering.value = false
    setSortablesDisabled(false)
  }
}

async function saveDraggedChapterOrder(orderedIds: string[]) {
  const subject = selectedSubject.value
  if (!subject) return
  const originalIds = orderedChapters.value.map((chapter) => chapter.id)
  const items = buildTaxonomyOrderItems(orderedIds, originalIds)
  if (!items) {
    chapterSortable?.sort(originalIds)
    ElMessage.warning('章节列表已发生变化，请刷新后重新排序')
    return
  }

  reordering.value = true
  setSortablesDisabled(true)
  try {
    await appStore.saveChapterOrder(subject.id, items)
    if (lifecycle.isActive()) ElMessage.success('章节顺序已保存')
  } catch (reason) {
    if (lifecycle.isActive()) chapterSortable?.sort(originalIds)
    await appStore.refreshTaxonomy()
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '保存章节排序失败'))
  } finally {
    reordering.value = false
    setSortablesDisabled(false)
  }
}

async function initializeTaxonomySortables() {
  await nextTick()
  if (!lifecycle.isActive()) return
  destroyTaxonomySortables()

  if (subjectListRoot.value && orderedSubjects.value.length > 1) {
    const container = subjectListRoot.value
    subjectSortable = new Sortable(container, {
      dataIdAttr: 'data-subject-id',
      animation: 180,
      draggable: '.subject-row',
      handle: '.drag-handle',
      forceFallback: true,
      fallbackOnBody: true,
      fallbackTolerance: 4,
      chosenClass: 'is-drag-chosen',
      ghostClass: 'is-drag-ghost',
      dragClass: 'is-dragging',
      disabled: reordering.value,
      onEnd: (event) => {
        if (event.oldIndex === event.newIndex) return
        void saveDraggedSubjectOrder(orderedElementIds(container, 'subjectId'))
      },
    })
  }

  if (chapterListRoot.value && orderedChapters.value.length > 1) {
    const container = chapterListRoot.value
    chapterSortable = new Sortable(container, {
      dataIdAttr: 'data-chapter-id',
      animation: 180,
      draggable: '.chapter-row',
      handle: '.chapter-drag',
      forceFallback: true,
      fallbackOnBody: true,
      fallbackTolerance: 4,
      chosenClass: 'is-drag-chosen',
      ghostClass: 'is-drag-ghost',
      dragClass: 'is-dragging',
      disabled: reordering.value,
      onEnd: (event) => {
        if (event.oldIndex === event.newIndex) return
        void saveDraggedChapterOrder(orderedElementIds(container, 'chapterId'))
      },
    })
  }
}

onMounted(() => void initializeTaxonomySortables())
onBeforeUnmount(() => {
  destroyTaxonomySortables()
})

watch(
  () => [
    orderedSubjects.value.map((subject) => subject.id).join(','),
    selectedSubjectId.value ?? '',
    orderedChapters.value.map((chapter) => chapter.id).join(','),
  ].join('|'),
  () => void initializeTaxonomySortables(),
  { flush: 'post' },
)

function handleSubjectCommand(command: string | number | object, subject: Subject) {
  if (command === 'edit') void editSubject(subject)
  if (command === 'delete') void deleteSubject(subject)
}

</script>

<template>
  <section class="page-main taxonomy-page">
      <div class="taxonomy-grid">
        <section class="surface subject-panel">
          <header class="panel-heading">
            <div>
              <h2>学科</h2>
              <span>{{ orderedSubjects.length }} 个</span>
            </div>
            <div class="panel-heading__actions">
              <span v-if="reordering" class="sort-status">正在保存排序…</span>
              <el-button circle plain :icon="Plus" aria-label="新增学科" @click="addSubject" />
            </div>
          </header>

          <div v-if="orderedSubjects.length" ref="subjectListRoot" class="subject-list">
            <button
              v-for="subject in orderedSubjects"
              :key="subject.id"
              type="button"
              class="subject-row"
              :data-subject-id="subject.id"
              :disabled="reordering"
              :class="{ 'is-active': subject.id === selectedSubjectId }"
              @click="selectedSubjectId = subject.id"
            >
              <span
                class="drag-handle"
                aria-label="拖动调整学科顺序"
                title="拖动排序"
              >⠿</span>
              <strong>{{ subject.name }}</strong>
              <span class="subject-count">{{ subject.questionCount }} 题</span>
              <el-dropdown trigger="click" @command="handleSubjectCommand($event, subject)">
                <span class="more-button" title="更多操作" @click.stop>
                  <el-icon><MoreFilled /></el-icon>
                </span>
                <template #dropdown>
                  <el-dropdown-menu>
                    <el-dropdown-item command="edit" :icon="EditPen">编辑学科</el-dropdown-item>
                    <el-dropdown-item command="delete" :icon="Delete" divided>删除学科</el-dropdown-item>
                  </el-dropdown-menu>
                </template>
              </el-dropdown>
            </button>
          </div>
          <div v-else class="panel-empty">
            <div class="panel-empty__icon">学</div>
            <strong>还没有学科</strong>
            <span>先建立第一个学科，再为它添加章节。</span>
            <el-button type="primary" size="small" :icon="Plus" @click="addSubject">新增学科</el-button>
          </div>
        </section>

        <section class="surface chapter-panel">
          <template v-if="selectedSubject">
            <header class="chapter-heading">
              <div>
                <h2>章节</h2>
                <span>{{ orderedChapters.length }} 个章节 · {{ selectedSubject.questionCount }} 道题</span>
              </div>
              <div class="chapter-heading__actions">
                <el-button type="primary" :icon="Plus" @click="addChapter">新增章节</el-button>
              </div>
            </header>

            <div v-if="orderedChapters.length" ref="chapterListRoot" class="chapter-table">
              <div class="chapter-table__head">
                <span title="拖动排序">序</span>
                <span>章节名称</span>
                <span>题数</span>
                <span>操作</span>
              </div>
              <div
                v-for="chapter in orderedChapters"
                :key="chapter.id"
                class="chapter-row"
                :class="{ 'is-active': chapter.id === selectedChapterId }"
                @click="selectedChapterId = chapter.id"
                :data-chapter-id="chapter.id"
              >
                <span
                  class="drag-handle chapter-drag"
                  aria-label="拖动调整章节顺序"
                  title="拖动排序"
                >⠿</span>
                <strong :title="chapter.name">{{ chapter.name }}</strong>
                <span>{{ chapter.questionCount }} 题</span>
                <span class="row-actions">
                  <el-button link type="primary" @click.stop="editChapter(chapter)">编辑</el-button>
                  <el-button link type="danger" @click.stop="deleteChapter(chapter)">删除</el-button>
                </span>
              </div>
            </div>
            <div v-else class="chapter-empty">
              <div class="chapter-empty__icon">章</div>
              <strong>“{{ selectedSubject.name }}”还没有章节</strong>
              <span>章节用于进一步归类题目，之后也可以拖动调整顺序。</span>
              <el-button type="primary" size="small" :icon="Plus" @click="addChapter">新增章节</el-button>
            </div>

            <div class="warning-banner chapter-warning">
              删除章节前，系统会检查关联题目并说明影响范围；有题目的章节不能直接删除。
            </div>
          </template>
          <div v-else class="chapter-empty chapter-empty--full">
            <div class="chapter-empty__icon">章</div>
            <strong>请先选择一个学科</strong>
            <span>新增学科后，可以在这里继续维护章节。</span>
          </div>
        </section>
        <UnitManager :chapter="selectedChapter" />
      </div>
  </section>
</template>

<style scoped>
.taxonomy-page {
  display: flex;
  flex-direction: column;
}

.sort-status {
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
}

.panel-heading__actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.taxonomy-grid {
  min-height: 430px;
  flex: 1;
  display: grid;
  grid-template-columns: minmax(170px, .7fr) minmax(250px, 1fr) minmax(270px, 1.1fr);
  gap: 14px;
}

.subject-panel,
.chapter-panel {
  min-height: 0;
  overflow: hidden;
}

.subject-panel {
  display: flex;
  flex-direction: column;
}

.panel-heading,
.chapter-heading {
  min-height: 58px;
  padding: 12px 14px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  border-bottom: 1px solid var(--border);
}

.panel-heading > div,
.chapter-heading > div:first-child {
  min-width: 0;
  display: flex;
  align-items: baseline;
  gap: 8px;
}

.panel-heading h2,
.chapter-heading h2 {
  margin: 0;
  color: var(--tk-ink-primary);
  font-size: 15px;
}

.panel-heading span,
.chapter-heading span {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.subject-list {
  padding: 8px;
  overflow: auto;
}

.subject-row {
  width: 100%;
  min-height: 46px;
  padding: 0 9px;
  display: grid;
  grid-template-columns: 18px minmax(0, 1fr) auto 26px;
  align-items: center;
  gap: 6px;
  border: 0;
  border-radius: var(--tk-radius-sm);
  background: transparent;
  color: var(--tk-ink-secondary);
  text-align: left;
}

.subject-row:hover {
  background: var(--tk-bg-hover);
}

.subject-row.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
}

.subject-row strong {
  overflow: hidden;
  font-size: var(--tk-text-sm);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.subject-count {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  white-space: nowrap;
}

.drag-handle {
  color: var(--tk-ink-subtle);
  cursor: grab;
  font-size: 16px;
  line-height: 1;
  touch-action: none;
  user-select: none;
}

.drag-handle:active {
  cursor: grabbing;
}

.more-button {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border-radius: var(--tk-radius-xs);
  color: var(--tk-ink-muted);
}

.more-button:hover {
  background: var(--tk-bg-surface);
  color: var(--tk-brand-600);
}

.panel-empty,
.chapter-empty {
  min-height: 260px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 28px;
  color: var(--tk-ink-secondary);
  text-align: center;
}

.panel-empty span,
.chapter-empty span {
  max-width: 320px;
  margin-bottom: 4px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.65;
}

.panel-empty__icon,
.chapter-empty__icon {
  width: 44px;
  height: 44px;
  display: grid;
  place-items: center;
  border-radius: 12px;
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-weight: 700;
}

.chapter-panel {
  display: flex;
  flex-direction: column;
}

.chapter-heading__actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.chapter-table {
  overflow: auto;
}

.chapter-table__head,
.chapter-row {
  min-width: 0;
  display: grid;
  grid-template-columns: 52px minmax(220px, 1.6fr) 105px 135px 110px;
  align-items: center;
}

.chapter-table__head {
  min-height: 44px;
  padding: 0 14px;
  border-bottom: 1px solid var(--tk-border-base);
  background: var(--tk-bg-sidebar);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 600;
}

.chapter-row {
  min-height: 58px;
  padding: 0 14px;
  border-bottom: 1px solid var(--tk-border-subtle);
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-sm);
}

.chapter-row:hover {
  background: var(--tk-bg-hover);
}

.subject-row.is-drag-chosen,
.chapter-row.is-drag-chosen {
  background: var(--tk-bg-selected);
  box-shadow: inset 0 0 0 1px var(--tk-brand-300);
}

.subject-row.is-drag-ghost,
.chapter-row.is-drag-ghost {
  opacity: 0.35;
}

.subject-row.is-dragging,
.chapter-row.is-dragging,
.subject-row.sortable-fallback,
.chapter-row.sortable-fallback {
  background: var(--tk-bg-surface);
  box-shadow: var(--tk-shadow-md);
}

.chapter-row strong {
  overflow: hidden;
  color: var(--tk-ink-primary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.chapter-drag {
  width: fit-content;
}

.row-actions {
  display: flex;
  align-items: center;
  gap: 2px;
}

.chapter-empty {
  flex: 1;
}

.chapter-empty--full {
  min-height: 100%;
}

.chapter-warning {
  margin: 18px 14px;
}

@media (max-width: 1280px) {
  .taxonomy-grid {
    grid-template-columns: minmax(150px, 0.7fr) minmax(200px, 1fr) minmax(210px, 1.05fr);
    gap: 10px;
  }
}

@media (max-width: 1040px) {
  .taxonomy-grid {
    grid-template-columns: minmax(140px, 0.65fr) minmax(0, 1fr) minmax(0, 1fr);
    gap: 8px;
  }
}
</style>

<style scoped>
.chapter-heading { min-height: 75px; padding: 12px; gap: 8px; }
.chapter-heading > div:first-child { display: grid; gap: 5px; }
.chapter-table__head, .chapter-row { grid-template-columns: 18px minmax(0, 1fr) 44px 68px; gap: 5px; padding: 12px 10px; }
.chapter-row { cursor: pointer; }
.chapter-row.is-active { background: var(--tk-bg-selected); color: var(--tk-brand-600); }
.row-actions .el-button + .el-button { margin-left: 6px; }
.subject-row { padding: 10px 7px; gap: 5px; }
.chapter-warning { margin: 12px; }
</style>

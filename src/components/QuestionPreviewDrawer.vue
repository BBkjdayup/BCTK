<script setup lang="ts">
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import { type Question } from '../types/domain'
import { useAppStore } from '../stores/app'
import { questionTypeLabel } from '../utils/questionTypes'
import { questionTypeBadgeClass } from '../utils/questionTypeTone'
import RichContentView from './RichContentView.vue'

const props = withDefaults(defineProps<{
  modelValue: boolean
  question: Question | null
  showAddToPaper?: boolean
}>(), {
  showAddToPaper: true,
})

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
  addToPaper: [question: Question]
}>()

const router = useRouter()
const appStore = useAppStore()
const optionLetters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'
const title = computed(() => props.question ? questionTypeLabel(props.question.type, appStore.questionTypes) : '题目预览')
</script>

<template>
  <el-drawer
    :model-value="modelValue"
    :title="title"
    size="480px"
    destroy-on-close
    @update:model-value="emit('update:modelValue', $event)"
  >
    <template v-if="question">
      <div class="preview-meta">
        <span :class="questionTypeBadgeClass(question.type, appStore.questionTypes)">{{ questionTypeLabel(question.type, appStore.questionTypes) }}</span>
        <el-tag v-for="tag in question.tags" :key="tag.id" size="small" type="info" effect="plain">{{ tag.name }}</el-tag>
      </div>
      <section class="preview-section">
        <h3>题干</h3>
        <RichContentView class="rich-display" :content="question.stem" />
        <div v-if="question.options.length" class="preview-options">
          <div v-for="(option, index) in question.options" :key="option.id" class="preview-option">
            <span>{{ optionLetters[index] }}</span>
            <RichContentView :content="option.content" />
          </div>
        </div>
      </section>
      <section class="preview-section preview-section--answer">
        <h3>答案</h3>
        <RichContentView class="rich-display" :content="question.answer" />
      </section>
      <section class="preview-section preview-section--explanation">
        <h3>解析</h3>
        <RichContentView class="rich-display" :content="question.explanation" />
      </section>
      <div class="preview-path">{{ question.subjectName }} · {{ question.chapterName }} · {{ question.unitName || '未分单元' }}</div>
    </template>
    <template #footer>
      <div class="drawer-footer">
        <el-button @click="emit('update:modelValue', false)">关闭</el-button>
        <el-button v-if="question" @click="router.push(`/questions/${question.id}/edit`)">编辑题目</el-button>
        <el-button v-if="question" @click="router.push({ path: '/questions/new', query: { copy: question.id } })">复制题目</el-button>
        <el-button v-if="question && showAddToPaper" type="primary" @click="emit('addToPaper', question)">加入当前试卷</el-button>
      </div>
    </template>
  </el-drawer>
</template>

<style scoped>
.preview-meta {
  margin-bottom: 16px;
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
}

.preview-section {
  margin-bottom: 14px;
  padding: 16px;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-surface);
}

.preview-section h3 {
  margin: 0 0 10px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 700;
  letter-spacing: 0.04em;
}

.preview-section--answer {
  border-color: var(--tk-success-border);
  border-left: 3px solid var(--tk-success);
  background: var(--tk-success-soft);
}

.preview-section--answer h3 {
  color: var(--tk-success);
}

.preview-section--explanation {
  border-color: var(--tk-brand-200);
  border-left: 3px solid var(--tk-brand-600);
  background: var(--tk-brand-50);
}

.preview-section--explanation h3 {
  color: var(--tk-brand-600);
}

.rich-display {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
  line-height: 1.75;
}

.rich-display :deep(p) {
  margin: 0;
}

.preview-options {
  margin-top: 12px;
  display: grid;
  gap: 8px;
}

.preview-option {
  padding: 9px 12px;
  display: flex;
  align-items: flex-start;
  gap: 10px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-sidebar);
}

.preview-option > span {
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
}

.preview-option :deep(p) {
  margin: 1px 0 0;
}

.preview-path {
  padding: 10px 14px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.drawer-footer {
  width: 100%;
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 8px;
}

.drawer-footer :deep(.el-button) {
  min-width: calc(50% - 4px);
  margin: 0;
}
</style>

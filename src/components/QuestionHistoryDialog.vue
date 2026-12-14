<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { Question, QuestionSummary, QuestionHistoryEntry } from '../types/domain'
import RichContentView from './RichContentView.vue'
const props=defineProps<{modelValue:boolean;question:QuestionSummary|null}>()
const emit=defineEmits<{'update:modelValue':[value:boolean];restored:[]}>()
const entries=ref<QuestionHistoryEntry[]>([]),selected=ref<Question|null>(null),selectedId=ref(''),busy=ref(false),error=ref('')
let revision=0
const app = useAppStore()
const missingTags = computed(() => (selected.value?.tags ?? []).filter(tag => !app.tags.some(current => current.id === tag.id)))
const classificationPath = computed(() => selected.value
  ? [selected.value.subjectName, selected.value.chapterName, selected.value.unitName || '未分单元'].join(' / ')
  : '')
const restorePath = computed(() => {
  const snapshot = selected.value
  if (!snapshot) return null
  const subject = app.subjects.find(item => item.id === snapshot.subjectId)
  const chapter = subject?.chapters.find(item => item.id === snapshot.chapterId)
  if (!subject || !chapter) return null
  const unit = chapter.units?.find(item => item.id === snapshot.unitId)
  if (snapshot.unitId && !unit) return null
  return [subject.name, chapter.name, unit?.name ?? '未分单元'].join(' / ')
})
onBeforeUnmount(()=>revision++)
watch(()=>[props.modelValue,props.question?.id],async()=>{
  const token=++revision;selected.value=null;selectedId.value='';entries.value=[];error.value='';busy.value=false
  if(!props.modelValue||!props.question)return
  busy.value=true
  try {
    const [list] = await Promise.all([backend.listQuestionHistory(props.question.id), app.refreshTaxonomy()])
    if (token === revision) entries.value = list
  } catch (reason) {
    if (token === revision) error.value = errorMessage(reason, '历史读取失败')
  } finally {
    if (token === revision) busy.value = false
  }
})
function onDialogModelUpdate(value: boolean) {
  if (busy.value) return
  emit('update:modelValue', value)
}
async function show(entry:QuestionHistoryEntry){if(busy.value)return;const token=++revision;busy.value=true;error.value='';try{const detail=await backend.getQuestionHistory(entry.id);if(token===revision){selected.value=detail;selectedId.value=entry.id}}catch(e){if(token===revision)error.value=errorMessage(e,'读取失败')}finally{if(token===revision)busy.value=false}}
async function restore(){
  if (!props.question || !selected.value || busy.value) return
  const token = revision, expected = props.question.contentVersion, id = selectedId.value
  busy.value = true
  error.value = ''
  try {
    if (!await app.refreshTaxonomy()) throw new Error('当前分类读取失败，请重试。')
    if (token !== revision) return
    const target = restorePath.value
    if (!target || missingTags.value.length) return
    try {
      await ElMessageBox.confirm(`恢复历史版本 ${selected.value.contentVersion} 的题干、答案、解析和标签，并将分类设为“${target}”？现有试卷保持原快照。`, '恢复题目', { confirmButtonText: '恢复为新版本' })
    } catch { return }
    if (token !== revision) return
    if (restorePath.value !== target) throw new Error('分类已变化，请重新确认恢复位置。')
    if (missingTags.value.length) return
    await backend.restoreQuestionHistory(id, expected)
    // 后端恢复已落库，无条件先通知外层刷新列表，避免弹窗关闭或切换漏发事件
    emit('restored')
    if (token !== revision) return
    emit('update:modelValue', false); ElMessage.success('历史内容已恢复为新版本')
  } catch (reason) {
    if (token === revision) error.value = errorMessage(reason, '恢复未执行')
  } finally {
    if (token === revision) busy.value = false
  }
}
</script>
<template>
  <el-dialog
    :model-value="modelValue"
    title="题目历史版本"
    width="900px"
    :close-on-click-modal="!busy"
    :close-on-press-escape="!busy"
    :show-close="!busy"
    @update:model-value="onDialogModelUpdate"
  >
    <p>保留最近 50 个已保存版本及其图片。历史从本功能启用后的首次编辑开始积累；永久删除题目时一并删除历史。</p>
    <el-alert v-if="error" :title="error" type="error" :closable="false" />
    <div v-loading="busy" class="history-layout">
      <aside>
        <button v-for="entry in entries" :key="entry.id" :class="{ active: entry.id === selectedId }" :disabled="busy" @click="show(entry)">
          版本 {{ entry.contentVersion }}<small>{{ new Date(entry.savedAt).toLocaleString() }}</small>
        </button>
        <el-empty v-if="!entries.length && !busy" description="尚无历史记录" :image-size="60" />
      </aside>
      <article v-if="selected">
        <div>历史分类　{{ classificationPath }}</div>
        <el-alert v-if="!restorePath" title="该版本的分类已删除，无法恢复到原位置。" type="warning" :closable="false" />
        <div v-else-if="restorePath !== classificationPath">当前恢复位置　{{ restorePath }}</div>
        <small v-if="selected.tags.length">{{ selected.tags.map(tag => tag.name).join('、') }}</small>
        <el-alert v-if="missingTags.length" :title="'历史标签已删除，无法完整恢复：' + missingTags.map(tag => tag.name).join('、')" type="warning" :closable="false" />
        <h4>题干</h4><RichContentView :content="selected.stem" />
        <div v-for="(option, index) in selected.options" :key="option.id">
          <b>{{ String.fromCharCode(65 + index) }}.</b><RichContentView :content="option.content" />
        </div>
        <h4>答案</h4><RichContentView :content="selected.answer" />
        <h4>解析</h4><RichContentView :content="selected.explanation" />
      </article>
      <el-empty v-else description="选择左侧版本查看内容" />
    </div>
    <template #footer>
      <el-button :disabled="busy" @click="emit('update:modelValue', false)">关闭</el-button>
      <el-button type="primary" :disabled="busy || !selected || !restorePath || missingTags.length > 0 || selected.contentVersion === question?.contentVersion" @click="restore">恢复为新版本</el-button>
    </template>
  </el-dialog>
</template>
<style scoped>.history-layout{display:grid;grid-template-columns:200px 1fr;gap:24px;min-height:300px}.history-layout aside,.history-layout article{max-height:55vh;overflow:auto}.history-layout button{display:block;width:100%;padding:12px;text-align:left;border:1px solid var(--tk-border-base);background:var(--tk-bg-surface);color:var(--tk-ink-primary);margin-bottom:8px;border-radius:var(--tk-radius-sm);cursor:pointer;transition:border-color var(--tk-dur-fast) ease,background-color var(--tk-dur-fast) ease}.history-layout button:hover{background:var(--tk-bg-hover)}.history-layout small{display:block;margin-top:6px;color:var(--tk-ink-muted)}.history-layout button.active{border-color:var(--tk-brand-500);background:var(--tk-bg-selected);color:var(--tk-brand-600)}.history-layout article{min-width:0}</style>

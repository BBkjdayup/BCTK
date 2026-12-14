import { computed, onBeforeUnmount, ref, watch, type Ref } from 'vue'
import { ElMessage } from 'element-plus'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import { usePaperStore } from '../stores/paper'
import { createQuestionFilters, useQuestionBankStore } from '../stores/questionBank'
import type { PaperItem, Question } from '../types/domain'
import { fetchAllMatchingQuestions } from '../utils/paperSelection'

export interface UsePaperReplacementOptions {
  paperStore: ReturnType<typeof usePaperStore>
  bankStore: ReturnType<typeof useQuestionBankStore>
  autoSubjectId: Ref<string>
  autoChapterIds: Ref<string[]>
}

/**
 * 管理组卷编排页的“替换题目”弹窗状态机、候选查询、分页与异步竞态守卫：
 * - 卸载或切换试卷会话时自动递增请求序号，丢弃迟到候选列表与提示消息；
 * - 同步沿用手动筛选或自动组卷的学科/章节范围，并严格限定同题型且排除已选试题。
 */
export function usePaperReplacement(options: UsePaperReplacementOptions) {
  const { paperStore, bankStore, autoSubjectId, autoChapterIds } = options
  const replacementDialogOpen = ref(false)
  const replacementTarget = ref<PaperItem | null>(null)
  const replacementCandidates = ref<Question[]>([])
  const replacementQuestionId = ref('')
  const replacementLoading = ref(false)
  const replacementError = ref('')
  const replacementPage = ref(1)
  const replacementPageSize = 10
  let replacementLoadSequence = 0

  const replacementPageItems = computed(() => {
    const start = (replacementPage.value - 1) * replacementPageSize
    return replacementCandidates.value.slice(start, start + replacementPageSize)
  })

  const replacementScopeText = computed(() => {
    if (paperStore.current.compositionMode !== 'automatic') {
      return '沿用手动选题页当前的关键字、学科、章节、单元、标签和使用情况筛选，并限定为同一题型。'
    }
    return paperStore.current.generationConfig
      ? '使用这份试卷已保存的自动组卷学科和章节范围，并始终限定为同一题型。'
      : '这是一份旧自动试卷，当时没有保存学科和章节范围；替换时会从全部题库中查找同一题型。'
  })

  function inAutomaticChapterScope(question: Question) {
    return !autoChapterIds.value.length || autoChapterIds.value.includes(question.chapterId)
  }

  function replacementReadFilters(target: PaperItem) {
    if (paperStore.current.compositionMode === 'automatic') {
      return createQuestionFilters({
        subjectId: autoSubjectId.value || undefined,
        chapterId: autoChapterIds.value.length === 1 ? autoChapterIds.value[0] : undefined,
        type: target.snapshot.type,
        deleted: false,
        pageSize: 100,
      })
    }
    return {
      ...bankStore.filters,
      tagIds: [...bankStore.filters.tagIds],
      type: target.snapshot.type,
      deleted: false,
      page: 1,
      pageSize: 100,
    }
  }

  async function openReplacement(target: PaperItem) {
    const requestSequence = ++replacementLoadSequence
    replacementTarget.value = target
    replacementCandidates.value = []
    replacementQuestionId.value = ''
    replacementPage.value = 1
    replacementError.value = ''
    replacementLoading.value = true
    replacementDialogOpen.value = true
    try {
      let candidates = await fetchAllMatchingQuestions(backend.listQuestions, replacementReadFilters(target))
      if (paperStore.current.compositionMode === 'automatic' && autoChapterIds.value.length) {
        candidates = candidates.filter(inAutomaticChapterScope)
      }
      const selectedIds = new Set(paperStore.current.items.map((item) => (
        item.sourceQuestionId ?? item.snapshot.id
      )))
      candidates = candidates.filter((question) => !selectedIds.has(question.id))
      if (requestSequence !== replacementLoadSequence) return
      replacementCandidates.value = candidates
      if (!candidates.length) ElMessage.info('当前筛选范围内没有可用于替换的新题。')
    } catch (reason) {
      if (requestSequence !== replacementLoadSequence) return
      replacementError.value = errorMessage(reason, '读取替换候选失败')
      ElMessage.error(replacementError.value)
    } finally {
      if (requestSequence === replacementLoadSequence) replacementLoading.value = false
    }
  }

  function confirmReplacement() {
    const target = replacementTarget.value
    const replacement = replacementCandidates.value.find((question) => question.id === replacementQuestionId.value)
    if (!target || !replacement) {
      ElMessage.warning('请先选择一道替换题目。')
      return
    }
    const result = paperStore.replaceItem(target.id, replacement)
    if (!result.replaced) {
      const messages = {
        target_not_found: '原题已不在当前试卷中，请重新打开替换窗口。',
        same_question: '新题不能与原题相同。',
        type_mismatch: '只能使用同一题型的题目进行替换。',
        duplicate_question: '这道题已经在当前试卷中，不能重复加入。',
      }
      ElMessage.warning(messages[result.reason])
      return
    }
    replacementDialogOpen.value = false
    ElMessage.success('题目已替换，原位置和题目级设置保持不变。')
  }

  function resetReplacementDialog() {
    replacementLoadSequence += 1
    replacementTarget.value = null
    replacementCandidates.value = []
    replacementQuestionId.value = ''
    replacementError.value = ''
    replacementLoading.value = false
    replacementPage.value = 1
  }

  // 切换试卷会话时立即失效在途换题请求并复位弹窗状态
  watch(
    () => paperStore.sessionSequence,
    () => {
      replacementDialogOpen.value = false
      resetReplacementDialog()
    },
    { flush: 'sync' },
  )

  // 组件卸载时递增序号，阻止迟到响应写回状态或弹出提示
  onBeforeUnmount(() => {
    replacementLoadSequence += 1
  })

  return {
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
  }
}

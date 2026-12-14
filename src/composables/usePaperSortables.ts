import { nextTick, onBeforeUnmount, onMounted, watch, type ComputedRef, type Ref } from 'vue'
import Sortable from 'sortablejs'
import type { PaperItem, QuestionType } from '../types/domain'

export type PaperBuilderMode = 'manual' | 'edit' | 'preview'

export interface UsePaperSortablesOptions {
  /** 当前组卷视图所处步骤模式 */
  mode: Ref<PaperBuilderMode>
  /** 手动选题页右侧已选列表容器 */
  selectedListRoot: Ref<HTMLElement | null>
  /** 试卷编排页题型分组根容器 */
  paperItemsRoot: Ref<HTMLElement | null>
  /** 按题型分组后的试题列表 */
  groupedItems: ComputedRef<Array<{ type: QuestionType; items: PaperItem[] }>>
  /** 拖拽结束后提交同题型内的新顺序 */
  reorderItemsWithinType: (type: QuestionType, orderedIds: string[]) => void
}

/**
 * 统一管理组卷页两套 Sortable 拖拽排序实例（手动选题右侧清单 + 编排调序分组列表），
 * 在模式切换、题序变更与组件卸载时自动重建和清理实例，避免内存泄漏或悬空 DOM 引用。
 */
export function usePaperSortables(options: UsePaperSortablesOptions) {
  let paperSortables: Sortable[] = []

  function destroyPaperSortables() {
    paperSortables.forEach((sortable) => sortable.destroy())
    paperSortables = []
  }

  async function initializePaperSortables() {
    await nextTick()
    destroyPaperSortables()

    if (options.mode.value === 'manual' && options.selectedListRoot.value) {
      const container = options.selectedListRoot.value
      paperSortables.push(new Sortable(container, {
        animation: 180,
        draggable: '.selected-row',
        filter: '.selected-row .el-button, .selected-row .el-button *',
        preventOnFilter: false,
        delay: 400,
        delayOnTouchOnly: false,
        touchStartThreshold: 5,
        forceFallback: true,
        fallbackTolerance: 5,
        chosenClass: 'is-drag-chosen',
        ghostClass: 'is-drag-ghost',
        dragClass: 'is-dragging',
        onMove: (event) => {
          const draggedType = (event.dragged as HTMLElement).dataset.questionType
          const relatedType = (event.related as HTMLElement).dataset.questionType
          return Boolean(draggedType && draggedType === relatedType)
        },
        onEnd: (event) => {
          const type = (event.item as HTMLElement).dataset.questionType as QuestionType | undefined
          if (!type) return
          const orderedIds = [...container.querySelectorAll<HTMLElement>(
            `[data-question-type="${type}"][data-paper-item-id]`,
          )]
            .map((element) => element.dataset.paperItemId)
            .filter((id): id is string => Boolean(id))
          options.reorderItemsWithinType(type, orderedIds)
        },
      }))
    }

    if (options.mode.value !== 'edit' || !options.paperItemsRoot.value) return

    options.paperItemsRoot.value.querySelectorAll<HTMLElement>('.paper-sortable-list').forEach((container) => {
      const type = container.dataset.questionType as QuestionType | undefined
      if (!type) return
      paperSortables.push(new Sortable(container, {
        animation: 180,
        draggable: '.paper-item-row',
        filter: '.paper-item-actions, .paper-item-actions *',
        preventOnFilter: false,
        delay: 400,
        delayOnTouchOnly: false,
        touchStartThreshold: 5,
        forceFallback: true,
        fallbackTolerance: 5,
        chosenClass: 'is-drag-chosen',
        ghostClass: 'is-drag-ghost',
        dragClass: 'is-dragging',
        onEnd: () => {
          const orderedIds = [...container.querySelectorAll<HTMLElement>('[data-paper-item-id]')]
            .map((element) => element.dataset.paperItemId)
            .filter((id): id is string => Boolean(id))
          options.reorderItemsWithinType(type, orderedIds)
        },
      }))
    })
  }

  onMounted(() => {
    void initializePaperSortables()
  })

  onBeforeUnmount(() => {
    destroyPaperSortables()
  })

  watch(
    () => [
      options.mode.value,
      options.groupedItems.value.map((group) => `${group.type}:${group.items.map((item) => item.id).join(',')}`).join('|'),
    ],
    () => void initializePaperSortables(),
    { flush: 'post' },
  )

  return {
    destroyPaperSortables,
    initializePaperSortables,
  }
}

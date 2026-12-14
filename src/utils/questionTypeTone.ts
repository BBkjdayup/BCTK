import type { QuestionType, QuestionTypeDefinition } from '../types/domain'
import { questionTypeBehavior } from './questionTypes'

const FALLBACK_CHART_PALETTE = [
  'var(--tk-chart-1)',
  'var(--tk-chart-2)',
  'var(--tk-chart-3)',
  'var(--tk-chart-4)',
  'var(--tk-chart-5)',
  'var(--tk-chart-6)',
]

/** 将题型映射为统一的语义色徽章样式类 */
export function questionTypeBadgeClass(
  code: QuestionType,
  definitions?: readonly QuestionTypeDefinition[],
): string {
  if (code === 'true_false') return 'tk-type-badge tk-type-badge--judge'
  const behavior = questionTypeBehavior(code, definitions)
  if (behavior === 'single_choice') return 'tk-type-badge tk-type-badge--single'
  if (behavior === 'multiple_choice') return 'tk-type-badge tk-type-badge--multiple'
  if (behavior === 'fill_blank') return 'tk-type-badge tk-type-badge--fill'
  return 'tk-type-badge tk-type-badge--open'
}

/** 将题型映射为统一的统计图表主色（与双主题图表 Token 对齐） */
export function questionTypeChartColor(
  code: QuestionType,
  definitions?: readonly QuestionTypeDefinition[],
  fallbackIndex = 0,
): string {
  if (code === 'true_false') return 'var(--tk-chart-4)'
  const behavior = questionTypeBehavior(code, definitions)
  if (behavior === 'single_choice') return 'var(--tk-chart-1)'
  if (behavior === 'multiple_choice') return 'var(--tk-chart-2)'
  if (behavior === 'fill_blank') return 'var(--tk-chart-3)'
  if (code === 'short_answer') return 'var(--tk-chart-5)'
  const normalized = Number.isFinite(fallbackIndex)
    ? ((Math.trunc(fallbackIndex) % FALLBACK_CHART_PALETTE.length) + FALLBACK_CHART_PALETTE.length) % FALLBACK_CHART_PALETTE.length
    : 0
  return FALLBACK_CHART_PALETTE[normalized]
}

import { describe, expect, it } from 'vitest'
import type { QuestionTypeDefinition } from '../types/domain'
import { questionTypeBadgeClass, questionTypeChartColor } from './questionTypeTone'

function makeDefinition(
  code: string,
  behavior: QuestionTypeDefinition['behavior'],
): QuestionTypeDefinition {
  return {
    code,
    name: code,
    behavior,
    aliases: [],
    defaultOptions: [],
    isBuiltin: false,
    isEnabled: true,
    sortOrder: 100,
    questionCount: 0,
    paperItemCount: 0,
    createdAt: 0,
    updatedAt: 0,
  }
}

describe('questionTypeTone', () => {
  it('maps built-in question types to aligned badge classes and chart colors', () => {
    expect(questionTypeBadgeClass('single_choice')).toBe('tk-type-badge tk-type-badge--single')
    expect(questionTypeBadgeClass('multiple_choice')).toBe('tk-type-badge tk-type-badge--multiple')
    expect(questionTypeBadgeClass('fill_blank')).toBe('tk-type-badge tk-type-badge--fill')
    expect(questionTypeBadgeClass('true_false')).toBe('tk-type-badge tk-type-badge--judge')
    expect(questionTypeBadgeClass('short_answer')).toBe('tk-type-badge tk-type-badge--open')

    expect(questionTypeChartColor('single_choice')).toBe('var(--tk-chart-1)')
    expect(questionTypeChartColor('multiple_choice')).toBe('var(--tk-chart-2)')
    expect(questionTypeChartColor('fill_blank')).toBe('var(--tk-chart-3)')
    expect(questionTypeChartColor('true_false')).toBe('var(--tk-chart-4)')
    expect(questionTypeChartColor('short_answer')).toBe('var(--tk-chart-5)')
  })

  it('respects custom question type behaviors', () => {
    const definitions = [
      makeDefinition('custom_single', 'single_choice'),
      makeDefinition('custom_multi', 'multiple_choice'),
      makeDefinition('custom_blank', 'fill_blank'),
      makeDefinition('custom_essay', 'open_response'),
    ]

    expect(questionTypeBadgeClass('custom_single', definitions)).toBe('tk-type-badge tk-type-badge--single')
    expect(questionTypeChartColor('custom_single', definitions)).toBe('var(--tk-chart-1)')

    expect(questionTypeBadgeClass('custom_multi', definitions)).toBe('tk-type-badge tk-type-badge--multiple')
    expect(questionTypeChartColor('custom_multi', definitions)).toBe('var(--tk-chart-2)')

    expect(questionTypeBadgeClass('custom_blank', definitions)).toBe('tk-type-badge tk-type-badge--fill')
    expect(questionTypeChartColor('custom_blank', definitions)).toBe('var(--tk-chart-3)')

    expect(questionTypeBadgeClass('custom_essay', definitions)).toBe('tk-type-badge tk-type-badge--open')
    expect(questionTypeChartColor('custom_essay', definitions, 1)).toBe('var(--tk-chart-2)')
  })

  it('handles negative, large, and non-finite fallback indices safely', () => {
    const definitions = [makeDefinition('custom_essay', 'open_response')]

    expect(questionTypeChartColor('custom_essay', definitions, 0)).toBe('var(--tk-chart-1)')
    expect(questionTypeChartColor('custom_essay', definitions, 6)).toBe('var(--tk-chart-1)')
    expect(questionTypeChartColor('custom_essay', definitions, -1)).toBe('var(--tk-chart-6)')
    expect(questionTypeChartColor('custom_essay', definitions, -7)).toBe('var(--tk-chart-6)')
    expect(questionTypeChartColor('custom_essay', definitions, Number.NaN)).toBe('var(--tk-chart-1)')
    expect(questionTypeChartColor('custom_essay', definitions, Number.POSITIVE_INFINITY)).toBe('var(--tk-chart-1)')
  })
})

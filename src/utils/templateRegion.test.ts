import { describe, expect, it } from 'vitest'
import { suggestTemplateRegion } from './templateRegion'

describe('suggestTemplateRegion', () => {
  it('finds a sample-paper range and separate style roles', () => {
    const result = suggestTemplateRegion([
      { index: 0, text: '学校期末考试' },
      { index: 1, text: '一、选择题' },
      { index: 2, text: '1. 第一题' },
      { index: 3, text: 'A. 选项甲' },
      { index: 4, text: '参考答案：A' },
      { index: 5, text: '解析：示例' },
      { index: 6, text: '命题人：张老师' },
    ])

    expect(result).toEqual({
      startParagraphIndex: 1,
      endParagraphIndex: 5,
      styleSamples: {
        sectionHeadingParagraphIndex: 1,
        questionParagraphIndex: 2,
        optionParagraphIndex: 3,
        answerParagraphIndex: 4,
        explanationParagraphIndex: 5,
      },
    })
  })

  it('falls back to the first and last meaningful paragraphs', () => {
    const result = suggestTemplateRegion([
      { index: 0, text: '' },
      { index: 1, text: '材料内容' },
      { index: 2, text: '请作答' },
    ])
    expect(result.startParagraphIndex).toBe(1)
    expect(result.endParagraphIndex).toBe(2)
    expect(result.styleSamples.questionParagraphIndex).toBe(1)
  })

  it('returns an empty selection for an empty document', () => {
    expect(suggestTemplateRegion([{ index: 0, text: '   ' }])).toEqual({
      startParagraphIndex: null,
      endParagraphIndex: null,
      styleSamples: {},
    })
  })

  it('protects dual-anchor templates without sample questions by recommending after_paragraph or document_end (R-05)', () => {
    const headerOnly = suggestTemplateRegion(
      [
        { index: 0, text: '2026 学年期末考试' },
        { index: 1, text: '注意事项：请将答案填写在答题卡上。' },
        { index: 2, text: '   ' },
      ],
      { hasTitleAnchor: true, hasQuestionsAnchor: true },
    )
    expect(headerOnly).toEqual({
      mode: 'after_paragraph',
      startParagraphIndex: 1,
      endParagraphIndex: null,
      styleSamples: {},
    })

    const blankDualAnchor = suggestTemplateRegion(
      [{ index: 0, text: '   ' }],
      { hasTitleAnchor: true, hasQuestionsAnchor: true },
    )
    expect(blankDualAnchor).toEqual({
      mode: 'document_end',
      startParagraphIndex: null,
      endParagraphIndex: null,
      styleSamples: {},
    })

    // 双锚点模板若仍包含明确样题，可继续识别 replace_range
    const dualAnchorWithSample = suggestTemplateRegion(
      [
        { index: 0, text: '学校测试卷' },
        { index: 1, text: '一、选择题' },
        { index: 2, text: '1. 下列选项正确的是' },
      ],
      { hasTitleAnchor: true, hasQuestionsAnchor: true },
    )
    expect(dualAnchorWithSample.mode).toBe('replace_range')
    expect(dualAnchorWithSample.startParagraphIndex).toBe(1)
    expect(dualAnchorWithSample.endParagraphIndex).toBe(2)

    // 未配置的普通自定义样卷保持原有 replace_range 推荐逻辑
    const unconfigured = suggestTemplateRegion(
      [
        { index: 0, text: '' },
        { index: 1, text: '材料内容' },
        { index: 2, text: '请作答' },
      ],
      { hasTitleAnchor: false, hasQuestionsAnchor: false },
    )
    expect(unconfigured).toEqual({
      mode: 'replace_range',
      startParagraphIndex: 1,
      endParagraphIndex: 2,
      styleSamples: {
        sectionHeadingParagraphIndex: undefined,
        questionParagraphIndex: 1,
        optionParagraphIndex: undefined,
        answerParagraphIndex: undefined,
        explanationParagraphIndex: undefined,
      },
    })
  })

  it('protects single-anchor templates (hasQuestionsAnchor: true, hasTitleAnchor: false) without sample questions from selecting header paragraphs (A-11)', () => {
    const singleAnchorHeaderOnly = suggestTemplateRegion(
      [
        { index: 0, text: '绝密 ★ 启用前' },
        { index: 1, text: '考生须知：本试卷满分 100 分，考试时间 90 分钟。' },
      ],
      { hasTitleAnchor: false, hasQuestionsAnchor: true },
    )
    expect(singleAnchorHeaderOnly).toEqual({
      mode: 'after_paragraph',
      startParagraphIndex: 1,
      endParagraphIndex: null,
      styleSamples: {},
    })

    const singleAnchorBlank = suggestTemplateRegion(
      [{ index: 0, text: '   ' }],
      { hasTitleAnchor: false, hasQuestionsAnchor: true },
    )
    expect(singleAnchorBlank).toEqual({
      mode: 'document_end',
      startParagraphIndex: null,
      endParagraphIndex: null,
      styleSamples: {},
    })

    // 若单锚点模板包含明确样题，仍正常推荐 replace_range
    const singleAnchorWithSample = suggestTemplateRegion(
      [
        { index: 0, text: '绝密 ★ 启用前' },
        { index: 1, text: '1. 下列关于函数的说法正确的是' },
      ],
      { hasTitleAnchor: false, hasQuestionsAnchor: true },
    )
    expect(singleAnchorWithSample.mode).toBe('replace_range')
    expect(singleAnchorWithSample.startParagraphIndex).toBe(1)
    expect(singleAnchorWithSample.endParagraphIndex).toBe(1)
  })
})

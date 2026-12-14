import type {
  TemplateConfigurationParagraph,
  TemplateRegionPlacementMode,
  TemplateStyleSamples,
} from '../types/domain'

export interface SuggestTemplateRegionOptions {
  /** 当前模板是否已包含标题替换锚点（ZT_TITLE） */
  hasTitleAnchor?: boolean
  /** 当前模板是否已包含题目替换锚点（ZT_QUESTIONS） */
  hasQuestionsAnchor?: boolean
}

export interface TemplateRegionSuggestion {
  /** 传入锚点状态时给出的推荐放置模式；未传入时省略以保持历史接口兼容 */
  mode?: TemplateRegionPlacementMode
  startParagraphIndex: number | null
  endParagraphIndex: number | null
  styleSamples: TemplateStyleSamples
}

const sectionHeadingPattern = /^\s*[一二三四五六七八九十百]+[、.．]\s*/
const questionPattern = /^\s*\d+\s*[.、．)）]\s*/
const optionPattern = /(?:^|\s)[A-HＡ-Ｈ]\s*[.、．)）]\s*/
const answerPattern = /^\s*(?:参考)?答案\s*[：:]?/
const explanationPattern = /^\s*(?:题目)?解析\s*[：:]?/
const trailingMetadataPattern = /^\s*(?:命题人|审核人|制卷人|出卷人|阅卷人)\s*[：:]/

/** 根据模板段落内容与已有锚点状态推荐题目区域范围和放置模式，避免已配置题目锚点模板误勾中卷头 */
export function suggestTemplateRegion(
  paragraphs: TemplateConfigurationParagraph[],
  options?: SuggestTemplateRegionOptions,
): TemplateRegionSuggestion {
  const nonEmpty = paragraphs.filter((paragraph) => paragraph.text.trim())
  const hasQuestionsAnchor = Boolean(options?.hasQuestionsAnchor)
  if (!nonEmpty.length) {
    return options
      ? {
          mode: hasQuestionsAnchor ? 'document_end' : 'replace_range',
          startParagraphIndex: null,
          endParagraphIndex: null,
          styleSamples: {},
        }
      : {
          startParagraphIndex: null,
          endParagraphIndex: null,
          styleSamples: {},
        }
  }

  const sectionHeading = nonEmpty.find((paragraph) => sectionHeadingPattern.test(paragraph.text))
  const question = nonEmpty.find((paragraph) => questionPattern.test(paragraph.text))
  const option = nonEmpty.find((paragraph) => optionPattern.test(paragraph.text))
  const answer = nonEmpty.find((paragraph) => answerPattern.test(paragraph.text))
  const explanation = nonEmpty.find((paragraph) => explanationPattern.test(paragraph.text))
  const hasExplicitSampleRange = Boolean(sectionHeading || question)

  // 只要已配置 ZT_QUESTIONS 题目锚点且未识别到明确样题范围（无论是否配置可选 ZT_TITLE），
  // 一律禁止默认以 replace_range 选中卷头，改为安全推荐 after_paragraph 指向最后一个非空段落。
  if (hasQuestionsAnchor && !hasExplicitSampleRange) {
    const lastNonEmpty = nonEmpty[nonEmpty.length - 1]!
    return {
      mode: 'after_paragraph',
      startParagraphIndex: lastNonEmpty.index,
      endParagraphIndex: null,
      styleSamples: {},
    }
  }

  const startCandidate = [sectionHeading, question]
    .filter((paragraph): paragraph is TemplateConfigurationParagraph => Boolean(paragraph))
    .sort((left, right) => left.index - right.index)[0] ?? nonEmpty[0]!
  const endCandidate = [...nonEmpty]
    .reverse()
    .find((paragraph) => !trailingMetadataPattern.test(paragraph.text))
    ?? nonEmpty[nonEmpty.length - 1]!

  const baseSuggestion: TemplateRegionSuggestion = {
    startParagraphIndex: startCandidate.index,
    endParagraphIndex: Math.max(startCandidate.index, endCandidate.index),
    styleSamples: {
      sectionHeadingParagraphIndex: sectionHeading?.index,
      questionParagraphIndex: question?.index ?? startCandidate.index,
      optionParagraphIndex: option?.index,
      answerParagraphIndex: answer?.index,
      explanationParagraphIndex: explanation?.index,
    },
  }
  return options
    ? {
        mode: 'replace_range',
        ...baseSuggestion,
      }
    : baseSuggestion
}

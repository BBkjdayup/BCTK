import type { QuestionOption, RichContent } from '../types/domain'
import { emptyRichContent, plainTextRichContent, richContentSearchText } from './richContent'

export function foldChoiceWidth(value: string) {
  return value.trim().replace(/[！-～]/gu, ch => String.fromCharCode(ch.charCodeAt(0) - 0xfee0))
}

export function judgmentValue(value: string) {
  const text = foldChoiceWidth(value)
  if (/^(正确|对|是|√|✓|true)$/iu.test(text)) return '正确'
  if (/^(错误|错|否|×|✕|false)$/iu.test(text)) return '错误'
  return undefined
}

export function hasStructuredChoiceContent(content: RichContent) {
  return Boolean(new DOMParser().parseFromString(content.html, 'text/html').querySelector('img, [data-latex], table, math, svg, object, sup, sub'))
    || /"type"\s*:\s*"(?:mathNode|image|table|superscript|subscript)"/u.test(JSON.stringify(content.document ?? {}))
}

export function plainJudgmentValue(content: RichContent) {
  const value = judgmentValue(content.plainText)
  return value && !hasStructuredChoiceContent(content) ? value : undefined
}

export function uniqueChoiceIndex(values: readonly (string | undefined)[], answer: string | undefined) {
  if (!answer) return -1
  const index = values.indexOf(answer)
  return index === values.lastIndexOf(answer) ? index : -1
}

export function plainChoiceText(content: RichContent) {
  return hasStructuredChoiceContent(content) ? undefined : richContentSearchText(content).trim()
}

export function wordLiteralIndex(value: string, optionTexts: () => readonly (string | undefined)[]) {
  const text = foldChoiceWidth(value)
  return text.length > 1 && /^[a-zA-Z]+(?:[\s/]+[a-zA-Z]+)*$/u.test(text)
    ? uniqueChoiceIndex(optionTexts(), value.trim()) : -1
}

// Match only ASCII and its fullwidth spelling. Mathematical ℂ, ℝ and other
// compatibility characters are meaningful option text, never letter keys.
export function choiceAnswerPositions(value: string, optionCount: number, singleOptions?: () => readonly (string | undefined)[]): number[] | undefined {
  const literal = singleOptions ? wordLiteralIndex(value, singleOptions) : -1
  if (literal >= 0) return [literal]
  const text = foldChoiceWidth(value)
  if (!/^[a-zA-Z]+(?:[\s、,;/]+[a-zA-Z]+)*$/u.test(text)) return undefined
  const groups = text.split(/[\s、,;/]+/u)
  const positions = [...groups.join('').toUpperCase()].map(ch => ch.charCodeAt(0) - 65)
  const explicit = groups.every(g => g.length === 1)
    || (groups.length > 1 && groups.every(g => /^[A-H]+$/u.test(g)))
    || (/[、,;/]/u.test(text) && (groups.some(g => g.length === 1) || groups.every(g => g === g.toUpperCase())))
  const compact = groups.length === 1 || groups.every(g => g === g.toUpperCase())
  return explicit || (compact && positions.every(i => i < optionCount)) ? positions : undefined
}

export function choiceAnswerFromPositions(positions: readonly number[]): string {
  return [...new Set(positions)].sort((a, b) => a - b)
    .map((position) => String.fromCharCode(65 + position)).join('、')
}

export function judgmentChoicePosition(answer: RichContent, options: readonly RichContent[]) {
  if (hasStructuredChoiceContent(answer)) return -1
  const text = richContentSearchText(answer).trim()
  const polarity = judgmentValue(text)
  if (polarity) return uniqueChoiceIndex(options.map(plainJudgmentValue), polarity)
  const values = options.map(plainChoiceText)
  const positions = choiceAnswerPositions(text, options.length, () => values)
  if (positions) return positions.length === 1 && positions[0]! < options.length ? positions[0]! : -1
  return uniqueChoiceIndex(values, text)
}

export function choiceKeyError(answer: RichContent, options: readonly RichContent[], single: boolean) {
  if (hasStructuredChoiceContent(answer)) return null
  const positions = choiceAnswerPositions(richContentSearchText(answer), options.length, single ? () => options.map(plainChoiceText) : undefined)
  if (!positions) return null
  if (positions.some(index => index >= options.length)) return '答案引用了不存在的选项，请对照原题修正。'
  if (new Set(positions).size !== positions.length) return '答案含有重复的选项，请对照原题修正。'
  return single && positions.length > 1 ? '单选题只能有一个正确选项，请修正答案或改为多选题。' : null
}

export function remapChoiceAnswer(
  before: readonly Pick<QuestionOption, 'id' | 'content'>[],
  after: readonly Pick<QuestionOption, 'id'>[],
  answer: RichContent,
  single = false,
): { answer: RichContent; reviewRequired: boolean } {
  const text = richContentSearchText(answer).trim()
  // A formula/image can look like a letter but is not an option label.
  if (hasStructuredChoiceContent(answer)) {
    return { answer, reviewRequired: true }
  }
  if (!text) return { answer, reviewRequired: false }
  const originalPositions = choiceAnswerPositions(text, before.length, single ? () => before.map(option => plainChoiceText(option.content)) : undefined)
  if (!originalPositions || new Set(originalPositions).size !== originalPositions.length) return { answer, reviewRequired: true }
  const positions = originalPositions.map((index) => {
    const option = before[index]
    return option ? after.findIndex((candidate) => candidate.id === option.id) : -1
  })
  if (positions.some((position) => position < 0)) {
    return { answer: emptyRichContent(), reviewRequired: true }
  }
  return {
    answer: plainTextRichContent(choiceAnswerFromPositions(positions)),
    reviewRequired: false,
  }
}

import type {
  DocxImageOccurrence,
  QuestionType,
  QuestionTypeBehavior,
  QuestionTypeDefinition,
} from '../types/domain'
import { matchQuestionTypeName, questionTypeBehavior } from './questionTypes'
import { choiceAnswerFromPositions, choiceAnswerPositions, foldChoiceWidth, judgmentValue, uniqueChoiceIndex, wordLiteralIndex } from './choiceAnswer'

export interface WordAnalysisLine {
  emphasisRanges?: [number, number, string?][]
  underlineRanges?: [number, number, string?][]
  markedExport?: boolean
  generatedEmpty?: boolean
  paragraphIndex: number
  text: string
  images: DocxImageOccurrence[]
  tables?: WordAnalysisTable[]
}

export interface WordAnalysisTableCell {
  gridColumn?: number
  colSpan?: number
  rowSpan?: number
  lines: WordAnalysisLine[]
}

export interface WordAnalysisTable {
  rows: WordAnalysisTableCell[][]
  widthPx?: number | null
  columnWidthsPx?: number[]
  rowMinHeightsPx?: Array<number | null>
}

export type WordQuestionSection =
  | 'choice'
  | 'fill_blank'
  | 'true_false'
  | 'short_answer'
  | 'case_analysis'
  | 'application'

export interface RecognizedWordQuestion {
  section: WordQuestionSection | null
  sourceNumber: number | null
  type: QuestionType
  stemLines: WordAnalysisLine[]
  options: WordAnalysisLine[][]
  answerLines: WordAnalysisLine[]
  explanationLines: WordAnalysisLine[]
  unknownTypeName?: string | null
  sourceOptionLabels?: string[]
  sourceAnswers?: string[]
  answerReviewRequired?: boolean
  suggestedBehavior?: QuestionTypeBehavior | null
}

interface SectionHeading {
  sectionId: string
  section: WordQuestionSection
  expectedCount: number | null
  explicitType: QuestionType | null
  unknownTypeName: string | null
}

interface NumberedLine {
  number: number
  remainder: string
  /** `remainder` 在原行文本中的起始字符索引 */
  remainderStart: number
}

interface RawQuestion {
  sectionId: string | null
  section: WordQuestionSection | null
  sourceNumber: number | null
  lines: WordAnalysisLine[]
  explicitType: QuestionType | null
  unknownTypeName: string | null
}

interface OptionMarker {
  label: string
  markerStart: number
  contentStart: number
}

interface PendingAnswer {
  section: string | null
  sourceNumber: number
  answerLines: WordAnalysisLine[]
  acceptingAnswer: boolean
  explicitAnswer?: boolean
  inExplanation?: boolean
}

type InlineQuestionField = 'answer' | 'explanation'

interface InlineQuestionFieldMarker {
  field: InlineQuestionField
  content: string
  prefix: string
  /** 字段正文 `content` 在传入字符串中的起始字符索引 */
  contentStart: number
}

const answerHeadingPattern = /^\s*(?:参考答案(?:与|及)评分要点|参考答案(?:与|及)试题(?:解析|详解)|参考答案及解析|试题参考答案|参考答案与解析|参考答案)\s*[：:]?\s*$/
const explanationHeadingPattern = /^\s*(?:题目解析|试题解析|答案解析|解析)\s*[：:]?\s*$/
const wrappedFieldPattern = /^\s*[【\[［〖〔（(]\s*([^】\]］〗〕）)]{1,24})\s*[】\]］〗〕）)](?:\s*[：:])?(.*)$/u
const answerFieldPattern = /^\s*(参考要点|参考答案|正确答案|标准答案|答案|评分要点|答)\s*[：:](.*)$/u
const explanationFieldPattern = /^\s*(题目解析|试题解析|答案解析|解析|详解|分析|解答|解题过程|解题思路|思路点拨|点拨|点评|点睛|考点(?:定位)?|知识点|方法技巧)\s*[：:](.*)$/u
const answerFieldLabels = new Set([
  '参考要点',
  '参考答案',
  '正确答案',
  '标准答案',
  '答案',
  '评分要点',
  '答',
])
const explanationFieldLabels = new Set([
  '题目解析',
  '试题解析',
  '答案解析',
  '解析',
  '详解',
  '分析',
  '解答',
  '解题过程',
  '解题思路',
  '思路点拨',
  '点拨',
  '点评',
  '点睛',
  '考点',
  '考点定位',
  '知识点',
  '方法技巧',
])
const retainedExplanationLabels = new Set([
  '思路点拨',
  '点拨',
  '点评',
  '点睛',
  '考点',
  '考点定位',
  '知识点',
  '方法技巧',
])
const optionMarkerPattern = /([A-ZＡ-Ｚ])\s*[.．、:：)）][ \u3000]?/gi
const instructionPattern = /^\s*(?:说明|注意(?:事项)?|答题要求|本大题|每题|考点覆盖|正式组卷时)\s*[：:]/
const emptyExportFieldPattern = /^\(\s*未填写\s*\)[。.．]?$/u

function normalizedFieldLabel(value: string) {
  return value.normalize('NFKC').replace(/\s+/gu, '')
}

function explanationPrefix(label: string) {
  const subquestion = label.match(/^(?:(?:小问|小题)([0-9一二三四五六七八九十]+)|第([0-9一二三四五六七八九十]+)(?:小问|小题))(?:详解|解析|分析|解答)$/u)
  const subquestionNumber = subquestion?.[1] ?? subquestion?.[2]
  if (subquestionNumber) return `小问${subquestionNumber}：`
  return retainedExplanationLabels.has(label) ? `${label}：` : ''
}

function fieldContent(text = '') {
  return text.replace(/^ (?!\s)/u, '')
}

function parseInlineQuestionField(text: string): InlineQuestionFieldMarker | null {
  const wrapped = text.match(wrappedFieldPattern)
  if (wrapped?.[1] !== undefined) {
    const label = normalizedFieldLabel(wrapped[1])
    const content = fieldContent(wrapped[2])
    const contentStart = text.length - content.length
    if (answerFieldLabels.has(label)) return { field: 'answer', content, prefix: '', contentStart }
    if (explanationFieldLabels.has(label)) {
      return { field: 'explanation', content, prefix: explanationPrefix(label), contentStart }
    }
    if (/^(?:(?:小问|小题)[0-9一二三四五六七八九十]+|第[0-9一二三四五六七八九十]+(?:小问|小题))(?:详解|解析|分析|解答)$/u.test(label)) {
      return { field: 'explanation', content, prefix: explanationPrefix(label), contentStart }
    }
  }

  if (/^\s*参考答案\s*$/u.test(text)) return { field: 'answer', content: '', prefix: '', contentStart: text.length }
  if (/^\s*解析\s*$/u.test(text)) return { field: 'explanation', content: '', prefix: '', contentStart: text.length }
  const answer = text.match(answerFieldPattern)
  if (answer) {
    const content = fieldContent(answer[2])
    return { field: 'answer', content, prefix: '', contentStart: text.length - content.length }
  }
  const explanation = text.match(explanationFieldPattern)
  if (!explanation) return null
  const label = normalizedFieldLabel(explanation[1] ?? '')
  const content = fieldContent(explanation[2])
  return {
    field: 'explanation',
    content,
    prefix: explanationPrefix(label),
    contentStart: text.length - content.length,
  }
}

function inlineFieldText(marker: InlineQuestionFieldMarker) {
  if (!marker.prefix) return marker.content
  return marker.content ? `${marker.prefix}${marker.content}` : marker.prefix
}

function cloneLine(
  line: WordAnalysisLine,
  text = line.text,
  images = line.images,
  start = text && line.text.trimEnd().endsWith(text.trimEnd())
    ? line.text.trimEnd().length - text.trimEnd().length : 0,
  minOutputOffset = 0,
): WordAnalysisLine {
  const crop = (ranges: WordAnalysisLine['underlineRanges']) => ranges?.flatMap(([left, right, style]): [number, number, string?][] => {
    const from = Math.max(minOutputOffset, left - start)
    const to = Math.min(text.length, right - start)
    return from < to ? [[from, to, style]] : []
  })
  return {
    ...line,
    underlineRanges: crop(line.underlineRanges),
    emphasisRanges: crop(line.emphasisRanges),
    text,
    images: images.map((image) => ({
      ...image,
      textCharOffset: Math.max(minOutputOffset, Math.min(text.length, image.textCharOffset - start)),
    })),
  }
}

/**
 * 克隆行内字段剥离/重写后的文本行：
 * - 按 `baseOffset + marker.contentStart - marker.prefix.length` 精确平移正文格式区间与图片偏移；
 * - 通过 `minOutputOffset = marker.prefix.length` 裁剪落在被替换旧标签前缀区间内的样式，
 *   并将位于前缀之前的图片安全夹紧至前缀之后，避免污染或劈断新生成的保留前缀。
 */
function cloneInlineFieldLine(
  line: WordAnalysisLine,
  marker: InlineQuestionFieldMarker,
  baseOffset = 0,
): WordAnalysisLine {
  const text = inlineFieldText(marker)
  const prefixLength = marker.prefix.length
  const sourceContentStart = baseOffset + marker.contentStart
  return cloneLine(line, text, line.images, sourceContentStart - prefixLength, prefixLength)
}

function hasLineContent(line: WordAnalysisLine) {
  return Boolean(line.text.trim() || line.images.length || line.tables?.length)
}

function normalizedLetter(value: string) {
  return value.normalize('NFKC').toUpperCase()
}

function chineseNumber(value: string): number | null {
  const normalized = value.normalize('NFKC').trim()
  if (/^\d+$/.test(normalized)) {
    const parsed = Number(normalized)
    return Number.isSafeInteger(parsed) && parsed > 0 ? parsed : null
  }
  if (!/^[一二三四五六七八九十百]+$/.test(normalized)) return null

  const digits: Record<string, number> = {
    一: 1, 二: 2, 三: 3, 四: 4, 五: 5, 六: 6, 七: 7, 八: 8, 九: 9,
  }
  let total = 0
  let current = 0
  for (const character of normalized) {
    if (character === '十' || character === '百') {
      const unit = character === '百' ? 100 : 10
      total += (current || 1) * unit
      current = 0
    } else {
      current = digits[character] ?? 0
    }
  }
  return total + current || null
}

function parseExpectedCount(text: string) {
  const normalized = text.normalize('NFKC')
  const match = normalized.match(/(?:共\s*|备选\s*)(\d+)\s*(?:个\s*)?(?:小题|题|道)/)
    ?? normalized.match(/(\d+)\s*道(?:选择|简答|案例|综合)/)
  return match?.[1] ? Number(match[1]) : null
}

function extractedSectionTypeName(text: string) {
  const withoutOrdinal = text.normalize('NFKC').trim()
    .replace(/^(?:[一二三四五六七八九十]+\s*[、.．]|第\s*[一二三四五六七八九十]+\s*(?:部分|大题)\s*)/u, '')
    .trim()
  const match = withoutOrdinal.match(/^([^：:（(]{1,24}?题)(?=\s|[：:（(]|$)/u)
  const headingName = match?.[1]?.trim()
  if (!headingName) return null

  // Question-bank Word exports use "subject / chapter / question type" as
  // their section heading. Only the final segment is the type name. Treating
  // the whole heading as a custom type can turn choice questions into open
  // responses and leave A/B/C/D inside the stem, which also defeats duplicate
  // detection after a round trip.
  const segments = headingName.split(/\s*[/／]\s*/u).map((segment) => segment.trim()).filter(Boolean)
  return segments.at(-1) ?? headingName
}

function withoutEmptyExportPlaceholder(lines: readonly WordAnalysisLine[], exported: boolean) {
  const cloned = lines.map((line) => cloneLine(line))
  while (cloned.length && !hasLineContent(cloned.at(-1)!)) cloned.pop()
  while (cloned.length && !hasLineContent(cloned[0]!)) cloned.shift()
  if ((!exported && !cloned.some(line => line.generatedEmpty)) || cloned.some((line) => line.images.length || line.tables?.length)) return cloned
  const text = cloned.map((line) => line.text).join('\n').trim().normalize('NFKC')
  return emptyExportFieldPattern.test(text) && cloned.every(line => line.generatedEmpty) ? [] : cloned
}

function parseSectionHeading(
  text: string,
  definitions?: readonly QuestionTypeDefinition[],
): SectionHeading | null {
  const normalized = text.normalize('NFKC').trim()
  if (!/^(?:[一二三四五六七八九十]+\s*[、.．]|第\s*[一二三四五六七八九十]+\s*(?:部分|大题))/.test(normalized)) {
    return null
  }

  let section: WordQuestionSection | null = null
  let explicitType: QuestionType | null = null
  let unknownTypeName: string | null = null
  if (/(?:选择题|单选题|多选题)/.test(normalized)) section = 'choice'
  else if (/填空题/.test(normalized)) section = 'fill_blank'
  else if (/(?:判断题|正误题|是非题)/.test(normalized)) section = 'true_false'
  else if (/(?:简答题|解答题)/.test(normalized)) section = 'short_answer'
  else if (/(?:案例分析题|案例题)/.test(normalized)) section = 'case_analysis'
  else if (/(?:综合应用题|综合题|应用题)/.test(normalized)) section = 'application'
  const typeName = extractedSectionTypeName(normalized)
  const matched = typeName && typeName !== '选择题'
    ? matchQuestionTypeName(typeName, definitions)
    : undefined
  if (matched) {
    // Keep the mature built-in heuristics (for example an application section
    // whose individual stem is clearly a case-analysis question). Custom
    // types, however, must retain the exact user-created type code.
    if (!matched.isBuiltin) {
      explicitType = matched.code
      section = matched.behavior === 'single_choice' || matched.behavior === 'multiple_choice'
        ? 'choice'
        : matched.behavior === 'fill_blank' ? 'fill_blank' : 'short_answer'
    }
  } else if (!section && typeName) {
    unknownTypeName = typeName
    section = 'short_answer'
  }
  if (!section) return null
  if (section === 'choice' && !explicitType) {
    if (/多(?:项选择|选)题/u.test(typeName ?? '')) explicitType = 'multiple_choice'
    if (/单(?:项选择|选)题/u.test(typeName ?? '')) explicitType = 'single_choice'
  }
  const ordinal = normalized.match(/[一二三四五六七八九十]+/u)![0]
  const title = normalized.replace(/^(?:[一二三四五六七八九十]+\s*[、.]|第\s*[一二三四五六七八九十]+\s*(?:部分|大题))/u, '')
    .split(/[():，,；;。]/u).map(part => part.replace(/\s/gu, ''))
    .map(part => part.replace(/(?:参考答案|参考要点|评分要点|答案解析|答案|解析)$/u, ''))
    .filter(part => part && !/^(?:本(?:大)?题)?(?:(?:共计?|合计|总计|每小?题|满分)?[0-9一二三四五六七八九十百点.]*(?:个?小?题|道题?|分))\.?$/u.test(part) && part !== '.')
    .join('|')
  return {
    sectionId: ordinal + ':' + title, section,
    expectedCount: parseExpectedCount(normalized),
    explicitType,
    unknownTypeName,
  }
}

function hasSectionName(id: string | null) {
  if (!id) return false
  const title = id.slice(id.indexOf(':') + 1)
  return !/^(?:(?:单项|多项|不定项)?选择|单选|多选|填空|判断|正误|是非|简答|解答|案例分析|案例|综合应用|综合|应用)题$/u.test(title)
}

function parseTopLevelNumber(text: string): NumberedLine | null {
  const direct = text.match(/^\s*([0-9０-９]{1,4})\s*([.．、])(?![0-9０-９])\s*/u)
  if (direct?.[1]) {
    return {
      number: Number(foldChoiceWidth(direct[1])),
      remainder: text.slice(direct[0].length).trim(),
      remainderStart: direct[0].length,
    }
  }

  const named = text.match(/^\s*第\s*([\d一二三四五六七八九十百]+)\s*题\s*(?:[.．、:：])?\s*/)
  if (!named?.[1]) return null
  const number = chineseNumber(named[1])
  return number ? {
    number,
    remainder: text.slice(named[0].length).trim(),
    remainderStart: named[0].length,
  } : null
}

function containsContent(lines: readonly WordAnalysisLine[]) {
  return lines.some(hasLineContent)
}

function isInstruction(line: WordAnalysisLine) {
  return !line.images.length && !line.tables?.length && instructionPattern.test(line.text)
}

function usefulPrelude(lines: readonly WordAnalysisLine[]) {
  return lines.filter((line) => !isInstruction(line) && hasLineContent(line))
}

// After an early printed key, look for A and a later label, even on the same line.
// A lone letter can still be part of a written answer.
function optionsAfterPrintedKey(lines: readonly WordAnalysisLine[], index: number) {
  if (index < 0) return -1
  const field = parseInlineQuestionField(lines[index]!.text)
  if (field?.field !== 'answer') return -1
  const key = foldChoiceWidth(inlineFieldText(field).trim())
  if (!key) return -1
  const printedKey = judgmentValue(key) || choiceAnswerPositions(key, 26)
  const optionValues: string[] = []
  let first = -1
  let previous: string | undefined
  for (let i = index + 1; i < lines.length; i++) {
    const text = lines[i]!.text.trim()
    if (!text) continue
    if (parseTopLevelNumber(text) || parseInlineQuestionField(text) || parseSectionHeading(text)) break
    const markers = optionMarkers(text, previous)
    if (!markers.length || markers[0]!.markerStart !== 0) {
      if (first < 0) break
      continue
    }
    for (const [index, marker] of markers.entries()) {
      if (previous && marker.label <= previous) return -1
      if (first < 0) first = i
      previous = marker.label
      const following = markers[index + 1]
      optionValues.push(text.slice(marker.contentStart, following?.markerStart).trim())
    }
  }
  return optionValues.length >= 2 && (printedKey || uniqueChoiceIndex(optionValues, key) >= 0) ? first : -1
}

function looksLikeNewQuestion(numbered: NumberedLine, lines: readonly WordAnalysisLine[], index: number, definitions?: readonly QuestionTypeDefinition[], allowAnswer = true) {
  if (optionMarkers(numbered.remainder).length) return true
  for (let i = index + 1; i < lines.length; i++) {
    const text = lines[i]!.text.trim()
    if (parseTopLevelNumber(text) || parseSectionHeading(text, definitions)) break
    const field = parseInlineQuestionField(text)
    if (field) return field.field === 'answer' && (allowAnswer || optionsAfterPrintedKey(lines, i) >= 0)
    if (answerHeadingPattern.test(text) || explanationHeadingPattern.test(text)) break
    if (optionMarkers(text).length) return true
  }
  return false
}

function repeatedNumbers(lines: readonly WordAnalysisLine[], definitions?: readonly QuestionTypeDefinition[]) {
  const nextOccurrence = new Map<number, number>()
  const repeatedAt = new Map<number, number>()
  for (let index = lines.length - 1; index >= 0; index--) {
    const text = lines[index]!.text.trim()
    if (parseSectionHeading(text, definitions)) { nextOccurrence.clear(); continue }
    const numbered = parseTopLevelNumber(text)
    if (!numbered) continue
    const next = nextOccurrence.get(numbered.number)
    if (next !== undefined) repeatedAt.set(index, next)
    nextOccurrence.set(numbered.number, index)
  }
  return repeatedAt
}

function parseBody(
  lines: readonly WordAnalysisLine[],
  definitions?: readonly QuestionTypeDefinition[],
  answerLines: readonly WordAnalysisLine[] = [],
): RawQuestion[] {
  const endNumbers = new Map<string | null, Set<number>>()
  let endSection: string | null = null
  for (const line of answerLines) {
    const heading = parseSectionHeading(line.text, definitions)
    if (heading) { endSection = heading.sectionId; continue }
    const number = parseTopLevelNumber(line.text)?.number
    if (number !== undefined) {
      if (!endNumbers.has(endSection)) endNumbers.set(endSection, new Set())
      endNumbers.get(endSection)!.add(number)
    }
  }
  const repeatedAt = repeatedNumbers(lines, definitions)
  const questions: RawQuestion[] = []
  let section: WordQuestionSection | null = null
  let sectionId: string | null = null
  let explicitType: QuestionType | null = null
  let unknownTypeName: string | null = null
  let expectedCount: number | null = null
  let current: RawQuestion | null = null
  let prelude: WordAnalysisLine[] = []
  let sawNumberInSection = false
  let inlineField = false
  let inlineStep: number | undefined

  const finishCurrent = () => {
    if (current && containsContent(current.lines)) questions.push(current)
    current = null
    inlineField = false
    inlineStep = undefined
  }

  const inferPreludeQuestion = () => {
    const useful = usefulPrelude(prelude)
    if (!useful.length) return false
    questions.push({
      sectionId, section,
      sourceNumber: 1,
      lines: useful.map((line) => cloneLine(line)),
      explicitType,
      unknownTypeName,
    })
    prelude = []
    return true
  }

  for (const [index, sourceLine] of lines.entries()) {
    const line = cloneLine(sourceLine)
    if (!hasLineContent(line)) {
      if (current) current.lines.push(line)
      continue
    }

    const heading = parseSectionHeading(line.text, definitions)
    if (heading) {
      finishCurrent()
      if (!sawNumberInSection && expectedCount === 1) inferPreludeQuestion()
      section = heading.section
      sectionId = heading.sectionId
      explicitType = heading.explicitType
      unknownTypeName = heading.unknownTypeName
      expectedCount = heading.expectedCount
      current = null
      prelude = []
      sawNumberInSection = false
      continue
    }

    const numbered = parseTopLevelNumber(line.text)
    if (numbered && current && inlineField && (section !== 'choice' || inlineStep !== undefined) && !/^第/u.test(line.text)) {
      const nextStep = numbered.number === (inlineStep ?? 0) + 1
      const hasEndAnswer = endNumbers.get(sectionId)?.has(numbered.number) || endNumbers.get(null)?.has(numbered.number)
      const expectedNext = numbered.number === (current.sourceNumber ?? 0) + 1 &&
        (expectedCount === null || numbered.number <= expectedCount)
      const newQuestion = expectedNext && !repeatedAt.has(index) && (hasEndAnswer || (expectedCount !== 1 && /[?？]$/u.test(numbered.remainder)))
      const year = /^[１２12][0-9０-９]{3}\s*[.．、]/u.test(line.text)
        && numbered.number !== (current.sourceNumber ?? 0) + 1 && numbered.number > (expectedCount ?? 0)
      if ((year || nextStep) && !newQuestion && !looksLikeNewQuestion(numbered, lines, index, definitions)) {
        if (nextStep) inlineStep = numbered.number
        current.lines.push(line)
        continue
      }
    }
    if (numbered) {
      finishCurrent()
      if (section && !sawNumberInSection && numbered.number === 2 && (expectedCount ?? 0) >= 2) {
        inferPreludeQuestion()
      } else {
        prelude = []
      }
      sawNumberInSection = true
      current = {
        sectionId, section,
        sourceNumber: numbered.number,
        explicitType,
        unknownTypeName,
        lines: numbered.remainder || line.images.length
          ? [cloneLine(line, numbered.remainder)]
          : [],
      }
      continue
    }

    if (current) {
      const field = parseInlineQuestionField(line.text)
      if (field) {
        inlineField = true
        inlineStep = field.content ? parseTopLevelNumber(field.content)?.number : 0
      }
      current.lines.push(line)
    }
    else prelude.push(line)
  }

  finishCurrent()
  if (!sawNumberInSection && (expectedCount === 1 || !questions.length)) inferPreludeQuestion()
  return questions
}

function optionMarkers(text: string, priorLabel?: string, nextStandalone?: string): OptionMarker[] {
  const matches: OptionMarker[] = []
  optionMarkerPattern.lastIndex = 0
  let match = optionMarkerPattern.exec(text)
  while (match) {
    const markerStart = match.index
    const previous = markerStart > 0 ? text[markerStart - 1] ?? '' : ''
    // A、B in a sentence, (a/b) and °C) are content, not option labels.
    // Inline options are separated from the stem or each other by whitespace.
    const previousMarker = matches[matches.length - 1]
    const adjacentEmptyOption = previousMarker?.contentStart === markerStart
    const atBoundary = markerStart === 0 || /\s/u.test(previous) || adjacentEmptyOption
    const nextText = text.slice(optionMarkerPattern.lastIndex)
    const pointList = match[0].includes('、') && /^[A-Z](?=[、，,]|\s*(?:[两三四五六七八]点|点))/iu.test(nextText)
    const label = normalizedLetter(match[1] ?? '')
    // A colon after a variable inside prose or code does not open an option.
    const inlineColon = markerStart > 0 && /[:：]/u.test(match[0])
    const previousLabel = previousMarker?.label ?? priorLabel
    const followsLabel = previousLabel && label.charCodeAt(0) === previousLabel.charCodeAt(0) + 1
    const codeCondition = inlineColon && /\b(?:if|elif|while|case|match|lambda|assert|and|or|not|for|in|def|class)\s+$/iu.test(text.slice(0, markerStart))
    const printedUpper = match[1] === label || match[1] === String.fromCharCode(label.charCodeAt(0) + 0xfee0)
    const laterPrintedLabel = previousMarker && printedUpper && label > previousMarker.label &&
      (inlineColon || label.charCodeAt(0) - previousMarker.label.charCodeAt(0) <= 2)
    const inline = !!text.slice(0, markerStart).trim()
    const sentencePunctuation = inlineColon || /[.．]/u.test(match[0]) || (nextStandalone === label && /[)）]/u.test(match[0]))
    const preceding = text.slice(0, markerStart).trimEnd()
    const prose = /[a-z](?:[a-z'-]*)$/iu.test(preceding)
    const startsSeries = label === 'A' && (!prose && printedUpper || /\s[bｂ]\s*[.．:：]/iu.test(nextText))
    const paragraphLabel = printedUpper || label === 'A' || followsLabel || nextStandalone === String.fromCharCode(label.charCodeAt(0) + 1)
    const plausible = inline
      ? !sentencePunctuation || (nextStandalone !== label || !previousMarker && startsSeries) && (startsSeries || followsLabel || laterPrintedLabel)
      : paragraphLabel
    if (atBoundary && !pointList && !codeCondition && plausible) {
      matches.push({
        label: normalizedLetter(match[1] ?? ''),
        markerStart,
        contentStart: optionMarkerPattern.lastIndex,
      })
    }
    match = optionMarkerPattern.exec(text)
  }
  return matches
}

function splitOptionLine(line: WordAnalysisLine, priorLabel?: string, nextStandalone?: string) {
  const markers = optionMarkers(line.text, priorLabel, nextStandalone)
  if (!markers.length) return null
  const prefix = line.text.slice(0, markers[0]?.markerStart ?? 0).trim()
  const imagesByOption = markers.map(() => [] as DocxImageOccurrence[])
  const prefixImages: DocxImageOccurrence[] = []
  for (const image of line.images) {
    const optionIndex = markers.findIndex((marker, index) => {
      const nextMarker = markers[index + 1]
      return image.textCharOffset > marker.markerStart
        && (!nextMarker || image.textCharOffset <= nextMarker.markerStart)
    })
    if (optionIndex >= 0) imagesByOption[optionIndex]?.push(image)
    else prefixImages.push(image)
  }
  const options = markers.map((marker, index) => ({
    label: marker.label,
    line: cloneLine(
      line,
      markers[index + 1] ? line.text.slice(marker.contentStart, markers[index + 1]!.markerStart).trimEnd() : line.text.slice(marker.contentStart),
      imagesByOption[index] ?? [],
      marker.contentStart,
    ),
  }))
  return { prefix, prefixImages, options }
}

function requestedChoiceCount(stem: string) {
  const text = stem.replace(/“[^”]*”|‘[^’]*’|「[^」]*」|『[^』]*』|"[^"]*"|'[^']*'/gu, '')
  for (const clause of text.split(/[。！!；;，,\n]|(?<=[?？])/u)) {
    const match = clause.normalize('NFKC').trim().match(/^(?:(?:本题|本小题|作答时|考生)?(?:请|应当|应)?\s*(?:从(?:下列|以下|下面|给出的)(?:选项|答案|说法)?中)?\s*选(?:择|出)?(?:下列|下面|其中)?|(?:以下|下列|下面|其中)?哪|(?:正确|符合(?:题意|要求))的)\s*(两|[一二三四五六七八九十]+|[0-9]+)\s*(?:个|项|种)(?=$|[（(：:？！?!\s]|(?:说法|做法|答案|选项|正确|符合|是|即可|并|或))/u)
    if (match) return match[1] === '两' ? 2 : chineseNumber(match[1]!)
  }
}

function stemChoiceType(stem: string) {
  const text = stem.replace(/“[^”]*”|‘[^’]*’|「[^」]*」|『[^』]*』|"[^"]*"|'[^']*'/gu, '')
  const labels = [...text.matchAll(/(?:^|\n)\s*[（(【]\s*(单选|多选|单项选择|多项选择)(?:题)?\s*[）)】]|[（(【]\s*(单选|多选|单项选择|多项选择)(?:题)?\s*[）)】](?=\s*[。？！?!]?\s*$)/gu)]
  const types = labels.filter(match => match[1] || !/(?:控件名|标签名|按钮名|显示|写作|文本为)\s*$/u.test(text.slice(0, match.index))).map(match => (match[1] ?? match[2])!)
  const clauses = text.split(/[。！!；;，,\n]|(?<=[?？])/u).map(s => s.trim())
  const prefix = /^(?:本题|本小题|请|作答时|考生|可以|应当|应)\s*/u
  const instructions = clauses.map(s => s.replace(/^[【（(](?:单选|多选|单项选择|多项选择)(?:题)?[】）)]/u, '').trim().replace(prefix, '').replace(/^请/u, ''))
  const ratioQuestion = clauses.some(s => /^(?:以下|下列|下面|其中)?哪[两二2](?:项|种|个)(?:的|之)(?:比值?|和|差|积|商)/u.test(s))
  const count = requestedChoiceCount(stem)
  const single = count === 1 || ratioQuestion || types.some(type => type.startsWith('单')) || instructions.some(s => /^(?:(?:不可|不得|不能|不允许)多选|(?:只|仅)(?:能|可)?选(?:择)?[一1](?:个|项|种)|选(?:择|出).{0,24}之(?:比|和|差|积|商)的正确(?:表达式|结果|选项))/u.test(s))
  const multiple = (count ?? 0) > 1 || types.some(type => type.startsWith('多')) || !ratioQuestion && clauses.some(s => /^(?:以下|下列|下面|其中)?哪[两二三四五六七八2-8](?:项|种|个)(?:说法|做法|选项|答案|.*(?:正确|符合))/u.test(s)) || instructions.some(s => /^(?:可多选|可选择多项|选择所有|选出所有|选(?:择|出)?(?:下列|下面|其中)?[两二三四五六七八2-8](?:个|项|种)(?=$|[：:？！?!即可或并\s]|(?:正确|符合|答案|选项|说法|做法)))/u.test(s))
  if (single && multiple) return 'conflict'
  if (single !== multiple) return single ? 'single_choice' : 'multiple_choice'
}

function inferType(
  raw: RawQuestion,
  stemLines: readonly WordAnalysisLine[],
  options: readonly WordAnalysisLine[][],
  answerLines: readonly WordAnalysisLine[],
): QuestionType {
  if (raw.explicitType) return raw.explicitType
  const stemText = stemLines.map((line) => line.text).join('\n')
  if (raw.section === 'choice' || (raw.section === null && options.length >= 2)) {
    const text = answerLines.map(line => line.text).join(' ')
    const instruction = stemChoiceType(stemText)
    if (instruction && instruction !== 'conflict' && new Set(choiceAnswerPositions(text, options.length)).size > 1) return instruction
    const positions = choiceAnswerPositions(text, options.length, () => options.map(lines => lines.map(line => line.text).join('\n').trim()))
    return new Set(positions).size > 1 ? 'multiple_choice' : 'single_choice'
  }
  if (raw.section === 'fill_blank') return 'fill_blank'
  if (raw.section === 'true_false') return 'true_false'
  if (raw.section === 'short_answer') return 'short_answer'
  if (raw.section === 'case_analysis' || raw.section === 'application') return 'short_answer'
  const answerText = answerLines.map((line) => line.text).join('').normalize('NFKC').trim()
  if (/^(?:正确|错误|对|错|√|×|T|F)$/iu.test(answerText)) return 'true_false'
  if (/_{2,}|填空/.test(stemText)) return 'fill_blank'
  return 'short_answer'
}

function sectionBinding(heading: Pick<SectionHeading, 'sectionId' | 'section' | 'explicitType' | 'unknownTypeName'>, questions: readonly RawQuestion[]) {
  let family = questions.filter(q => q.section === heading.section)
  const type = heading.explicitType ?? heading.unknownTypeName
  if (type) {
    const typed = family.filter(q => (q.explicitType ?? q.unknownTypeName) === type)
    family = typed.length ? typed : family.filter(q => !q.explicitType && !q.unknownTypeName)
  }
  const ids = new Set(family.map(q => q.sectionId))
  const title = heading.sectionId.slice(heading.sectionId.indexOf(':') + 1)
  const named = [...ids].filter(id => id?.endsWith(':' + title))
  if (named.length === 1) return named[0]!
  if (hasSectionName(heading.sectionId) && named.length === 0) return heading.sectionId
  if (ids.size === 1) return [...ids][0]!
  // Multiple sections of the same type can be reordered and renumbered.
  // An undifferentiated heading alone cannot identify a repeated number.
  return null
}

function answerKey(section: string | null, sourceNumber: number) {
  return `${section ?? 'unsectioned'}:${sourceNumber}`
}

function equivalentAnswers(left: WordAnalysisLine[], right: WordAnalysisLine[], question: RecognizedWordQuestion) {
  const textOf = (lines: WordAnalysisLine[]) => lines.map(line => line.text).join('\n').trim()
  if ([...left, ...right].some(line => line.images.length || line.tables?.length)) {
    const structure = (lines: WordAnalysisLine[]) => JSON.stringify(lines.map(line => [line.text, line.images, line.tables]))
    return structure(left) === structure(right)
  }
  const a = textOf(left), b = textOf(right)
  if (a === b) return true
  if (!question.options.length) return false
  const options = question.options.map(textOf)
  const labels = question.sourceOptionLabels ?? options.map((_, i) => String.fromCharCode(65 + i))
  const key = (value: string) => {
    const literal = question.type === 'single_choice' ? wordLiteralIndex(value, () => options) : -1
    if (literal >= 0) return labels[literal]
    const positions = choiceAnswerPositions(value, Math.max(...labels.map(label => label.charCodeAt(0) - 64)))
    if (positions && new Set(positions).size === positions.length && positions.every(i => labels.includes(String.fromCharCode(65 + i)))) {
      return choiceAnswerFromPositions(positions)
    }
    if (!positions && options.includes(value) && options.indexOf(value) === options.lastIndexOf(value)) return labels[options.indexOf(value)]
  }
  const first = key(a)
  return first !== undefined && first === key(b)
}

interface ChoiceAnswerTarget {
  section: string | null
  options: string[]
  identifiesSection: boolean
}

function printedChoiceKey(raw: string, options: readonly string[]) {
  if (options.includes(raw)) return raw
  const body = raw.replace(/\s*[（(]\s*[0-9０-９]+(?:[.．][0-9０-９]+)?\s*分\s*[)）]$/u, '').trimEnd()
  if (options.includes(body)) return body
  const key = foldChoiceWidth(body)
  const count = Math.max(8, options.length)
  if (choiceAnswerPositions(key, count)?.every(position => position < count)) {
    return body
  }
}

type NoteConflict = (key: string, ...sources: string[]) => void

function choiceAnswerPairs(line: WordAnalysisLine, targets: Map<number, ChoiceAnswerTarget[]>, section: string | null, noteConflict: NoteConflict,
  byNumber: ReadonlyMap<number, RawQuestion[]>, warnings?: string[]) {
  if (line.images.length || line.tables?.length) return []
  const markers = [...line.text.matchAll(/(?:^|[\s；;]+)([0-9０-９]{1,4})\s*[.．、](?![0-9０-９])\s*/gu)].flatMap(match => {
    const number = Number(foldChoiceWidth(match[1]!))
    const candidates = targets.get(number)?.filter(target => section === null || target.section === section)
    const target = candidates?.length === 1 ? candidates[0] : undefined
    if (!target && byNumber.has(number)) return []
    return [{ number, start: match.index, body: match.index + match[0].length, target }]
  })
  if (!markers.some(marker => marker.target) || markers[0]!.start !== 0) return []
  const boundary = new Map(markers.map((marker, index) => [marker.start, index]))
  boundary.set(line.text.length, markers.length)
  const possibleEnds = markers.map((marker, i) => {
    const ends = new Set<number>()
    const single = line.text.slice(marker.body, markers[i + 1]?.start).trim()
    const options = marker.target?.options ?? []
    if (printedChoiceKey(single, options) !== undefined) ends.add(i + 1)
    for (const option of options) {
      if (option && line.text.startsWith(option, marker.body)) {
        const end = marker.body + option.length
        const note = line.text.slice(end).match(/^\s*[（(]\s*[0-9０-９]+(?:[.．][0-9０-９]+)?\s*分\s*[)）]/u)
        const after = boundary.get(end) ?? (note && boundary.get(end + note[0].length))
        if (after != null && after > i) ends.add(after)
      }
    }
    return ends
  })
  const pairs = []
  const ambiguous = []
  const orphanWarnings: string[] = []
  let identifiedSection = section !== null
  for (let i = 0; i < markers.length;) {
    const marker = markers[i]!
    identifiedSection ||= !!marker.target?.identifiesSection
    const ends = possibleEnds[i]!
    const next = Math.max(i + 1, ...ends)
    if (ends.size > 1) {
      // Can a shorter reading also reach the end of the printed option using
      // complete answers for the other numbered questions?
      const reachable = new Set([...ends].filter(end => end < next))
      for (let j = i + 1; j < next; j++) {
        if (reachable.has(j)) for (const end of possibleEnds[j]!) reachable.add(end)
      }
      if (reachable.has(next)) ambiguous.push(...markers.slice(i, next))
    }
    const rawSlice = line.text.slice(marker.body, markers[next]?.start)
    const leadingSpaces = rawSlice.length - rawSlice.trimStart().length
    const raw = rawSlice.trim()
    const answerStart = marker.body + leadingSpaces
    const options = marker.target?.options ?? []
    if (!raw || (marker.target && printedChoiceKey(raw, options) === undefined &&
        !(next === markers.length && options.some(option => option.replace(/\n/gu, ' ').startsWith(raw + ' '))))) return []
    if (marker.target) pairs.push({ sourceNumber: marker.number, section: marker.target.section, answer: raw, answerStart })
    else orphanWarnings.push(`卷末第 ${marker.number} 题的答案在正文中找不到对应题目：${line.text.slice(marker.start, markers[next]?.start).trim()}`)
    i = next
  }
  if (!identifiedSection) return []
  warnings?.push(...orphanWarnings)
  for (const marker of ambiguous) if (marker.target) noteConflict(answerKey(marker.target.section, marker.number), line.text)
  return pairs
}

function matchingQuestionSection(
  questions: readonly RawQuestion[],
  sourceNumber: number,
  repeatedStem: string,
): string | null | undefined {
  const candidates = questions.filter((question) => question.sourceNumber === sourceNumber)
  if (candidates.length === 1) return candidates[0]?.sectionId ?? null
  const exact = candidates.filter(question => repeatedStem.length >= 4 &&
    question.lines.map(line => line.text).join('\n').startsWith(repeatedStem))
  if (exact.length === 1) return exact[0]!.sectionId
  const normalizedStem = repeatedStem.replace(/\s/g, '')
  const matching = candidates.filter((question) => {
    const questionStem = question.lines.map((line) => line.text).join('').replace(/\s/g, '')
    return normalizedStem.length >= 4 && (
      questionStem.startsWith(normalizedStem) || normalizedStem.startsWith(questionStem.slice(0, normalizedStem.length))
    )
  })
  // null identifies an actual unsectioned question. undefined has no unique owner.
  return matching.length === 1 ? matching[0]!.sectionId : undefined
}

function isRepeatedQuestionStem(
  questions: readonly RawQuestion[],
  section: string | null,
  sourceNumber: number,
  candidate: string,
) {
  if (candidate.length < 4) return false
  return questions.some(question => question.sourceNumber === sourceNumber &&
    (section === null || question.sectionId === section) &&
    question.lines.map(line => line.text).join('\n').startsWith(candidate))
}

function numberedSection(questions: readonly RawQuestion[], number: number, text: string, section: string | null, named: boolean) {
  const match = matchingQuestionSection(questions, number, text)
  if (section === null) return match
  if (named && !questions.some(q => q.sectionId === section && q.sourceNumber === number)) return undefined
  if (match !== undefined && match !== section && isRepeatedQuestionStem(questions, match, number, text)) {
    if (!named) return match
    return undefined
  }
  return section
}

function parseAnswers(lines: readonly WordAnalysisLine[], questions: readonly RawQuestion[], bodies: readonly RecognizedWordQuestion[], definitions?: readonly QuestionTypeDefinition[], warnings?: string[]) {
  const targets = new Map<number, ChoiceAnswerTarget[]>()
  const openAnswers = new Set<string>()
  const titled = new Set(lines.flatMap(line => {
    const heading = parseSectionHeading(line.text, definitions)
    return heading ? [sectionBinding(heading, questions)] : []
  }))
  const byNumber = new Map<number, RawQuestion[]>()
  const untitledCounts = new Map<number, number>()
  for (const question of questions) {
    const { sourceNumber, sectionId: section } = question
    if (sourceNumber === null) continue
    const entries = byNumber.get(sourceNumber) ?? []
    entries.push(question)
    byNumber.set(sourceNumber, entries)
    if (!section || !titled.has(section)) untitledCounts.set(sourceNumber, (untitledCounts.get(sourceNumber) ?? 0) + 1)
  }
  for (const [index, body] of bodies.entries()) {
    const section = questions[index]!.sectionId
    const behavior = questionTypeBehavior(body.type, definitions)
    if (body.sourceNumber !== null && (behavior === 'open_response' || behavior === 'fill_blank')) {
      openAnswers.add(answerKey(section, body.sourceNumber))
    }
    if (body.sourceNumber === null || (body.section !== 'choice' && (body.section !== null || body.options.length < 2))) continue
    const options = body.options.map(lines => lines.map(line => line.text).join('\n').trim())
    const candidates = targets.get(body.sourceNumber) ?? []
    const identifiesSection = byNumber.get(body.sourceNumber)?.length === 1
      || ((!section || !titled.has(section)) && untitledCounts.get(body.sourceNumber) === 1)
    candidates.push({ section, options, identifiesSection })
    targets.set(body.sourceNumber, candidates)
  }
  const answers = new Map<string, WordAnalysisLine[]>()
  const conflicts = new Map<string, string[]>()
  const noteConflict = (key: string, ...sources: string[]) => {
    conflicts.set(key, [...new Set([...(conflicts.get(key) ?? []), ...sources])])
  }
  let section: string | null = null
  let named = false
  let pending: PendingAnswer | null = null

  let answerHeading = ''
  let unresolved: { keys: string[]; lines: string[] } | undefined
  const finishPending = () => {
    if (unresolved) {
      for (const key of unresolved.keys) noteConflict(key, unresolved.lines.join('\n'))
      unresolved = undefined
    }
    if (pending?.answerLines.length) {
      const { section, sourceNumber, answerLines } = pending
      const key = answerKey(section, sourceNumber)
      const raw = answerLines.map(l => l.text).join('\n')
      const options = targets.get(sourceNumber)?.find(t => t.section === section)?.options
      let complete = answerLines
      if (options && !options.includes(raw) && !answerLines.some(l => l.images.length || l.tables?.length)) {
        const wrapped = raw.replace(/\n/gu, ' ')
        const matches = options.filter(option => option.replace(/\n/gu, ' ') === wrapped)
        if (matches.length > 1) noteConflict(key, raw, ...matches)
        const value = matches.length === 1 ? matches[0] : printedChoiceKey(raw, options)
        if (value !== undefined && value !== raw) {
          complete = value.split('\n').map((text, i) => cloneLine(answerLines[i] ?? answerLines[0]!, text))
        }
      }
      const previous = answers.get(key)
      if (!previous) answers.set(key, complete)
      else if (JSON.stringify(previous.map(l => [l.text, l.images, l.tables])) !==
               JSON.stringify(complete.map(l => [l.text, l.images, l.tables]))) {
        noteConflict(key, previous.map(l => l.text).join('\n'), raw)
      }
    }
    pending = null
  }

  const repeatedAt = repeatedNumbers(lines, definitions)
  for (const [index, sourceLine] of lines.entries()) {
    const line = cloneLine(sourceLine)
    if (!hasLineContent(line)) {
      if (pending?.answerLines.length) pending.answerLines.push(line)
      continue
    }
    const heading = parseSectionHeading(line.text, definitions)
    if (heading) {
      finishPending()
      section = sectionBinding(heading, questions)
      named = hasSectionName(heading.sectionId)
      answerHeading = line.text
      continue
    }

    const numbered = parseTopLevelNumber(line.text)
    if (!numbered && unresolved) {
      unresolved.lines.push(line.text)
      continue
    }
    const pairs = choiceAnswerPairs(line, targets, section, noteConflict, byNumber, warnings)
    if (numbered && pending?.acceptingAnswer && pending.answerLines.length) {
      const current = pending
      const options = targets.get(current.sourceNumber)?.find(t => t.section === current.section)?.options
      const joined = [...current.answerLines.map(l => l.text), line.text].join(' ')
      const continuesOption = options?.some(option => {
        const wrapped = option.replace(/\n/gu, ' ')
        return wrapped === joined || wrapped.startsWith(joined + ' ')
      })
      const owners = (byNumber.get(numbered.number) ?? []).filter(q => section === null || q.sectionId === section)
      const later = repeatedAt.get(index)
      let previousStep: number | undefined
      if (later !== undefined && current.explicitAnswer) {
        for (let i = current.answerLines.length - 1; i >= 0 && previousStep === undefined; i--) {
          previousStep = parseTopLevelNumber(current.answerLines[i]!.text)?.number
        }
      }
      const continuedStep = later !== undefined && current.explicitAnswer && previousStep !== undefined &&
        numbered.number === previousStep + 1 && !/^第/u.test(line.text) && !parseInlineQuestionField(numbered.remainder) &&
        openAnswers.has(answerKey(current.section, current.sourceNumber))
      if (continuedStep && !/^\s*第/u.test(lines[later]!.text) && !parseInlineQuestionField(parseTopLevelNumber(lines[later]!.text)?.remainder ?? '')) {
        const source = [...current.answerLines.map(l => l.text), line.text, lines[later]!.text].join('\n')
        noteConflict(answerKey(current.section, current.sourceNumber), source)
        for (const owner of owners) noteConflict(answerKey(owner.sectionId, numbered.number), source)
      }
      const freeTextContinuation = (continuedStep || !owners.length) && !options &&
        (openAnswers.has(answerKey(current.section, current.sourceNumber)) || !printedChoiceKey(numbered.remainder, []))
      if (freeTextContinuation || continuesOption) {
        if (continuesOption && (pairs.length || owners.some(q => q.section !== 'choice' && q.section !== null))) {
          noteConflict(answerKey(current.section, current.sourceNumber), joined)
          for (const owner of owners) noteConflict(answerKey(owner.sectionId, numbered.number), line.text)
        }
        current.answerLines.push(line)
        continue
      }
    }
    if (pairs.length) {
      for (const pair of pairs) {
        finishPending()
        pending = { section: pair.section, sourceNumber: pair.sourceNumber,
          answerLines: [cloneLine(line, pair.answer, [], pair.answerStart)], acceptingAnswer: true }
      }
      continue
    }

    if (numbered) {
      finishPending()
      if (!byNumber.has(numbered.number)) {
        warnings?.push(`卷末第 ${numbered.number} 题的答案在正文中找不到对应题目：${line.text}`)
        continue
      }
      const resolvedSection = numberedSection(questions, numbered.number, numbered.remainder, section, named)
      if (resolvedSection === undefined) {
        const owners = byNumber.get(numbered.number)!
        const repeated = matchingQuestionSection(owners, numbered.number, numbered.remainder)
        const candidates = named && repeated !== undefined && owners.some(q => q.sectionId === section)
          ? owners.filter(q => q.sectionId === repeated || q.sectionId === section) : owners
        unresolved = { keys: candidates.map(q => answerKey(q.sectionId, numbered.number)),
          lines: named ? [answerHeading, line.text] : [line.text] }
        continue
      }
      pending = {
        section: resolvedSection,
        sourceNumber: numbered.number,
        answerLines: [],
        acceptingAnswer: false,
      }
      const inlineField = parseInlineQuestionField(numbered.remainder)
      if (inlineField?.field === 'answer') {
        pending.acceptingAnswer = true
        pending.explicitAnswer = true
        const content = inlineFieldText(inlineField)
        if (content || line.images.length || line.tables?.length) {
          pending.answerLines.push(cloneInlineFieldLine(line, inlineField, numbered.remainderStart))
        }
      } else if (!inlineField && (
        (numbered.remainder || line.images.length)
        && !isRepeatedQuestionStem(questions, resolvedSection, numbered.number, numbered.remainder)
      )) {
        pending.acceptingAnswer = true
        pending.answerLines.push(cloneLine(line, numbered.remainder, line.images, numbered.remainderStart))
      }
      continue
    }

    if (!pending) continue
    const inlineField = parseInlineQuestionField(line.text)
    if (inlineField?.field === 'answer') {
      if (pending.inExplanation && /^\s*答\s*[：:]/u.test(line.text)) continue
      if (!pending.explicitAnswer) pending.answerLines = []
      pending.explicitAnswer = true
      pending.inExplanation = false
      pending.acceptingAnswer = true
      const content = inlineFieldText(inlineField)
      if (content || line.images.length || line.tables?.length) {
        pending.answerLines.push(cloneInlineFieldLine(line, inlineField, 0))
      }
    } else if (inlineField?.field === 'explanation') {
      pending.acceptingAnswer = false
      pending.inExplanation = true
    } else if (pending.acceptingAnswer) {
      pending.answerLines.push(line)
    }
  }
  finishPending()
  return { answers, conflicts }
}

function parseExplanations(lines: readonly WordAnalysisLine[], questions: readonly RawQuestion[], bodies: readonly RecognizedWordQuestion[], definitions?: readonly QuestionTypeDefinition[]) {
  const normalize = (text: string) => text.normalize('NFC')
  const stems = new Map(questions.map((question, i) => [
    answerKey(question.sectionId, question.sourceNumber ?? 0),
    bodies[i]!.stemLines.every(line => !line.images.length && !line.tables?.length)
      ? normalize(bodies[i]!.stemLines.map(line => line.text).join('\n')) : '',
  ]))
  let explanationStep: number | undefined
  let mayRestateStem = false
  const explanations = new Map<string, WordAnalysisLine[]>()
  let section: string | null = null
  let named = false
  let pending: PendingAnswer | null = null

  const finishPending = () => {
    mayRestateStem = false
    explanationStep = undefined
    if (pending?.answerLines.length) {
      explanations.set(answerKey(pending.section, pending.sourceNumber), pending.answerLines)
    }
    pending = null
  }

  for (const sourceLine of lines) {
    const line = cloneLine(sourceLine)
    if (!hasLineContent(line)) {
      if (pending?.answerLines.length) pending.answerLines.push(line)
      continue
    }
    const heading = parseSectionHeading(line.text, definitions)
    if (heading) {
      finishPending()
      section = sectionBinding(heading, questions)
      named = hasSectionName(heading.sectionId)
      continue
    }

    const numbered = parseTopLevelNumber(line.text)
    if (numbered) {
      if (pending && !/^\s*第/u.test(line.text) && !parseInlineQuestionField(numbered.remainder) &&
          (explanationStep !== undefined && numbered.number === explanationStep + 1 ||
            explanationStep === undefined && numbered.number === 1 && pending.sourceNumber === 1) &&
          !isRepeatedQuestionStem(questions, section, numbered.number, numbered.remainder)) {
        explanationStep = numbered.number
        pending.answerLines.push(line)
        continue
      }
      if (pending && !questions.some(q => q.sourceNumber === numbered.number && (section === null || q.sectionId === section))) {
        pending.answerLines.push(line)
        continue
      }
      finishPending()
      const resolvedSection = numberedSection(questions, numbered.number, numbered.remainder, section, named)
      if (resolvedSection === undefined) continue
      pending = {
        section: resolvedSection,
        sourceNumber: numbered.number,
        answerLines: [],
        acceptingAnswer: true,
      }
      const inlineField = parseInlineQuestionField(numbered.remainder)
      const content = inlineField?.field === 'explanation'
        ? inlineFieldText(inlineField)
        : inlineField ? '' : numbered.remainder
      explanationStep = parseTopLevelNumber(content)?.number ?? (inlineField?.field === 'explanation' && !content ? 0 : undefined)
      mayRestateStem = !inlineField
      if ((!inlineField || inlineField.field === 'explanation') && (content || line.images.length || line.tables?.length)) {
        pending.answerLines.push(
          inlineField?.field === 'explanation'
            ? cloneInlineFieldLine(line, inlineField, numbered.remainderStart)
            : cloneLine(line, content, line.images, numbered.remainderStart),
        )
      }
      continue
    }

    if (!pending) continue
    const inlineField = parseInlineQuestionField(line.text)
    if (inlineField?.field === 'explanation') {
      if (mayRestateStem) {
        const stem = stems.get(answerKey(pending.section, pending.sourceNumber))
        let prefix = ''
        for (const [i, line] of pending.answerLines.entries()) {
          if (!stem || line.images.length || line.tables?.length) break
          prefix += (i ? '\n' : '') + normalize(line.text)
          if (!stem.startsWith(prefix)) break
          if (prefix === stem) { pending.answerLines = pending.answerLines.slice(i + 1); break }
        }
      }
      mayRestateStem = false
      const content = inlineFieldText(inlineField)
      explanationStep = parseTopLevelNumber(content)?.number ?? (!content ? 0 : undefined)
      if (content || line.images.length || line.tables?.length) {
        pending.answerLines.push(cloneInlineFieldLine(line, inlineField, 0))
      }
    } else if (!inlineField) {
      pending.answerLines.push(line)
    }
  }
  finishPending()
  return explanations
}

function buildQuestion(raw: RawQuestion, exported: boolean): RecognizedWordQuestion {
  const stemLines: WordAnalysisLine[] = []
  const optionEntries: Array<{ label: string; lines: WordAnalysisLine[] }> = []
  const inlineAnswerLines: WordAnalysisLine[] = []
  const inlineExplanationLines: WordAnalysisLine[] = []
  let inlineSection: 'answer' | 'explanation' | null = null
  const firstFieldIndex = raw.lines.findIndex((line) => parseInlineQuestionField(line.text))
  const optionsStart = (raw.section === 'choice' || raw.section === 'true_false' || raw.section === null) ? optionsAfterPrintedKey(raw.lines, firstFieldIndex) : -1
  const questionBodyLines = optionsStart >= 0 ? raw.lines.filter((_, i) => i !== firstFieldIndex)
    : firstFieldIndex < 0 ? raw.lines : raw.lines.slice(0, firstFieldIndex)
  // A fill-in question may contain a small A-D choice inside one subquestion.
  // Its choices belong to the whole stem; exporting them as the question's
  // options would drop the other blanks when the item is saved as fill-in.
  const stemParts: string[] = []
  for (const line of questionBodyLines) {
    const first = optionMarkers(line.text)[0]
    stemParts.push(first ? line.text.slice(0, first.markerStart) : line.text)
    if (first) break
  }
  const stemBeforeChoices = stemParts.join('\n')
  const hasMultipleBlanks = (stemBeforeChoices.match(/_{2,}/gu) ?? []).length >= 2
  const subquestions = questionBodyLines.some(line => /^\s*[（(]\s*\d+[)）]/u.test(line.text))
  const hasChoiceInstruction = /选[择出]|正确[的项组]|哪[个项]/u.test(stemBeforeChoices)
  const parseOptions = (raw.section === 'choice' || raw.section === 'true_false' || raw.section === null)
    && !(raw.section === null && hasMultipleBlanks && (subquestions || (optionsStart < 0 && !hasChoiceInstruction)))
  let returnedToStem = false
  let nextLabel: string | undefined
  const following = new Map<WordAnalysisLine, string | undefined>()
  for (const line of [...questionBodyLines].reverse()) {
    following.set(line, nextLabel)
    const start = /^\s*([A-ZＡ-Ｚ])\s*[.．、:：)）]/iu.exec(line.text)
    if (start) nextLabel = normalizedLetter(start[1]!)
  }

  for (const [lineIndex, line] of raw.lines.entries()) {
    if (lineIndex === optionsStart) inlineSection = null
    // A concluding "答：" inside 【解答】 is part of the worked solution. It
    // must not switch the remaining solution back into the answer field.
    const solutionConclusion: boolean = inlineSection === 'explanation' && /^\s*答\s*[：:]/u.test(line.text)
    const inlineField: InlineQuestionFieldMarker | null = solutionConclusion
      ? null : parseInlineQuestionField(line.text)
    if (inlineField) {
      inlineSection = inlineField.field
      const content = inlineFieldText(inlineField)
      const target = inlineField.field === 'answer' ? inlineAnswerLines : inlineExplanationLines
      if (content || line.images.length || line.tables?.length) {
        target.push(cloneInlineFieldLine(line, inlineField, 0))
      }
      continue
    }

    if (inlineSection) {
      const target = inlineSection === 'answer' ? inlineAnswerLines : inlineExplanationLines
      target.push(cloneLine(line))
      continue
    }

    const last = optionEntries.at(-1)
    if (last && /^\s*(?:附[图表]|下[图表]|资料|材料|[图表]\s*\d*)[（(：:\s].*(?:共同|共用|通用|均参照|各选项|各项)/u.test(line.text)) returnedToStem = true
    if (last && /^\s*[（(]\s*\d{1,2}\s*[）)]/u.test(line.text) && !following.get(line) &&
        !/^\s*[（(]\s*\d{1,2}\s*[）)]\s*本(?:选)?项/u.test(line.text) && !last.lines.some(part => /本(?:选)?项.{0,15}(?:规定|条件|要求|条款)|(?:步骤|分.{0,4}步|如下|以下|[：:])\s*$/u.test(part.text))) returnedToStem = true
    const split = parseOptions ? splitOptionLine(line, last?.label, following.get(line)) : null
    if (split && returnedToStem && last && split.options[0]?.label === String.fromCharCode(last.label.charCodeAt(0) + 1)) returnedToStem = false
    if (!split || returnedToStem) {
      if (optionEntries.length && !returnedToStem) {
        optionEntries[optionEntries.length - 1]?.lines.push(cloneLine(line))
      }
      else stemLines.push(cloneLine(line))
      continue
    }

    if (split.prefix || split.prefixImages.length) {
      const owner = optionEntries.at(-1)?.lines ?? stemLines
      owner.push(cloneLine(line, split.prefix, split.prefixImages, line.text.length - line.text.trimStart().length))
    }
    for (const option of split.options) {
      optionEntries.push({ label: option.label, lines: [option.line] })
    }
  }

  const repeatedLabels = new Set(optionEntries.map(entry => entry.label)).size !== optionEntries.length
  if (!repeatedLabels) optionEntries.sort((left, right) => left.label.localeCompare(right.label))
  let options = optionEntries.map(entry => entry.lines)
  const hasStemImage = stemLines.some((line) => line.images.length)
  const hasTextOptions = options.some((option) => option.some((line) => line.text.trim()))
  const hasOptionImages = options.some((option) => option.some((line) => line.images.length))
  if (raw.section === 'choice' && hasStemImage && !hasTextOptions && !hasOptionImages) {
    const paragraphIndex = stemLines[0]?.paragraphIndex ?? raw.lines[0]?.paragraphIndex ?? -1
    options = ['A', 'B', 'C', 'D'].map((label) => [{
      paragraphIndex,
      text: `见题干图片中的 ${label} 项`,
      images: [],
    }])
  }

  const answerLines = withoutEmptyExportPlaceholder(inlineAnswerLines, exported)
  const explanationLines = withoutEmptyExportPlaceholder(inlineExplanationLines, exported)
  return {
    section: raw.section,
    sourceNumber: raw.sourceNumber,
    type: inferType(raw, stemLines, options, answerLines),
    stemLines,
    options,
    ...(repeatedLabels ? { answerReviewRequired: true } : {}),
    ...(optionEntries.some((entry, i) => entry.label !== String.fromCharCode(65 + i))
      ? { sourceOptionLabels: optionEntries.map(entry => entry.label) } : {}),
    answerLines,
    explanationLines,
    unknownTypeName: raw.unknownTypeName,
    suggestedBehavior: raw.unknownTypeName
      ? (options.length >= 2 ? 'single_choice' : raw.section === 'fill_blank' ? 'fill_blank' : 'open_response')
      : null,
  }
}

export function recognizeWordQuestions(
  lines: readonly WordAnalysisLine[],
  definitions?: readonly QuestionTypeDefinition[],
  warnings?: string[],
): RecognizedWordQuestion[] {
  const normalizedLines = lines
    .map((line) => cloneLine(line))

  // The old export printed missing fields as text in its standard section layout.
  const exported = normalizedLines.some(l => /^.+、.+：本题共\d+个小题(?:，每小题\s*分。共\s*分。|$)/u.test(l.text) &&
    (l.text.includes(' / ') || l.text.includes('每小题')))
  const firstSection = new Map<string, number>()
  const firstNumber = new Map<number, number>()
  const firstStem = new Map<number, Map<string, number>>()
  for (const [i, line] of normalizedLines.entries()) {
    const section = parseSectionHeading(line.text, definitions)
    if (section && !firstSection.has(section.sectionId)) firstSection.set(section.sectionId, i)
    const n = parseTopLevelNumber(line.text)
    if (!n) continue
    if (!firstNumber.has(n.number)) firstNumber.set(n.number, i)
    const stems = firstStem.get(n.number) ?? new Map<string, number>()
    if (!stems.has(n.remainder)) stems.set(n.remainder, i)
    firstStem.set(n.number, stems)
  }
  function chapterStart(pattern: RegExp) {
    return normalizedLines.findIndex((line, i) => {
      if (!pattern.test(line.text)) return false
      if (!/^\s*(参考答案|解析)\s*[:：]?\s*$/u.test(line.text)) return true
      let matched = false
      let proseBeforeNumber = false
      let paperPreamble = false
      let extendsPastBody = false
      let numberedSeen = false
      let sectionAhead: SectionHeading | null = null
      for (let j = i + 1; j < normalizedLines.length; j++) {
        const next = normalizedLines[j]!.text
        if (!next.trim()) continue
        if (answerHeadingPattern.test(next) || explanationHeadingPattern.test(next)) {
          if (pattern.test(next) && !/^\s*(?:解析|参考答案)\s*[:：]?\s*$/u.test(next)) return false
          if (/^\s*(?:解析|参考答案)\s*[:：]?\s*$/u.test(next) && extendsPastBody) return false
          break
        }
        const heading = parseSectionHeading(next, definitions)
        if (heading) {
          if (!proseBeforeNumber && !numberedSeen) sectionAhead = heading
          continue
        }
        const numbered = parseTopLevelNumber(next)
        if (!numbered) {
          if (!numberedSeen) {
            proseBeforeNumber = true
            paperPreamble ||= /^\s*(?:(?:以下|下面|下列|说明[：:])\s*)?(?:本卷|全卷|各(?:小)?题|每(?:一|道|小)?题|逐题)/u.test(next)
          }
          continue
        }
        numberedSeen = true
        const known = (firstNumber.get(numbered.number) ?? Infinity) < i
        const repeated = (firstStem.get(numbered.number)?.get(numbered.remainder) ?? Infinity) < i
        const namedQuestion = /^\s*第/u.test(next) && !repeated && !parseInlineQuestionField(numbered.remainder) &&
          (!known || /[?？]$/u.test(numbered.remainder) || (proseBeforeNumber && looksLikeNewQuestion(numbered, normalizedLines, j, definitions)))
        const newWrittenSection = !!sectionAhead && sectionAhead.section !== 'choice' && (firstSection.get(sectionAhead.sectionId) ?? Infinity) > i
        if (sectionAhead && !repeated && !parseInlineQuestionField(numbered.remainder) &&
            (optionMarkers(numbered.remainder).length || /[?？]$/u.test(numbered.remainder) ||
              looksLikeNewQuestion(numbered, normalizedLines, j, definitions, newWrittenSection))) return false
        if (sectionAhead && known) return true
        if (namedQuestion || (!known && looksLikeNewQuestion(numbered, normalizedLines, j, definitions))) return false
        if (repeated || known && parseInlineQuestionField(numbered.remainder)) return true
        if (known) matched = true
        else extendsPastBody = true
      }
      if (!matched || extendsPastBody && (proseBeforeNumber || /[:：]\s*$/u.test(line.text))) return false
      if (proseBeforeNumber && !paperPreamble) {
        // Numbered steps can coincide with every printed question number. If only
        // the final written question needs this field, keep its introductory paragraph.
        const body = parseBody(normalizedLines.slice(0, i), definitions)
        const last = body.at(-1)
        const field = pattern === answerHeadingPattern ? 'answer' : 'explanation'
        const hasField = (q: RawQuestion) => q.lines.some(l => parseInlineQuestionField(l.text)?.field === field)
        if (last && (!last.section || ['short_answer', 'case_analysis', 'application'].includes(last.section)) &&
            !hasField(last) && body.slice(0, -1).every(hasField)) return false
      }
      return true
    })
  }
  const answerHeadingIndex = chapterStart(answerHeadingPattern)
  const explanationHeadingIndex = chapterStart(explanationHeadingPattern)
  const supplementalHeadingIndices = [answerHeadingIndex, explanationHeadingIndex].filter((index) => index >= 0)
  const bodyEnd = supplementalHeadingIndices.length ? Math.min(...supplementalHeadingIndices) : normalizedLines.length
  let bodyLines = normalizedLines.slice(0, bodyEnd)
  // Some printed papers repeat their title immediately before the answer
  // chapter. That title belongs to neither the last question nor its answer.
  if (answerHeadingIndex >= 0 && bodyLines.length > 1
    && bodyLines[bodyLines.length - 1]?.text === normalizedLines[0]?.text) {
    bodyLines = bodyLines.slice(0, -1)
  }
  const answerEnd = explanationHeadingIndex > answerHeadingIndex
    ? explanationHeadingIndex
    : normalizedLines.length
  const answerLines = answerHeadingIndex >= 0
    ? normalizedLines.slice(answerHeadingIndex + 1, answerEnd)
    : []
  const explanationEnd = answerHeadingIndex > explanationHeadingIndex
    ? answerHeadingIndex
    : normalizedLines.length
  const explanationLines = explanationHeadingIndex >= 0
    ? normalizedLines.slice(explanationHeadingIndex + 1, explanationEnd)
    : []
  const rawQuestions = parseBody(bodyLines, definitions, answerLines)
  const bodies = rawQuestions.map(raw => buildQuestion(raw, exported))
  const { answers, conflicts } = parseAnswers(answerLines, rawQuestions, bodies, definitions, warnings)
  const explanations = parseExplanations(explanationLines, rawQuestions, bodies, definitions)
  // A worked-answer chapter often repeats each numbered question before
  // 【答案】【分析】【解答】. Keep the original paper's stem and options, and take
  // only the annotated answer and explanation from its matching block.
  if (answerHeadingIndex >= 0) {
    for (const answerBlock of parseBody(answerLines, definitions)) {
      if (answerBlock.sourceNumber === null
        || !answerBlock.lines.some((line) => parseInlineQuestionField(line.text))) continue
      const heading = answerBlock.section && answerBlock.sectionId
        ? sectionBinding({ ...answerBlock, section: answerBlock.section, sectionId: answerBlock.sectionId }, rawQuestions)
        : null
      const bound = numberedSection(rawQuestions, answerBlock.sourceNumber, answerBlock.lines[0]?.text ?? '', heading, hasSectionName(answerBlock.sectionId))
      const matches = rawQuestions.filter((question) => question.sourceNumber === answerBlock.sourceNumber && question.sectionId === bound)
      if (matches.length !== 1) continue
      const original = matches[0]
      if (!original) continue
      const annotated = buildQuestion(answerBlock, exported)
      const key = answerKey(original.sectionId, answerBlock.sourceNumber)
      if (annotated.answerLines.length && !conflicts.has(key) && !answers.has(key)) answers.set(key, annotated.answerLines)
      if (annotated.explanationLines.length) explanations.set(key, annotated.explanationLines)
    }
  }
  const numberCounts = new Map<string, number>()
  for (const raw of rawQuestions) {
    if (raw.sourceNumber === null) continue
    const key = answerKey(raw.sectionId, raw.sourceNumber)
    numberCounts.set(key, (numberCounts.get(key) ?? 0) + 1)
  }
  return rawQuestions.map((question, index) => {
    const recognized = bodies[index]!
    if (question.sourceNumber !== null) {
      const key = answerKey(question.sectionId, question.sourceNumber)
      const ambiguousNumber = (numberCounts.get(key) ?? 0) > 1
      const supplement = withoutEmptyExportPlaceholder(answers.get(key) ?? [], exported)
      if (!ambiguousNumber && supplement.length && recognized.answerLines.length && !equivalentAnswers(recognized.answerLines, supplement, recognized)) {
        conflicts.set(key, [...new Set([...(conflicts.get(key) ?? []), ...[recognized.answerLines, supplement].map(lines => lines.map(l => l.text).join('\n'))])])
      }
      if (ambiguousNumber && supplement.length) {
        const raw = supplement.map(line => line.text).join('\n')
        conflicts.set(key, [...new Set([...(conflicts.get(key) ?? []), raw])])
      }
      if (ambiguousNumber && !recognized.answerLines.length) recognized.answerReviewRequired = true
      if (!ambiguousNumber && !recognized.answerLines.length) {
        recognized.answerLines = supplement
        recognized.type = inferType(question, recognized.stemLines, recognized.options, recognized.answerLines)
      }
      if (!ambiguousNumber && !recognized.explanationLines.length) recognized.explanationLines = withoutEmptyExportPlaceholder(explanations.get(key) ?? [], exported)
      if (conflicts.has(key)) {
        const inline = recognized.answerLines.map(line => line.text).join('\n')
        recognized.answerLines = []
        recognized.answerReviewRequired = true
        recognized.sourceAnswers = [...new Set([...conflicts.get(key)!, ...(inline ? [inline] : [])])]
      }
    }
    if (question.explicitType && !recognized.unknownTypeName) {
      recognized.suggestedBehavior = questionTypeBehavior(question.explicitType, definitions)
    }
    const instruction = stemChoiceType(recognized.stemLines.map(l => l.text).join('\n'))
    const specified = question.explicitType && questionTypeBehavior(question.explicitType, definitions)
    const contradictory = instruction === 'conflict' || (!!instruction && !!specified && specified !== instruction)
    if (recognized.options.length >= 2 && (contradictory || (!specified && !instruction && recognized.type === 'single_choice'))) {
      const text = recognized.answerLines.map(line => line.text).join('\n').trim()
      const positions = choiceAnswerPositions(text, recognized.options.length)
      if (contradictory || (/[\s/]/u.test(text) && new Set(positions).size > 1 &&
          wordLiteralIndex(text, () => recognized.options.map(lines => lines.map(l => l.text).join('\n').trim())) >= 0)) {
        recognized.answerReviewRequired = true
        recognized.sourceAnswers = [text]
        recognized.answerLines = []
      }
    }
    if (exported && !normalizedLines[0]?.markedExport &&
        [recognized.answerLines, recognized.explanationLines].some(field => field.length === 1 &&
          emptyExportFieldPattern.test(field[0]!.text.trim().normalize('NFKC')))) {
      recognized.answerReviewRequired = true
      warnings?.push('第 ' + (question.sourceNumber ?? index + 1) + ' 题出现旧版导出占位文字，请对照原卷确认答案和解析。')
    }
    const labels = recognized.sourceOptionLabels
    if (labels && recognized.answerLines.length && !recognized.answerLines.some(line => line.images.length || line.tables?.length)) {
      const text = recognized.answerLines.map(line => line.text).join('\n').trim()
      const options = () => recognized.options.map(lines => lines.map(line => line.text).join('\n').trim())
      const single = questionTypeBehavior(recognized.type, definitions) === 'single_choice'
      const positions = choiceAnswerPositions(text, Math.max(...labels.map(label => label.charCodeAt(0) - 64)))
      if (positions && !(single && wordLiteralIndex(text, options) >= 0)) {
        const mapped = positions.map(i => labels.indexOf(String.fromCharCode(65 + i)))
        if (mapped.some(i => i >= 0 && labels.lastIndexOf(labels[i]!) !== i)) {
          recognized.sourceAnswers = [text]
          recognized.answerLines = []
          recognized.answerReviewRequired = true
        } else if (mapped.includes(-1) || new Set(mapped).size !== mapped.length) recognized.answerReviewRequired = true
        else {
          recognized.answerLines = [cloneLine(recognized.answerLines[0]!, choiceAnswerFromPositions(mapped))]
          if (!question.explicitType && mapped.length > 1) recognized.type = 'multiple_choice'
        }
      }
    }
    const count = requestedChoiceCount(recognized.stemLines.map(l => l.text).join('\n'))
    if (count && recognized.options.length && recognized.answerLines.length) {
      const key = recognized.answerLines.map(l => l.text).join('\n')
      const literal = count === 1 && questionTypeBehavior(recognized.type, definitions) === 'single_choice'
        && uniqueChoiceIndex(recognized.options.map(lines => lines.map(line => line.text).join('\n').trim()), key.trim()) >= 0
      if (!literal && new Set(choiceAnswerPositions(key, recognized.options.length)).size !== count) {
        recognized.sourceAnswers = [key]
        recognized.answerReviewRequired = true
        recognized.answerLines = []
      }
    }
    return recognized
  })
}

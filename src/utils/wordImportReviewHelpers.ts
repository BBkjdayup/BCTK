import type {
  DocxAnalysis,
  DocxFormulaOccurrence,
  DocxImageOccurrence,
  DocxTableOccurrence,
  ExcelImportAnalysis,
  ExcelTagSource,
  QuestionDuplicateBatchItemResult,
  QuestionDuplicateBatchResult,
  QuestionDuplicateCandidate,
  QuestionDuplicateCheck,
  QuestionResourceRef,
  QuestionType,
  QuestionTypeBehavior,
  QuestionTypeDefinition,
  RichContent,
  Subject,
  Tag,
} from '../types/domain'
import { clonePlain } from './clonePlain'
import { escapeHtml } from './formatters'
import { identicalLearnerOptions } from './miniProgramPaper'
import { buildWordAnalysisLines } from './wordImportAnalysis'
import { recognizeWordQuestions } from './wordImportRecognition'
import { buildWordImportRichContent } from './wordImportRichContent'
import { hasMeaningfulRichContent } from './richContent'
import { reconcileQuestionResourceRefs } from './questionResourceRefs'
import {
  legacyTagCuts,
  legacyTagGroups,
  normalizeExcelImportRow,
  suggestedExcelTypeBehavior,
} from './excelImport'
import {
  choiceKeyError,
  judgmentChoicePosition,
  judgmentValue,
  plainJudgmentValue,
  remapChoiceAnswer,
  uniqueChoiceIndex,
} from './choiceAnswer'
import {
  effectiveQuestionTypes,
  isChoiceQuestionType,
  questionTypeBehavior,
} from './questionTypes'
import type { WordImportDuplicateScanPhase } from './wordImportBatch'

export type ImportStatus = 'ok' | 'warning' | 'error'
export type DuplicateAction = 'skip' | 'overwrite' | 'keep'
export type ImportExecutionPhase =
  | 'idle'
  | 'checking'
  | 'resolving'
  | 'overwriting'
  | 'creating'
  | 'refreshing'
  | 'preserving'
  | 'stopping'

/** 批量写入超时重试后结果仍无法确认时抛出的异常，用于立刻阻断后续批次 */
export class ImportWriteUncertainError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'ImportWriteUncertainError'
  }
}

export interface ImportItem {
  sourceOptionText?: string
  legacyTagText?: string
  fieldColumnReview?: string
  tagColumnReview?: string
  tagSources?: ExcelTagSource[]
  id: string
  ordinal: number
  selected: boolean
  type: QuestionType
  stem: RichContent
  options: RichContent[]
  optionIds: string[]
  answer: RichContent
  answerReviewRequired?: boolean
  excelAnswerColumnReviewRequired?: boolean
  explanation: RichContent
  subjectId: string
  chapterId: string
  unitId?: string | null
  unresolvedUnitName?: string | null
  tagIds: string[]
  resourceRefs: QuestionResourceRef[]
  status: ImportStatus
  diagnostic?: string
  duplicateKind: 'none' | 'exact' | 'suspected'
  duplicateCandidate: QuestionDuplicateCandidate | null
  duplicateAction?: DuplicateAction
  duplicateChecking: boolean
  duplicateNeedsCheck: boolean
  duplicateCheckError?: string
  detectedUnknownTypeName?: string | null
  suggestedBehavior?: QuestionTypeBehavior | null
  pendingTagNames?: string[]
  sourceRowNumber?: number
}

export interface UnknownTypeDecision {
  name: string
  count: number
  action: 'create' | 'map'
  behavior: QuestionTypeBehavior
  defaultOptionsText: string
  mapTo: QuestionType
}

export interface SelectedImportFile {
  name: string
  size: number
  path?: string
  kind: 'docx' | 'xlsx'
}

export interface UnknownTagDecision {
  name: string
  count: number
  create: boolean
}

export interface LegacyTagChoice {
  name: string
  split: boolean | 'custom'
  cuts?: number[]
}

export const CURRENT_WORD_IMPORT_PARSER_VERSION = 'w1-ooxml-images-formulas-tables-28'
export const CURRENT_EXCEL_IMPORT_PARSER_VERSION = 'xlsx-text-v23'
/** 覆盖末行歧义、保留标签槽位与未决来源题型的旧草稿核对版本号 */
export const CHOICE_ANSWER_REVIEW_VERSION = 21

export const DUPLICATE_BATCH_SIZE = 100
export const DUPLICATE_BATCH_TIMEOUT_MS = 30_000
export const IMPORT_SAVE_BATCH_SIZE = 100
export const IMPORT_WRITE_TIMEOUT_MS = 60_000
export const IMPORT_REFRESH_TIMEOUT_MS = 15_000
export const IMPORT_DRAFT_TIMEOUT_MS = 15_000
export const MAX_WORD_IMPORT_ITEMS = 5_000

export const duplicateActionLabels: Record<DuplicateAction, string> = {
  skip: '跳过此题',
  overwrite: '覆盖原题',
  keep: '继续保留',
}

/** 将纯文本按换行切分为段落富文本 */
export function createPlainRichContent(text: string): RichContent {
  return {
    schemaVersion: 1,
    html: text.split(/\r?\n/).map((line) => `<p>${escapeHtml(line) || '<br>'}</p>`).join(''),
    plainText: text,
  }
}

/** 将 Excel 选项纯文本转换为单段落换行富文本 */
export function excelOptionContent(text: string): RichContent {
  return {
    schemaVersion: 1,
    html: `<p>${escapeHtml(text).replace(/\r\n?|\n/gu, '<br>')}</p>`,
    plainText: text,
  }
}

/** 构造默认的待查重状态 */
export function emptyDuplicateState() {
  return {
    duplicateKind: 'none' as const,
    duplicateCandidate: null,
    duplicateChecking: false,
    duplicateNeedsCheck: true,
  }
}

/** 补齐并同步选项 ID 数组长度，确保与 `item.options` 一一对应 */
export function ensureImportItemOptionIds(item: ImportItem) {
  while (item.optionIds.length < item.options.length) item.optionIds.push(crypto.randomUUID())
  if (item.optionIds.length > item.options.length) item.optionIds.splice(item.options.length)
  for (let index = 0; index < item.optionIds.length; index += 1) {
    if (!item.optionIds[index]) item.optionIds[index] = crypto.randomUUID()
  }
}

/** 收集并规范化当前导入项的有效受管图片资源引用 */
export function activeImportItemResourceRefs(item: ImportItem): QuestionResourceRef[] {
  ensureImportItemOptionIds(item)
  return reconcileQuestionResourceRefs(item.resourceRefs, {
    stem: item.stem,
    options: item.options.map((content, index) => ({
      id: item.optionIds[index]!,
      content,
    })),
    answer: item.answer,
    explanation: item.explanation,
  })
}

/** 校验单道导入题的必填项、分类合法性、选项唯一性与答案格式 */
export function validateImportItem(
  item: ImportItem,
  questionTypes: QuestionTypeDefinition[],
  subjects: Subject[],
): string | null {
  const needsOptions = isChoiceQuestionType(item.type, questionTypes)
  if (item.detectedUnknownTypeName) return '请先确认来源题型。'
  if (item.fieldColumnReview) return '请对照来源列补全字段，再确认本题。'
  if (item.tagColumnReview) return '标签来源需核对，请确认本题标签。'
  if (item.legacyTagText) return '请先确认旧表中含顿号的标签应如何关联。'
  if (!item.type || !hasMeaningfulRichContent(item.stem)) return '题型和题干均为必填项。'
  if (item.answerReviewRequired && !hasMeaningfulRichContent(item.answer)) {
    return '请对照原题核对答案，并填写确认后的完整答案。'
  }
  if (!hasMeaningfulRichContent(item.answer)) {
    return '题目已识别，但源文档没有提供答案；请人工补充答案后再写入题库。'
  }
  if (!item.subjectId || !item.chapterId) return '请为题目选择学科和章节。'
  if (item.unresolvedUnitName) {
    return `单元“${item.unresolvedUnitName}”不在当前章节下，请重新选择单元或清除单元限制。`
  }
  const chapter = subjects
    .find((subject) => subject.id === item.subjectId)
    ?.chapters.find((entry) => entry.id === item.chapterId)
  if (item.unitId && !chapter?.units?.some((unit) => unit.id === item.unitId)) {
    return '所选单元不存在或不属于当前章节。'
  }
  if (needsOptions && (item.options.length < 2 || item.options.some((option) => !hasMeaningfulRichContent(option)))) {
    return '请补全或移除空选项，并保留至少两个非空选项。'
  }
  if (needsOptions && identicalLearnerOptions(item.options)) {
    return '有选项显示相同，请对照原卷补全区别后再导入。'
  }
  const judgment = item.type === 'true_false' ? plainJudgmentValue(item.answer) : undefined
  if (item.type === 'true_false' && judgmentChoicePosition(item.answer, item.options) < 0) {
    return '判断题文字答案未能唯一匹配当前选项，请按原题选择一个答案字母。'
  }
  if (needsOptions && !judgment) {
    const error = choiceKeyError(
      item.answer,
      item.options,
      questionTypeBehavior(item.type, questionTypes) === 'single_choice',
    )
    if (error) return error
  }
  if (item.answerReviewRequired) {
    return needsOptions ? '请对照原题核对答案及对应选项。' : '请对照原题核对答案。'
  }
  return null
}

/** 根据内容校验与查重状态刷新导入项状态徽标与诊断提示 */
export function refreshImportItemStatus(
  item: ImportItem,
  questionTypes: QuestionTypeDefinition[],
  subjects: Subject[],
): boolean {
  const validationError = validateImportItem(item, questionTypes, subjects)
  if (validationError) {
    item.status = 'error'
    item.diagnostic = validationError
    return false
  }
  if (item.duplicateChecking) {
    item.status = 'warning'
    item.diagnostic = '正在与本地题库进行重复内容检查…'
    return false
  }
  if (item.duplicateCheckError) {
    item.status = 'warning'
    item.diagnostic = item.duplicateCheckError
    return false
  }
  if (item.duplicateNeedsCheck) {
    item.status = 'warning'
    item.diagnostic = '内容已准备好，正在等待重复题检查。'
    return false
  }
  if (item.duplicateKind !== 'none' && !item.duplicateAction) {
    item.status = 'warning'
    item.diagnostic = `检测到${item.duplicateKind === 'exact' ? '完全重复' : '疑似重复'}题目，请先选择处理方式。`
    return false
  }
  item.status = 'ok'
  item.diagnostic = undefined
  return true
}

/** 按用户选择的切分方式计算旧版顿号标签的实际名称列表 */
export function resolveChosenLegacyTagNames(choice: LegacyTagChoice, tags: Tag[]): string[] {
  const parts = choice.name.split('、').map((part) => part.trim())
  if (choice.split === true) return parts.filter(Boolean)
  if (choice.split !== 'custom') return legacyTagGroups(choice.name, tags)
  const groups: string[] = []
  for (const [index, part] of parts.entries()) {
    if (index === 0 || choice.cuts?.includes(index)) groups.push(part)
    else groups[groups.length - 1] += '、' + part
  }
  return groups.filter(Boolean).map((name) => {
    const existing = legacyTagGroups(name, tags)
    return existing.length === 1 && existing[0]!.split('、').length === name.split('、').length
      ? existing[0]!
      : name
  })
}

/** 校验标签名称是否超过 50 个 Unicode 字符上限 */
export function isImportTagNameTooLong(name: string): boolean {
  return [...name.trim().normalize('NFKC')].length > 50
}

/** 恢复草稿时根据未知题型名称、回退题型与保留的选项数量推断默认作答结构 */
export function inferRecoveredUnknownTypeBehavior(
  unknownTypeName: string,
  payloadType: QuestionType,
  optionCount: number,
  questionTypes: QuestionTypeDefinition[],
): QuestionTypeBehavior {
  const fromName = suggestedExcelTypeBehavior(unknownTypeName)
  if (fromName !== 'open_response') return fromName
  if (optionCount >= 2) {
    return questionTypeBehavior(payloadType, questionTypes) === 'multiple_choice'
      ? 'multiple_choice'
      : 'single_choice'
  }
  return questionTypeBehavior(payloadType, questionTypes) === 'fill_blank'
    ? 'fill_blank'
    : 'open_response'
}

/** 移除选择题指定选项并同步重映射字母答案与资源引用 */
export function removeImportItemOption(
  item: ImportItem,
  index: number,
  questionTypes: QuestionTypeDefinition[],
) {
  ensureImportItemOptionIds(item)
  const before = item.optionIds.map((id, position) => ({ id, content: item.options[position]! }))
  const removedOptionId = item.optionIds[index]
  item.options.splice(index, 1)
  item.optionIds.splice(index, 1)
  if (removedOptionId) {
    item.resourceRefs = item.resourceRefs.filter((entry) => entry.optionId !== removedOptionId)
  }
  if (!item.answerReviewRequired) {
    const remapped = remapChoiceAnswer(
      before,
      item.optionIds.map((id) => ({ id })),
      item.answer,
      questionTypeBehavior(item.type, questionTypes) === 'single_choice',
    )
    item.answer = remapped.answer
    item.answerReviewRequired = remapped.reviewRequired
  }
}

/** 切换题型时按新题型结构重整选项列表、选项 ID 与判断题极性答案 */
export function applyImportItemTypeChange(
  item: ImportItem,
  questionTypes: QuestionTypeDefinition[],
  sourceKind: 'docx' | 'xlsx' | undefined,
) {
  if (!isChoiceQuestionType(item.type, questionTypes)) {
    if (sourceKind === 'xlsx' && !item.excelAnswerColumnReviewRequired) {
      item.answerReviewRequired = false
    }
    item.options = []
    item.optionIds = []
    item.resourceRefs = item.resourceRefs.filter((entry) => entry.contentSlot !== 'option')
  } else if (item.type === 'true_false') {
    const configured = questionTypes.find((definition) => definition.code === item.type)?.defaultOptions
    const defaults = configured?.length ? configured : ['正确', '错误']
    ensureImportItemOptionIds(item)
    const before = item.optionIds.map((id, index) => ({ id, content: item.options[index]! }))
    const polarities = item.options.map(plainJudgmentValue)
    const targets = defaults.map(judgmentValue)
    const optionIds = targets.map((polarity, position) => {
      const index = uniqueChoiceIndex(polarities, polarity)
      return index >= 0 && uniqueChoiceIndex(targets, polarity) === position
        ? item.optionIds[index]!
        : crypto.randomUUID()
    })
    const textualAnswer = plainJudgmentValue(item.answer)
    if (textualAnswer && uniqueChoiceIndex(targets, textualAnswer) < 0) {
      item.answerReviewRequired = true
    } else if (!item.answerReviewRequired && !textualAnswer) {
      const remapped = remapChoiceAnswer(before, optionIds.map((id) => ({ id })), item.answer, true)
      item.answer = remapped.answer
      item.answerReviewRequired = remapped.reviewRequired
    }
    item.options = defaults.map(createPlainRichContent)
    item.optionIds = optionIds
    item.resourceRefs = item.resourceRefs.filter((ref) => ref.contentSlot !== 'option')
  } else if (item.options.length < 2) {
    item.options = [createPlainRichContent(''), createPlainRichContent('')]
    item.optionIds = [crypto.randomUUID(), crypto.randomUUID()]
  } else {
    ensureImportItemOptionIds(item)
  }
}

/** 汇总识别完成后需要弹窗确认的新题型、旧顿号标签与新标签清单 */
export function buildPostRecognitionDecisions(
  items: ImportItem[],
  typeOptions: QuestionTypeDefinition[],
  tags: Tag[],
): {
  unknownTypeDecisions: UnknownTypeDecision[]
  legacyTagChoices: LegacyTagChoice[]
  unknownTagDecisions: UnknownTagDecision[]
} {
  const unknownGroups = new Map<string, ImportItem[]>()
  for (const item of items) {
    if (!item.detectedUnknownTypeName) continue
    const group = unknownGroups.get(item.detectedUnknownTypeName) ?? []
    group.push(item)
    unknownGroups.set(item.detectedUnknownTypeName, group)
  }
  const unknownTypeDecisions: UnknownTypeDecision[] = [...unknownGroups.entries()].map(([name, group]) => {
    const behavior = group[0]?.suggestedBehavior ?? 'open_response'
    const mapped = typeOptions.find((definition) => definition.behavior === behavior) ?? typeOptions[0]
    return {
      name,
      count: group.length,
      action: 'create',
      behavior,
      defaultOptionsText: /判断|是非|正误/u.test(name) ? '正确\n错误' : '',
      mapTo: mapped?.code ?? 'short_answer',
    }
  })

  const legacyNames = new Set(items.flatMap((item) => (item.legacyTagText ? [item.legacyTagText] : [])))
  const legacyTagChoices: LegacyTagChoice[] = [...legacyNames].map((name) => {
    if (name.split('、').length < 3) return { name, split: false }
    return { name, split: false, cuts: legacyTagCuts(name, tags) }
  })

  const unknownTags = new Map<string, { name: string; count: number }>()
  for (const item of items) {
    for (const name of item.pendingTagNames ?? []) {
      const normalized = name.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')
      const current = unknownTags.get(normalized)
      if (current) current.count += 1
      else unknownTags.set(normalized, { name, count: 1 })
    }
  }
  const unknownTagDecisions: UnknownTagDecision[] = [...unknownTags.values()].map((entry) => ({
    ...entry,
    create: true,
  }))

  return { unknownTypeDecisions, legacyTagChoices, unknownTagDecisions }
}

/** 将 Word 文档解析结果转换为带富文本、公式、表格与图片引用的导入审查项 */
export function buildWordAnalysisImportItems(options: {
  result: DocxAnalysis
  images: DocxImageOccurrence[]
  formulas: DocxFormulaOccurrence[]
  tables: DocxTableOccurrence[]
  questionTypes: QuestionTypeDefinition[]
  defaultSubjectId: string
  defaultChapterId: string
  defaultUnitId?: string
}): {
  items: ImportItem[]
  sourceRecognizedItemCount: number
  omittedItemCount: number
  importLimitNotice: string
  warningLogs: string[]
} {
  const lines = buildWordAnalysisLines(
    options.result,
    options.images,
    options.formulas,
    options.tables,
  )
  if (!lines.length) {
    return {
      items: [],
      sourceRecognizedItemCount: 0,
      omittedItemCount: 0,
      importLimitNotice: '',
      warningLogs: [],
    }
  }

  let importLimitNotice = ''
  const numberingWarnings = (options.result.diagnostics ?? []).filter((d) => (
    ['DOCX_NUMBERING_REVIEW', 'DOCX_NUMBERING_RESTART_AMBIGUOUS'].includes(d.code)
  ))
  if (numberingWarnings.length) {
    importLimitNotice = numberingWarnings.map((d) => d.message).join(' ')
  }
  const uncertainNumbering = new Map<number, string>()
  for (const diagnostic of numberingWarnings) {
    const index = /^第 (\d+) 段/u.exec(diagnostic.message)?.[1]
    if (index && diagnostic.code === 'DOCX_NUMBERING_RESTART_AMBIGUOUS') {
      uncertainNumbering.set(Number(index) - 1, diagnostic.message)
    }
  }

  const warnings: string[] = []
  const questions = recognizeWordQuestions(lines, options.questionTypes, warnings)
  const sourceRecognizedItemCount = questions.length
  const omittedItemCount = Math.max(0, questions.length - MAX_WORD_IMPORT_ITEMS)
  if (questions.length > MAX_WORD_IMPORT_ITEMS) {
    importLimitNotice += `这个文档识别到 ${questions.length} 个题目；为保证草稿可安全恢复，本次只载入前 ${MAX_WORD_IMPORT_ITEMS} 项，另有 ${omittedItemCount} 项未载入。请把原文档拆分后再次导入剩余内容。`
  }
  const warningLogs = warnings.slice(0, 20)
  if (warnings.length) {
    importLimitNotice = [
      importLimitNotice,
      warnings[0],
      warnings.length > 1 ? `共 ${warnings.length} 条未匹配的卷末答案。` : '',
    ].filter(Boolean).join(' ')
  }

  const definitions = effectiveQuestionTypes(options.questionTypes)
  const hasDefaultTaxonomy = Boolean(options.defaultSubjectId && options.defaultChapterId)
  const items: ImportItem[] = questions.slice(0, MAX_WORD_IMPORT_ITEMS).map((question, index) => {
    const resourceRefs: QuestionResourceRef[] = []
    const definition = definitions.find((item) => item.code === question.type)
    const recognizedOptions = question.options.length
      ? question.options
      : (definition?.defaultOptions ?? []).map((value) => [{
          paragraphIndex: -1,
          text: value,
          images: [],
        }])
    const optionIds = recognizedOptions.map(() => crypto.randomUUID())
    const stem = buildWordImportRichContent(
      question.stemLines,
      options.formulas,
      resourceRefs,
      'stem',
    )
    const builtOptions = recognizedOptions.map((optionLines, optionIndex) => (
      buildWordImportRichContent(
        optionLines,
        options.formulas,
        resourceRefs,
        'option',
        optionIds[optionIndex],
      )
    ))
    const answer = buildWordImportRichContent(
      question.answerLines,
      options.formulas,
      resourceRefs,
      'answer',
    )
    const explanation = buildWordImportRichContent(
      question.explanationLines,
      options.formulas,
      resourceRefs,
      'explanation',
    )
    const stemText = stem.plainText
    const answerText = answer.plainText

    const numberingReview = question.options.flat().map((line) => uncertainNumbering.get(line.paragraphIndex)).find(Boolean)
    const hasRequiredContent = Boolean(stemText && answerText && hasDefaultTaxonomy)
    return {
      id: crypto.randomUUID(),
      ordinal: index + 1,
      selected: true,
      type: question.type,
      stem,
      options: builtOptions,
      optionIds,
      answer,
      explanation,
      subjectId: options.defaultSubjectId,
      chapterId: options.defaultChapterId,
      unitId: options.defaultUnitId,
      tagIds: [],
      resourceRefs,
      status: hasRequiredContent ? 'ok' : 'error',
      diagnostic: hasRequiredContent
        ? undefined
        : answerText
          ? '自动识别结果缺少题干或分类，请人工补充；这道题暂时不会写入题库。'
          : '题目已识别，但源文档没有提供答案；请人工补充答案后再写入题库。',
      detectedUnknownTypeName: question.unknownTypeName,
      suggestedBehavior: question.suggestedBehavior,
      answerReviewRequired: question.answerReviewRequired || Boolean(numberingReview),
      sourceOptionText: [
        ...(numberingReview ? [numberingReview, '原卷答案　' + answerText] : []),
        ...(question.sourceOptionLabels?.map((label, i) => (
          label + '. ' + question.options[i]!.map((line) => line.text).join('\n')
        )) ?? []),
        ...(question.sourceAnswers?.map((text) => '原卷答案　' + text) ?? []),
      ].join('\n') || undefined,
      ...emptyDuplicateState(),
    }
  })

  return {
    items,
    sourceRecognizedItemCount,
    omittedItemCount,
    importLimitNotice,
    warningLogs,
  }
}

/** 将 Excel 解析行列表转换为标准化导入审查项 */
export function buildExcelImportItems(options: {
  excel: ExcelImportAnalysis
  questionTypes: QuestionTypeDefinition[]
  subjects: Subject[]
  tags: Tag[]
  defaults: { subjectId: string; chapterId: string; unitId?: string }
}): ImportItem[] {
  return options.excel.rows.map((row, index) => {
    const normalized = normalizeExcelImportRow(
      row,
      options.questionTypes,
      options.subjects,
      options.tags,
      options.defaults,
    )
    return {
      id: crypto.randomUUID(),
      ordinal: index + 1,
      sourceRowNumber: row.rowNumber,
      selected: true,
      type: normalized.type,
      stem: createPlainRichContent(normalized.stem),
      options: normalized.options.map(excelOptionContent),
      optionIds: normalized.options.map(() => crypto.randomUUID()),
      answer: createPlainRichContent(normalized.answer),
      answerReviewRequired: Boolean(
        row.answerReviewRequired
        || (row.optionReviewRequired && (
          normalized.detectedUnknownTypeName
          || isChoiceQuestionType(normalized.type, options.questionTypes)
        )),
      ),
      excelAnswerColumnReviewRequired: Boolean(row.answerReviewRequired),
      explanation: createPlainRichContent(normalized.explanation),
      subjectId: normalized.subjectId,
      chapterId: normalized.chapterId,
      unitId: normalized.unitId,
      unresolvedUnitName: normalized.unknownUnitName,
      tagIds: row.tagColumnReview ? [] : normalized.tagIds,
      pendingTagNames: row.tagColumnReview ? [] : normalized.unknownTagNames,
      sourceOptionText: row.sourceOptionText,
      legacyTagText: normalized.legacyTagText,
      fieldColumnReview: normalized.fieldColumnReview,
      tagColumnReview: row.tagColumnReview,
      tagSources: row.tagSources,
      resourceRefs: [],
      status: 'error',
      detectedUnknownTypeName: normalized.detectedUnknownTypeName,
      suggestedBehavior: normalized.suggestedBehavior,
      ...emptyDuplicateState(),
    }
  })
}

/** 生成用于判断查重期间题目内容是否发生变动的签名 */
export function duplicateContentSignature(item: ImportItem): string {
  return JSON.stringify({
    type: item.type,
    stem: item.stem,
    options: item.options,
    answer: item.answer,
    explanation: item.explanation,
  })
}

/** 比较新旧查重结论是否发生实质变化，以决定是否清空已选处理动作 */
export function duplicateResultChanged(item: ImportItem, result: QuestionDuplicateCheck): boolean {
  return item.duplicateKind !== result.status
    || item.duplicateCandidate?.id !== result.candidate?.id
    || item.duplicateCandidate?.contentVersion !== result.candidate?.contentVersion
    || item.duplicateCandidate?.similarityPercent !== result.candidate?.similarityPercent
}

/** 将批次内较早的导入题封装为重复候选摘要 */
export function importItemCandidate(previous: ImportItem): QuestionDuplicateCandidate {
  const preview = [...previous.stem.plainText.trim().replace(/\s+/gu, ' ')]
  return {
    id: previous.id,
    type: previous.type,
    stemPreview: preview.length > 160 ? `${preview.slice(0, 160).join('')}…` : preview.join(''),
    subjectName: '本批导入',
    chapterName: `第 ${previous.ordinal} 题`,
    similarityPercent: 100,
    contentVersion: 0,
    sourceKind: 'import-item',
    sourceOrdinal: previous.ordinal,
  }
}

/** 规范化与题库批量查重的单条结果，并结合精确指纹补齐跨批次同批完全重复关系 */
export function normalizeBatchCheck(
  batchResult: QuestionDuplicateBatchResult,
  entry: ImportItem,
  seenFingerprints: Map<string, ImportItem>,
  allItems: ImportItem[],
): QuestionDuplicateCheck {
  const result = batchResult.items.find((candidate) => candidate.clientId === entry.id)
  if (!result) throw new Error('批量重复检查返回结果不完整。')
  let check = clonePlain(result.check)
  const exactPrevious = result.exactFingerprint ? seenFingerprints.get(result.exactFingerprint) : undefined
  const previous = exactPrevious
    ?? (check.status === 'exact' && check.candidate?.sourceKind === 'import-item'
      ? allItems.find((candidate) => candidate.id === check.candidate?.id)
      : undefined)
  if (exactPrevious && check.status !== 'exact') {
    check = {
      status: 'exact',
      candidate: importItemCandidate(exactPrevious),
      evaluatedCandidateCount: 1,
      suspectedThresholdPercent: check.suspectedThresholdPercent,
      similarityMethod: check.similarityMethod,
    }
  } else if (previous && check.candidate?.sourceKind === 'import-item') {
    check.candidate = importItemCandidate(previous)
  }
  if (result.exactFingerprint && !seenFingerprints.has(result.exactFingerprint)) {
    seenFingerprints.set(result.exactFingerprint, entry)
  }
  return check
}

/** 规范化批次内自查结果，并将来源题号与摘要映射回当前列表项 */
export function normalizeImportBatchCheck(
  result: QuestionDuplicateBatchItemResult,
  entry: ImportItem,
  allItems: ImportItem[],
): QuestionDuplicateCheck {
  if (result.clientId !== entry.id) throw new Error('批次内重复检查返回结果不匹配。')
  const check = clonePlain(result.check)
  if (check.candidate?.sourceKind === 'import-item') {
    const previous = allItems.find((candidate) => candidate.id === check.candidate?.id)
    if (previous) {
      check.candidate = {
        ...importItemCandidate(previous),
        similarityPercent: check.candidate.similarityPercent,
      }
    }
  }
  return check
}

/** 将批次内自查结论合并到题目状态中（保留优先级更高的库内完全重复） */
export function mergeImportBatchCheck(item: ImportItem, check: QuestionDuplicateCheck) {
  const currentIsDatabaseExact = item.duplicateKind === 'exact'
    && item.duplicateCandidate?.sourceKind !== 'import-item'
  if (currentIsDatabaseExact || check.status === 'none') return

  const shouldReplace = check.status === 'exact'
    ? item.duplicateKind !== 'exact'
    : item.duplicateKind === 'none'
      || (item.duplicateKind === 'suspected'
        && (check.candidate?.similarityPercent ?? 0)
          > (item.duplicateCandidate?.similarityPercent ?? 0))
  if (!shouldReplace) return
  if (duplicateResultChanged(item, check)) item.duplicateAction = undefined
  item.duplicateKind = check.status
  item.duplicateCandidate = check.candidate ? clonePlain(check.candidate) : null
}

/** 若用户记住了同类重复题的默认决策，则自动应用到尚未决策的题目上 */
export function applyRememberedDuplicateActionToItem(
  item: ImportItem,
  rules: ReadonlyMap<'exact' | 'suspected', DuplicateAction>,
) {
  if (item.duplicateKind === 'none' || !item.duplicateCandidate || item.duplicateAction) return
  const action = rules.get(item.duplicateKind)
  if (!action || (action === 'overwrite' && item.duplicateCandidate.sourceKind === 'import-item')) return
  item.duplicateAction = action
}

/** 生成批量查重进度提示文案 */
export function formatDuplicateScanProgressLabel(
  phase: WordImportDuplicateScanPhase,
  completed: number,
  total: number,
): string {
  if (phase === 'database') return `正在与题库查重 ${completed}/${total}`
  if (phase === 'import-batch') return `正在检查本批次内部重复 ${completed}/${total}`
  return '正在准备重复题检查'
}

/** 生成批量导入执行阶段进度提示文案 */
export function formatImportExecutionLabel(
  phase: ImportExecutionPhase,
  completed: number,
  total: number,
  duplicateScanRunning: boolean,
  duplicateScanProgressLabel: string,
): string {
  if (phase === 'checking') {
    return duplicateScanRunning ? duplicateScanProgressLabel : '正在确认重复题检查结果'
  }
  if (phase === 'resolving') return '正在整理本批处理方案'
  if (phase === 'overwriting') return `正在批量覆盖原题 ${completed}/${total}`
  if (phase === 'creating') return `正在批量写入新题 ${completed}/${total}`
  if (phase === 'refreshing') return '题目已写入，正在刷新题库统计'
  if (phase === 'preserving') return '正在保存尚未处理的审查草稿'
  if (phase === 'stopping') return '正在完成当前批次后停止'
  return ''
}

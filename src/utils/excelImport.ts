import type {
  ExcelImportRow,
  QuestionTypeBehavior,
  QuestionTypeDefinition,
  Subject,
  Tag,
} from '../types/domain'
import {
  effectiveQuestionTypes,
  matchQuestionTypeName,
  matchesChoiceBehavior,
  normalizeQuestionTypeName,
} from './questionTypes'
import { choiceAnswerFromPositions, choiceAnswerPositions, judgmentValue, wordLiteralIndex } from './choiceAnswer'

export interface ExcelImportDefaults {
  subjectId: string
  chapterId: string
  unitId?: string
}

export interface NormalizedExcelImportRow {
  fieldColumnReview?: string
  type: string
  detectedUnknownTypeName: string | null
  suggestedBehavior: QuestionTypeBehavior | null
  stem: string
  options: string[]
  answer: string
  explanation: string
  subjectId: string
  chapterId: string
  unitId?: string
  tagIds: string[]
  unknownTagNames: string[]
  legacyTagText?: string
  unknownUnitName?: string
}

const builtinAliases: Record<string, string> = {
  单选: 'single_choice',
  单项选择: 'single_choice',
  单项选择题: 'single_choice',
  多选: 'multiple_choice',
  多项选择: 'multiple_choice',
  多项选择题: 'multiple_choice',
  填空: 'fill_blank',
  判断: 'true_false',
  正误: 'true_false',
  正误题: 'true_false',
  是非: 'true_false',
  是非题: 'true_false',
  简答: 'short_answer',
  问答题: 'short_answer',
  解答题: 'short_answer',
}

const key = (value: string) => value.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')

export function suggestedExcelTypeBehavior(value: string): QuestionTypeBehavior {
  const normalized = normalizeQuestionTypeName(value)
  if (/多选|多项/u.test(normalized)) return 'multiple_choice'
  if (/单选|选择/u.test(normalized)) return 'single_choice'
  if (/填空/u.test(normalized)) return 'fill_blank'
  if (/判断|正误|是非/u.test(normalized)) return 'single_choice'
  return 'open_response'
}

function resolveType(value: string, definitions: readonly QuestionTypeDefinition[]) {
  const normalized = normalizeQuestionTypeName(value)
  const all = effectiveQuestionTypes(definitions)
  const direct = all.find((definition) => normalizeQuestionTypeName(definition.code) === normalized)
    ?? matchQuestionTypeName(value, definitions)
    ?? all.find((definition) => definition.code === builtinAliases[normalized])
  if (direct) {
    return { definition: direct, unknownName: null, behavior: null }
  }
  const behavior = suggestedExcelTypeBehavior(value)
  const fallback = all.find((definition) => definition.behavior === behavior && definition.isEnabled)
    ?? all.find((definition) => definition.code === 'short_answer')
    ?? all[0]
  return {
    definition: fallback,
    unknownName: value.trim() || '未填写题型',
    behavior,
  }
}

function normalizeChoiceAnswer(value: string, typeCode: string, options: readonly string[]) {
  if (typeCode === 'true_false') {
    const judgment = judgmentValue(value)
    if (judgment) return judgment
  }
  if (judgmentValue(value)) return value.trim()
  const keys = choiceAnswerPositions(value, options.length)
  // Old spreadsheets also use compact uppercase keys. Keep a missing letter
  // visible to validation while preserving a literal option such as DNA.
  if (!keys && /^[A-ZＡ-Ｚ]{2,26}$/u.test(value.trim()) && !options.some(option => option.trim() === value.trim())) {
    return [...value.trim()].join('、')
  }
  // Preserve malformed keys for validation rather than removing duplicates.
  if (!keys || new Set(keys).size !== keys.length) return value.trim()
  return choiceAnswerFromPositions(keys)
}

export function excelChoiceFields(sourceOptions: readonly string[], sourceAnswer: string, typeCode: string, defaults: readonly string[], single: boolean) {
  const options = sourceOptions.some(option => option.trim()) ? sourceOptions.map(option => option.trim() ? option : '') : [...defaults]
  if (single && wordLiteralIndex(sourceAnswer, () => options.map(text => text.trim())) >= 0) {
    return { options: options.filter(Boolean), answer: sourceAnswer.trim() }
  }
  const answer = normalizeChoiceAnswer(sourceAnswer, typeCode, options)
  if (options.includes('')) {
    const correct = choiceAnswerPositions(answer, options.length)
    if (correct && new Set(correct).size === correct.length && correct.every(index => options[index])) {
      const filled = options.flatMap((text, index) => text ? [index] : [])
      return { options: filled.map(index => options[index]!), answer: choiceAnswerFromPositions(correct.map(index => filled.indexOf(index))) }
    }
    if (!correct && options.filter(text => text.trim() === answer && answer).length === 1) return { options: options.filter(Boolean), answer }
  }
  return { options, answer }
}

/** v12 drafts stored the two original values together, before column choices were structured. */
export function savedExcelTagSources(review?: string, tags: readonly Tag[] = []) {
  const old = review?.match(/^标签　([\s\S]+)\n标签（JSON）　([\s\S]+)$/u)
  if (!old) return undefined
  const raw = old[1]!, json = old[2]!
  try {
    const names: unknown = JSON.parse(json)
    if (!Array.isArray(names) || !names.every((v): v is string => typeof v === 'string')) return undefined
    const split = raw.split(/[、,，;；\r\n]/u).map(s => s.trim()).filter(Boolean)
    const whole = tags.some(tag => key(tag.name) === key(raw))
    const alternatives = split.length > 1 ? [{
      label:whole ? '标签（按分隔符拆分）' : '标签（保留整项）', raw,
      names:whole ? split : [raw], legacyExport:false,
    }] : []
    return [
      {label:'标签', raw, names:whole ? [raw] : split, legacyExport:false},
      ...alternatives,
      {label:'标签（JSON）', raw:json, names, legacyExport:false},
    ]
  } catch { return undefined }
}

export function resolveExcelTags(names: readonly string[], tags: readonly Tag[]) {
  const tagIds: string[] = []
  const unknownTagNames: string[] = []
  for (const name of names) {
    const matched = tags.find((tag) => key(tag.name) === key(name))
    if (matched) tagIds.push(matched.id)
    else unknownTagNames.push(name)
  }
  return { tagIds: [...new Set(tagIds)], unknownTagNames: [...new Set(unknownTagNames)] }
}

/** Match original tag names at delimiter boundaries, keeping remaining names in order. */
function legacyTagSegments(text: string, tags: readonly Tag[]) {
  // Empty segments can be part of an existing name, for example “一、”.
  const parts = text.split('、').map(part => part.trim())
  const compounds = tags.filter(tag => tag.name.includes('、')).map(tag => ({
    name: tag.name, parts: tag.name.split('、').map(part => key(part)),
  })).sort((a, b) => b.parts.length - a.parts.length)
  const groups: { name: string; start: number }[] = []
  for (let i = 0; i < parts.length;) {
    const matched = compounds.find(tag => tag.parts.every((part, offset) =>
      i + offset < parts.length && part === key(parts[i + offset]!)))
    groups.push({ name: matched?.name ?? parts[i]!, start: i })
    i += matched?.parts.length ?? 1
  }
  return groups
}

export function legacyTagGroups(text: string, tags: readonly Tag[]): string[] {
  return legacyTagSegments(text, tags).map(group => group.name).filter(Boolean)
}

export function legacyTagCuts(text: string, tags: readonly Tag[]): number[] {
  return legacyTagSegments(text, tags).slice(1).map(group => group.start)
}

export function normalizeExcelImportRow(
  row: ExcelImportRow,
  definitions: readonly QuestionTypeDefinition[],
  subjects: readonly Subject[],
  tags: readonly Tag[],
  defaults: ExcelImportDefaults,
): NormalizedExcelImportRow {
  const sources = row.typeColumnConflict?.names.map(name => resolveType(name, definitions)) ?? []
  const sameType = sources.length > 0 && sources.every(type => !type.unknownName && type.definition?.code === sources[0]!.definition?.code)
  const resolvedType = sameType ? sources[0]! : resolveType(row.questionType, definitions)
  const fieldColumnReview = [!sameType && row.typeColumnConflict?.note, row.fieldColumnReview].filter(Boolean).join('\n\n') || undefined
  const defaultSubject = subjects.find((subject) => subject.id === defaults.subjectId)
  const subject = row.subjectName.trim()
    ? subjects.find((candidate) => key(candidate.name) === key(row.subjectName))
    : defaultSubject
  const defaultChapter = subject?.id === defaultSubject?.id
    ? subject?.chapters.find((chapter) => chapter.id === defaults.chapterId)
    : undefined
  const chapter = row.chapterName.trim()
    ? subject?.chapters.find((candidate) => key(candidate.name) === key(row.chapterName))
    : defaultChapter
  const unit = row.unitName !== undefined
    ? chapter?.units?.find((candidate) => key(candidate.name) === key(row.unitName ?? ''))
    : chapter?.id === defaults.chapterId ? chapter?.units?.find((candidate) => candidate.id === defaults.unitId) : undefined
  const unknownUnitName = row.unitName?.trim() && !unit ? row.unitName.trim() : undefined
  const grouped = row.legacyTagText ? legacyTagGroups(row.legacyTagText, tags) : []
  const legacyTagText = grouped.some(name => name.includes('、')) ? row.legacyTagText : undefined
  const resolvedTags = resolveExcelTags(legacyTagText ? grouped : row.tagNames, tags)
  const behavior = resolvedType.definition?.behavior ?? resolvedType.behavior ?? 'open_response'
  const choice = matchesChoiceBehavior(behavior)
  // Unresolved rows keep their source columns until the teacher chooses a structure.
  const { options, answer } = resolvedType.unknownName || !choice
    ? { options: resolvedType.unknownName ? [...row.options] : [], answer: row.answer }
    : excelChoiceFields(row.options, row.answer, resolvedType.definition?.code ?? '', resolvedType.definition?.defaultOptions ?? [], behavior === 'single_choice')
  return {
    fieldColumnReview,
    type: resolvedType.definition?.code ?? 'short_answer',
    detectedUnknownTypeName: resolvedType.unknownName,
    suggestedBehavior: resolvedType.behavior,
    stem: row.stem,
    options,
    answer,
    explanation: row.explanation,
    subjectId: subject?.id ?? '',
    chapterId: chapter?.id ?? '',
    unitId: unit?.id,
    ...(unknownUnitName ? { unknownUnitName } : {}),
    ...resolvedTags,
    ...(legacyTagText ? { legacyTagText } : {}),
  }
}

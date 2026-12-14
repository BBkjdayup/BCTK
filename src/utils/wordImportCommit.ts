import type {
  ImportedQuestionOverwriteRequest,
  ImportedQuestionOverwriteResult,
  QuestionDraft,
  QuestionTypeDefinition,
  Tag,
  WordImportDraftItem,
  WordImportDraftPayload,
} from '../types/domain'
import { errorMessage } from '../services/errors'
import { withTimeout } from './boundedBatch'
import { clonePlain } from './clonePlain'
import { savedExcelTagSources } from './excelImport'
import { isChoiceQuestionType } from './questionTypes'
import { hasMeaningfulRichContent } from './richContent'
import { wordImportQuestionSemanticSignature } from './wordImportBatch'
import {
  activeImportItemResourceRefs,
  CHOICE_ANSWER_REVIEW_VERSION,
  CURRENT_EXCEL_IMPORT_PARSER_VERSION,
  CURRENT_WORD_IMPORT_PARSER_VERSION,
  ensureImportItemOptionIds,
  IMPORT_WRITE_TIMEOUT_MS,
  ImportWriteUncertainError,
  inferRecoveredUnknownTypeBehavior,
  MAX_WORD_IMPORT_ITEMS,
  type ImportItem,
  type SelectedImportFile,
} from './wordImportReviewHelpers'

/** 构造可供后端入库或批量查重使用的标准化 `QuestionDraft` */
export function buildImportItemDraft(
  item: ImportItem,
  questionTypes: QuestionTypeDefinition[],
): QuestionDraft {
  ensureImportItemOptionIds(item)
  return {
    id: item.id,
    answerReviewRequired: Boolean(item.answerReviewRequired),
    type: item.type,
    stem: clonePlain(item.stem),
    options: isChoiceQuestionType(item.type, questionTypes) || Boolean(item.detectedUnknownTypeName)
      ? item.options.map((content, position) => ({
          id: item.optionIds[position]!,
          position,
          content: clonePlain(content),
        }))
      : [],
    answer: clonePlain(item.answer),
    explanation: clonePlain(item.explanation),
    subjectId: item.subjectId,
    chapterId: item.chapterId,
    unitId: item.unitId,
    tagIds: [...item.tagIds],
    resourceRefs: clonePlain(activeImportItemResourceRefs(item)),
  }
}

/** 将审查页条目序列化为持久化草稿项 */
export function serializeWordImportDraftItem(
  item: ImportItem,
  questionTypes: QuestionTypeDefinition[],
): WordImportDraftItem {
  const candidate = item.duplicateKind === 'none' || !item.duplicateCandidate
    ? null
    : clonePlain(item.duplicateCandidate)
  const duplicateKind = candidate ? item.duplicateKind : 'none'
  return {
    id: item.id,
    ordinal: item.ordinal,
    selected: item.selected,
    payload: buildImportItemDraft(item, questionTypes),
    ...(Boolean(item.detectedUnknownTypeName) ? { unresolvedExcelType: item.detectedUnknownTypeName! } : {}),
    ...(item.pendingTagNames?.length ? { pendingTagNames: [...item.pendingTagNames] } : {}),
    ...(item.legacyTagText ? { legacyTagText: item.legacyTagText } : {}),
    ...(item.fieldColumnReview ? { fieldColumnReview: item.fieldColumnReview } : {}),
    ...(item.tagColumnReview ? { tagColumnReview: item.tagColumnReview, tagSources: item.tagSources } : {}),
    ...(item.sourceOptionText ? { sourceOptionText: item.sourceOptionText } : {}),
    ...(item.excelAnswerColumnReviewRequired ? { excelAnswerColumnReviewRequired: true } : {}),
    unresolvedUnitName: item.unresolvedUnitName,
    status: item.status,
    diagnostic: item.diagnostic ?? null,
    duplicateKind,
    candidate,
    action: candidate ? item.duplicateAction ?? null : null,
    needsCheck: item.duplicateNeedsCheck || item.duplicateChecking || Boolean(item.duplicateCheckError),
    checkError: item.duplicateCheckError ?? null,
  }
}

/** 将持久化草稿项恢复为审查页条目，并强制标记重新查重以防止离线期间库内变更 */
export function deserializeWordImportDraftItem(
  entry: WordImportDraftItem,
  questionTypes: QuestionTypeDefinition[],
  tags: Tag[],
): ImportItem {
  const candidate = entry.duplicateKind === 'none' || !entry.candidate
    ? null
    : clonePlain(entry.candidate)
  const sortedOptions = [...entry.payload.options]
    .sort((left, right) => left.position - right.position)
  return {
    id: entry.id,
    ordinal: entry.ordinal,
    selected: entry.selected,
    type: entry.payload.type,
    stem: clonePlain(entry.payload.stem),
    options: sortedOptions.map((option) => clonePlain(option.content)),
    optionIds: sortedOptions.map((option) => option.id || crypto.randomUUID()),
    answer: clonePlain(entry.payload.answer),
    answerReviewRequired: entry.payload.answerReviewRequired,
    excelAnswerColumnReviewRequired: entry.excelAnswerColumnReviewRequired ?? Boolean(
      entry.payload.answerReviewRequired && !hasMeaningfulRichContent(entry.payload.answer),
    ),
    detectedUnknownTypeName: entry.unresolvedExcelType,
    pendingTagNames: [...(entry.pendingTagNames ?? [])],
    sourceOptionText: entry.sourceOptionText,
    legacyTagText: entry.legacyTagText,
    fieldColumnReview: entry.fieldColumnReview,
    tagColumnReview: entry.tagColumnReview,
    tagSources: entry.tagSources?.length ? entry.tagSources : savedExcelTagSources(entry.tagColumnReview, tags),
    suggestedBehavior: entry.unresolvedExcelType
      ? inferRecoveredUnknownTypeBehavior(
          entry.unresolvedExcelType,
          entry.payload.type,
          sortedOptions.length,
          questionTypes,
        )
      : null,
    explanation: clonePlain(entry.payload.explanation),
    subjectId: entry.payload.subjectId,
    chapterId: entry.payload.chapterId,
    unitId: entry.payload.unitId,
    unresolvedUnitName: entry.unresolvedUnitName,
    tagIds: [...entry.payload.tagIds],
    resourceRefs: clonePlain(entry.payload.resourceRefs ?? []),
    status: entry.status,
    diagnostic: entry.diagnostic ?? undefined,
    duplicateKind: candidate ? entry.duplicateKind : 'none',
    duplicateCandidate: candidate,
    duplicateAction: candidate ? entry.action ?? undefined : undefined,
    duplicateChecking: false,
    // 恢复后的重复候选在软件关闭期间可能已被编辑或删除，因此一律要求重新查重。
    duplicateNeedsCheck: true,
    duplicateCheckError: undefined,
  }
}

/** 校验条目数量边界并构造完整批量导入草稿持久化负载 */
export function buildWordImportDraftPayloadData(options: {
  selectedFile: SelectedImportFile | null
  items: ImportItem[]
  activeItemId: string | null
  parserVersion: string
  isDocumentEntryReview: boolean
  importSessionId: string | null
  sourceRecognizedItemCount: number
  omittedItemCount: number
  questionTypes: QuestionTypeDefinition[]
  serializeItem?: (item: ImportItem) => WordImportDraftItem
}): WordImportDraftPayload {
  const { selectedFile, items } = options
  if (!selectedFile) throw new Error('没有可保存的批量导入来源文件。')
  if (
    items.length > MAX_WORD_IMPORT_ITEMS
    || items.some((item) => !Number.isInteger(item.ordinal) || item.ordinal < 1 || item.ordinal > MAX_WORD_IMPORT_ITEMS)
  ) {
    throw new Error(`单次批量导入草稿最多保存 ${MAX_WORD_IMPORT_ITEMS} 道题，请拆分来源文件后重试。`)
  }
  const activeId = items.some((item) => item.id === options.activeItemId)
    ? options.activeItemId
    : items[0]?.id ?? null
  const currentVersion = selectedFile.kind === 'xlsx'
    ? CURRENT_EXCEL_IMPORT_PARSER_VERSION
    : CURRENT_WORD_IMPORT_PARSER_VERSION
  return {
    schemaVersion: 1,
    sourceFileName: selectedFile.name.normalize('NFC').trim(),
    sourceFileSize: Math.max(0, Math.trunc(selectedFile.size)),
    parserVersion: options.parserVersion,
    ...(!options.isDocumentEntryReview && options.parserVersion !== currentVersion
      ? { choiceAnswerReviewVersion: CHOICE_ANSWER_REVIEW_VERSION }
      : {}),
    importSessionId: options.importSessionId,
    sourceItemCount: Math.max(
      options.sourceRecognizedItemCount,
      items.length + options.omittedItemCount,
    ),
    omittedItemCount: options.omittedItemCount,
    activeItemId: activeId,
    items: items.map((item) => (
      options.serializeItem
        ? options.serializeItem(item)
        : serializeWordImportDraftItem(item, options.questionTypes)
    )),
  }
}

/** 生成审查页内容快照，用于判断是否需要再次落盘自动保存 */
export function buildWordImportReviewSnapshot(options: {
  selectedFile: SelectedImportFile | null
  sourceRecognizedItemCount: number
  omittedItemCount: number
  activeItemId: string | null
  items: ImportItem[]
}): string {
  return JSON.stringify({
    sourceFile: options.selectedFile
      ? { name: options.selectedFile.name, size: options.selectedFile.size }
      : null,
    sourceRecognizedItemCount: options.sourceRecognizedItemCount,
    omittedItemCount: options.omittedItemCount,
    activeItemId: options.activeItemId,
    items: options.items.map((item) => ({
      id: item.id,
      ordinal: item.ordinal,
      selected: item.selected,
      type: item.type,
      stem: item.stem,
      options: item.options,
      optionIds: item.optionIds,
      answer: item.answer,
      answerReviewRequired: item.answerReviewRequired,
      detectedUnknownTypeName: item.detectedUnknownTypeName,
      pendingTagNames: item.pendingTagNames,
      legacyTagText: item.legacyTagText,
      fieldColumnReview: item.fieldColumnReview,
      tagColumnReview: item.tagColumnReview,
      tagSources: item.tagSources,
      explanation: item.explanation,
      subjectId: item.subjectId,
      chapterId: item.chapterId,
      unitId: item.unitId,
      unresolvedUnitName: item.unresolvedUnitName,
      tagIds: item.tagIds,
      resourceRefs: item.resourceRefs,
      status: item.status,
      diagnostic: item.diagnostic ?? null,
      duplicateKind: item.duplicateKind,
      duplicateCandidate: item.duplicateCandidate,
      duplicateAction: item.duplicateAction ?? null,
      duplicateChecking: item.duplicateChecking,
      duplicateNeedsCheck: item.duplicateNeedsCheck,
      duplicateCheckError: item.duplicateCheckError ?? null,
    })),
  })
}

/** 生成批量覆盖幂等键，保证超时重试复用同一个 operationId */
export function buildOverwriteOperationKey(
  entries: ImportItem[],
  questionTypes: QuestionTypeDefinition[],
): string {
  return JSON.stringify(entries.map((item) => ({
    clientId: item.id,
    targetQuestionId: item.duplicateCandidate?.id ?? null,
    baseContentVersion: item.duplicateCandidate?.contentVersion ?? null,
    semanticSignature: wordImportQuestionSemanticSignature(buildImportItemDraft(item, questionTypes)),
  })))
}

/** 构造批量覆盖请求体 */
export function buildOverwriteBatchRequest(
  chunk: ImportItem[],
  operationId: string,
  questionTypes: QuestionTypeDefinition[],
): ImportedQuestionOverwriteRequest {
  return {
    operationId,
    items: chunk.map((item) => {
      const draft = buildImportItemDraft(item, questionTypes)
      draft.questionId = item.duplicateCandidate!.id
      draft.baseContentVersion = item.duplicateCandidate!.contentVersion
      return { clientId: item.id, draft }
    }),
  }
}

/** 校验批量覆盖返回值与本批请求一一对应 */
export function verifyOverwriteBatchResult(
  chunk: ImportItem[],
  operationId: string,
  saved: ImportedQuestionOverwriteResult,
) {
  const expected = new Map(chunk.map((item) => [item.id, item.duplicateCandidate!.id]))
  const returned = new Map(saved.items.map((item) => [item.clientId, item.questionId]))
  if (
    saved.operationId !== operationId
    || saved.updatedCount !== chunk.length
    || saved.items.length !== chunk.length
    || returned.size !== expected.size
    || [...expected].some(([clientId, questionId]) => returned.get(clientId) !== questionId)
  ) {
    throw new Error('批量覆盖返回的题目标识与本批请求不一致，请保留草稿并重试。')
  }
}

/** 校验批量新建返回的题目 ID 集合与请求完全一致 */
export function verifyCreateBatchResult(chunk: ImportItem[], savedIds: string[]) {
  const expectedIds = new Set(chunk.map((item) => item.id))
  const returnedIds = new Set(savedIds)
  if (
    savedIds.length !== expectedIds.size
    || returnedIds.size !== expectedIds.size
    || [...returnedIds].some((id) => !expectedIds.has(id))
  ) {
    throw new Error('批量保存返回的题目标识与本批请求不一致，请重试导入。')
  }
}

/** 带一次安全幂等超时确认的批量写入包装器 */
export async function runIdempotentImportWriteWithNotice<T>(
  start: () => Promise<T>,
  label: string,
  onNotice: (message: string) => void,
): Promise<T> {
  const firstTimeoutMessage = `${label}超过 ${IMPORT_WRITE_TIMEOUT_MS / 1_000} 秒，正在确认是否已经写入。`
  try {
    return await withTimeout(start(), IMPORT_WRITE_TIMEOUT_MS, firstTimeoutMessage)
  } catch (reason) {
    if (!(reason instanceof Error) || reason.message !== firstTimeoutMessage) throw reason
    onNotice(`${label}响应较慢，正在使用同一批次标识安全确认结果。`)
    try {
      const result = await withTimeout(
        start(),
        IMPORT_WRITE_TIMEOUT_MS,
        `${label}在再次确认后仍未返回。`,
      )
      onNotice('')
      return result
    } catch (retryReason) {
      throw new ImportWriteUncertainError(
        `${label}的最终写入结果暂时无法确认；后续批次已停止，未确认题目已保留。${errorMessage(retryReason, '')}`,
      )
    }
  }
}

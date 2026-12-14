import { describe, expect, it, vi } from 'vitest'
import type { QuestionDuplicateBatchResult, QuestionDuplicateCheck } from '../types/domain'
import { fallbackQuestionTypes } from './questionTypes'
import {
  applyRememberedDuplicateActionToItem,
  createPlainRichContent,
  duplicateContentSignature,
  emptyDuplicateState,
  ImportWriteUncertainError,
  mergeImportBatchCheck,
  normalizeBatchCheck,
  type ImportItem,
} from './wordImportReviewHelpers'
import {
  buildOverwriteBatchRequest,
  verifyCreateBatchResult,
  verifyOverwriteBatchResult,
} from './wordImportCommit'

function makeItem(overrides: Partial<ImportItem> = {}): ImportItem {
  return {
    id: crypto.randomUUID(),
    ordinal: 1,
    selected: true,
    type: 'short_answer',
    stem: createPlainRichContent('牛顿第一定律的内容是什么？'),
    options: [],
    optionIds: [],
    answer: createPlainRichContent('惯性定律'),
    explanation: createPlainRichContent(''),
    subjectId: 'sub-1',
    chapterId: 'chap-1',
    tagIds: [],
    resourceRefs: [],
    status: 'ok',
    ...emptyDuplicateState(),
    ...overrides,
  }
}

describe('wordImportReviewHelpers & wordImportCommit', () => {
  it('promotes cross-chunk identical fingerprints to in-batch exact duplicate and preserves database exact priority', () => {
    const first = makeItem({ id: 'item-1', ordinal: 1 })
    const second = makeItem({ id: 'item-2', ordinal: 2 })
    const seen = new Map<string, ImportItem>()
    const batchResult: QuestionDuplicateBatchResult = {
      items: [
        {
          clientId: 'item-1',
          exactFingerprint: 'fp-same',
          check: {
            status: 'none',
            candidate: null,
            evaluatedCandidateCount: 1,
            suspectedThresholdPercent: 90,
            similarityMethod: 'nfkc_char_bigram_dice_v1',
          },
        },
        {
          clientId: 'item-2',
          exactFingerprint: 'fp-same',
          check: {
            status: 'none',
            candidate: null,
            evaluatedCandidateCount: 1,
            suspectedThresholdPercent: 90,
            similarityMethod: 'nfkc_char_bigram_dice_v1',
          },
        },
      ],
    }

    const firstCheck = normalizeBatchCheck(batchResult, first, seen, [first, second])
    const secondCheck = normalizeBatchCheck(batchResult, second, seen, [first, second])
    expect(firstCheck.status).toBe('none')
    expect(secondCheck.status).toBe('exact')
    expect(secondCheck.candidate).toMatchObject({
      id: 'item-1',
      sourceKind: 'import-item',
      sourceOrdinal: 1,
    })

    // 批次内覆盖规则不应用到尚未入库的同批题目
    second.duplicateKind = 'exact'
    second.duplicateCandidate = secondCheck.candidate
    applyRememberedDuplicateActionToItem(second, new Map([['exact', 'overwrite']]))
    expect(second.duplicateAction).toBeUndefined()
    applyRememberedDuplicateActionToItem(second, new Map([['exact', 'skip']]))
    expect(second.duplicateAction).toBe('skip')

    // 数据库完全重复不得被批次内疑似重复降级覆盖
    const dbExactItem = makeItem({
      id: 'item-3',
      duplicateKind: 'exact',
      duplicateCandidate: {
        id: 'db-q-1',
        type: 'short_answer',
        stemPreview: '原题',
        subjectName: '物理',
        chapterName: '力学',
        similarityPercent: 100,
        contentVersion: 3,
      },
    })
    const batchSuspected: QuestionDuplicateCheck = {
      status: 'suspected',
      candidate: {
        id: 'item-1',
        type: 'short_answer',
        stemPreview: '批次题',
        subjectName: '本批导入',
        chapterName: '第 1 题',
        similarityPercent: 95,
        contentVersion: 0,
        sourceKind: 'import-item',
        sourceOrdinal: 1,
      },
      evaluatedCandidateCount: 1,
      suspectedThresholdPercent: 90,
      similarityMethod: 'nfkc_char_bigram_dice_v1',
    }
    mergeImportBatchCheck(dbExactItem, batchSuspected)
    expect(dbExactItem.duplicateKind).toBe('exact')
    expect(dbExactItem.duplicateCandidate?.id).toBe('db-q-1')
  })

  it('builds overwrite requests and rejects mismatched batch write acknowledgements', () => {
    const item = makeItem({
      id: 'item-overwrite',
      duplicateKind: 'exact',
      duplicateCandidate: {
        id: 'db-q-9',
        type: 'short_answer',
        stemPreview: '旧题',
        subjectName: '物理',
        chapterName: '力学',
        similarityPercent: 100,
        contentVersion: 4,
      },
    })

    const request = buildOverwriteBatchRequest([item], 'op-1', fallbackQuestionTypes)
    expect(request.operationId).toBe('op-1')
    expect(request.items[0]?.draft.questionId).toBe('db-q-9')
    expect(request.items[0]?.draft.baseContentVersion).toBe(4)

    expect(() => verifyOverwriteBatchResult([item], 'op-1', {
      operationId: 'op-1',
      updatedCount: 1,
      replayed: false,
      items: [{ clientId: 'item-overwrite', questionId: 'db-q-9', contentVersion: 5 }],
    })).not.toThrow()

    expect(() => verifyOverwriteBatchResult([item], 'op-1', {
      operationId: 'op-mismatch',
      updatedCount: 1,
      replayed: false,
      items: [{ clientId: 'item-overwrite', questionId: 'db-q-9', contentVersion: 5 }],
    })).toThrow(/不一致/)

    expect(() => verifyCreateBatchResult([item], ['item-overwrite'])).not.toThrow()
    expect(() => verifyCreateBatchResult([item], ['other-id'])).toThrow(/不一致/)
    expect(new ImportWriteUncertainError('uncertain').name).toBe('ImportWriteUncertainError')
    expect(vi.isMockFunction(verifyCreateBatchResult)).toBe(false)
  })

  it('includes explanation changes in duplicateContentSignature (R-10)', () => {
    const item = makeItem({ explanation: createPlainRichContent('原解析内容') })
    const before = duplicateContentSignature(item)
    item.explanation = createPlainRichContent('修订后的解析内容')
    const after = duplicateContentSignature(item)
    expect(after).not.toBe(before)
  })
})

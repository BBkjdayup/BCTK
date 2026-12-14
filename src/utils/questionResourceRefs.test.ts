import { describe, expect, it } from 'vitest'
import type { QuestionResourceRef, RichContent } from '../types/domain'
import { reconcileQuestionResourceRefs } from './questionResourceRefs'

const rich = (html: string): RichContent => ({ schemaVersion: 1, html, plainText: '' })

describe('reconcileQuestionResourceRefs', () => {
  const nodeId = '019fa7fc-2c03-7111-a8b6-4166afe943bd'
  const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
  const reference: QuestionResourceRef = {
    nodeId,
    resourceId,
    contentSlot: 'stem',
  }

  it('keeps an exact node reference', () => {
    expect(reconcileQuestionResourceRefs([reference], {
      stem: rich(`<p><img data-resource-id="${resourceId}" data-node-id="${nodeId}"></p>`),
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })).toEqual([reference])
  })

  it('recovers a reference by stable resource id when an older editor stripped node id', () => {
    expect(reconcileQuestionResourceRefs([reference], {
      stem: rich(`<p><img data-resource-id="${resourceId}" width="458"></p>`),
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })).toEqual([reference])
  })

  it('does not reuse one reference for duplicate image nodes and appends a fresh reference for the extra image', () => {
    const reconciled = reconcileQuestionResourceRefs([reference], {
      stem: rich(`<p><img data-resource-id="${resourceId}"><img data-resource-id="${resourceId}"></p>`),
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })
    expect(reconciled).toHaveLength(2)
    expect(reconciled[0]).toEqual(reference)
    expect(reconciled[1]).toMatchObject({ resourceId, contentSlot: 'stem' })
    expect(reconciled[1]!.nodeId).not.toBe(nodeId)
  })

  it('matches resourceId case-insensitively and outputs canonical lowercase UUIDs', () => {
    const upperResourceId = resourceId.toUpperCase()
    const upperRef: QuestionResourceRef = {
      nodeId,
      resourceId: upperResourceId,
      contentSlot: 'stem',
    }
    const contents = {
      stem: rich(`<p><img data-resource-id=" ${upperResourceId} " data-node-id="${nodeId}"></p>`),
      options: [],
      answer: rich(`<p><img data-resource-id="${upperResourceId}"></p>`),
      explanation: rich(''),
    }

    const fromLower = reconcileQuestionResourceRefs([reference], contents)
    expect(fromLower).toHaveLength(2)
    expect(fromLower[0]).toEqual(reference)
    expect(fromLower[1]).toMatchObject({ resourceId, contentSlot: 'answer' })

    const reconciled = reconcileQuestionResourceRefs([upperRef], contents)
    expect(reconciled).toHaveLength(2)
    expect(reconciled[0]).toEqual({ nodeId, resourceId, contentSlot: 'stem' })
    expect(reconciled[1]).toMatchObject({ resourceId, contentSlot: 'answer' })
  })

  it('normalizes 32-hex and braced UUIDs and scans v2 document image nodes with slot-level deduplication', () => {
    const hex32 = resourceId.replace(/-/g, '').toUpperCase()
    const bracedHyphen = `{${resourceId.toUpperCase()}}`
    const bracedHex32 = `{${hex32}}`
    const extraResourceId = '019fa7fc-2c03-7111-a8b6-4166afe943ff'
    const extraNodeId = '019fa7fc-2c03-7111-a8b6-4166afe943fe'

    // 1. 32 位 hex 与花括号包裹 UUID 在 HTML 与现有 refs 中均规范化为标准小写 8-4-4-4-12
    const bracedRef: QuestionResourceRef = {
      nodeId,
      resourceId: bracedHex32,
      contentSlot: 'stem',
    }
    expect(reconcileQuestionResourceRefs([bracedRef], {
      stem: rich(`<p><img data-resource-id="${hex32}" data-node-id="${nodeId}"></p>`),
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })).toEqual([{ nodeId, resourceId, contentSlot: 'stem' }])

    // 2. v2 schema 且 HTML 为空时，同步扫描 document 中的 image 节点（兼容 resourceId 与 data-resource-id）
    const docOnlyStem: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      html: '',
      plainText: '',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'image', attrs: { resourceId: bracedHyphen, nodeId } },
            { type: 'image', attrs: { 'data-resource-id': hex32, 'data-node-id': extraNodeId } },
          ],
        }],
      },
    }
    const docOnlyReconciled = reconcileQuestionResourceRefs([reference], {
      stem: docOnlyStem,
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })
    expect(docOnlyReconciled).toEqual([
      { nodeId, resourceId, contentSlot: 'stem' },
      { nodeId: extraNodeId, resourceId, contentSlot: 'stem' },
    ])

    // 3. HTML 与 v2 document 同时包含同一图片时不重复计数，且保留仅在 document 中出现的新增图片
    const syncedAndExtraStem: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      html: `<p><img data-resource-id="${bracedHyphen}"></p>`,
      plainText: '',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'image', attrs: { resourceId: hex32, nodeId } },
            { type: 'image', attrs: { resourceId: extraResourceId, nodeId: extraNodeId } },
          ],
        }],
      },
    }
    const mergedReconciled = reconcileQuestionResourceRefs([reference], {
      stem: syncedAndExtraStem,
      options: [],
      answer: rich(''),
      explanation: rich(''),
    })
    expect(mergedReconciled).toEqual([
      { nodeId, resourceId, contentSlot: 'stem' },
      { nodeId: extraNodeId, resourceId: extraResourceId, contentSlot: 'stem' },
    ])
  })
})

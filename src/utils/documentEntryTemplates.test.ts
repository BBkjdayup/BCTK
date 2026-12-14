import { describe, expect, it } from 'vitest'
import {
  buildDocumentEntryTemplateExample,
  convertDocumentEntryMarkers,
  DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
  validateDocumentEntryTemplateConfig,
} from './documentEntryTemplates'
import { plainTextLinesRichContent } from './richContent'

describe('document entry templates', () => {
  it('builds the gray example from the selected markers and option style', () => {
    const example = buildDocumentEntryTemplateExample({
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      typeMarker: '【类型】',
      stemMarker: '【题干】',
      answerMarker: '【答案】',
      explanationMarker: '【解析】',
      optionStyle: 'letter_parentheses',
    })

    expect(example).toContain('【类型】可不填，软件会根据选项和答案自动识别')
    expect(example).toContain('【题干】这里输入题目的题干')
    expect(example).toContain('（A）这里输入选项 A（选择题时填写）')
    expect(example).toContain('2. 这里输入题目的题干')
    expect(DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG.recognizeQuestionNumbers).toBe(true)
    expect(DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG.stripRecognizedQuestionNumbers).toBe(true)
  })

  it('rejects ambiguous or multiline recognition markers', () => {
    expect(validateDocumentEntryTemplateConfig({
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      stemMarker: '题型：内容',
    })).toContain('互为开头')
    expect(validateDocumentEntryTemplateConfig({
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      answerMarker: '答案：\n',
    })).toContain('换行')
  })

  it('converts only recognized line-start markers', () => {
    const source = plainTextLinesRichContent([
      '题型：单选题',
      '题目：题干中可以出现“答案：”而不会被替换。',
      'A. 第一项',
      'B. 第二项',
      '答案：A',
      '解析：说明',
    ])
    const target = {
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      typeMarker: '【类型】',
      stemMarker: '【题干】',
      answerMarker: '【正确答案】',
      explanationMarker: '【说明】',
      optionStyle: 'letter_brackets' as const,
    }
    const result = convertDocumentEntryMarkers(
      source,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )

    expect(result.replacementCount).toBe(6)
    expect(result.source.plainText).toContain('【题干】题干中可以出现“答案：”而不会被替换。')
    expect(result.source.plainText).toContain('【A】第一项')
    expect(result.source.plainText).toContain('【正确答案】A')
  })

  it('converts a Tiptap document separator to empty without creating invalid empty ProseMirror text nodes', () => {
    const source = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p>第一题正文</p><p>---</p><p>第二题正文</p>',
      plainText: '第一题正文\n---\n第二题正文',
      document: {
        type: 'doc',
        content: [
          { type: 'paragraph', content: [{ type: 'text', text: '第一题正文' }] },
          { type: 'paragraph', content: [{ type: 'text', text: '---' }] },
          { type: 'paragraph', content: [{ type: 'text', text: '第二题正文' }] },
        ],
      },
    }
    const target = {
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      questionSeparator: '',
    }

    const result = convertDocumentEntryMarkers(
      source,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )

    expect(result.replacementCount).toBe(1)
    expect(result.source.document).toEqual({
      type: 'doc',
      content: [
        { type: 'paragraph', content: [{ type: 'text', text: '第一题正文' }] },
        { type: 'paragraph' },
        { type: 'paragraph', content: [{ type: 'text', text: '第二题正文' }] },
      ],
    })
    expect(result.source.html).toContain('<p></p>')
    expect(result.source.html).toContain('第一题正文')
    expect(result.source.html).toContain('第二题正文')

    // 混合 hardBreak 与仅分隔线文本节点的段落在置空分隔线后同样不残留空文本节点
    const mixedSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p>---<br>正文保留</p>',
      plainText: '---\n正文保留',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '---' },
              { type: 'hardBreak' },
              { type: 'text', text: '正文保留' },
            ],
          },
        ],
      },
    }
    const mixedResult = convertDocumentEntryMarkers(
      mixedSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(mixedResult.replacementCount).toBe(1)
    expect(mixedResult.source.document).toEqual({
      type: 'doc',
      content: [
        {
          type: 'paragraph',
          content: [
            { type: 'hardBreak' },
            { type: 'text', text: '正文保留' },
          ],
        },
      ],
    })
    expect(mixedResult.source.html).toContain('正文保留')
  })

  it('handles embedded newlines across nodes, container blocks, non-text separator guards, empty leading text marks and synchronized plainText', () => {
    const target = {
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      stemMarker: '【题干】',
      answerMarker: '【答案】',
      optionStyle: 'letter_brackets' as const,
      questionSeparator: '',
    }

    // M2-a：文本节点内含 \n，首段并入跨节点当前行、中间段独立转换、尾段与后续拼接并保留行尾换行与 marks
    const multilineSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p><strong>题目</strong>：第一行\n答案：A\n</p>',
      plainText: '题目：第一行\n答案：A\n',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'text', text: '题目', marks: [{ type: 'bold' }] },
            { type: 'text', text: '：第一行\n答案：A\n' },
          ],
        }],
      },
    }
    const multilineConverted = convertDocumentEntryMarkers(
      multilineSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(multilineConverted.replacementCount).toBe(2)
    expect(multilineConverted.source.document).toEqual({
      type: 'doc',
      content: [{
        type: 'paragraph',
        content: [
          { type: 'text', text: '【题干】', marks: [{ type: 'bold' }] },
          { type: 'text', text: '第一行\n【答案】A\n' },
        ],
      }],
    })
    expect(multilineConverted.source.plainText).toBe('【题干】第一行\n【答案】A\n')

    // M2-b：容器块 blockquote / bulletList / listItem 递归转换，且不破坏 table 结构
    const containerSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<blockquote><p>题目：引用题干</p></blockquote><ul><li><p>A. 列表选项</p></li></ul><table><tbody><tr><td><p>---</p></td></tr></tbody></table>',
      plainText: '题目：引用题干\nA. 列表选项\n---',
      document: {
        type: 'doc',
        content: [
          {
            type: 'blockquote',
            content: [{ type: 'paragraph', content: [{ type: 'text', text: '题目：引用题干' }] }],
          },
          {
            type: 'bulletList',
            content: [{
              type: 'listItem',
              content: [{ type: 'paragraph', content: [{ type: 'text', text: 'A. 列表选项' }] }],
            }],
          },
          {
            type: 'table',
            content: [{
              type: 'tableRow',
              content: [{
                type: 'tableCell',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: '---' }] }],
              }],
            }],
          },
        ],
      },
    }
    const containerConverted = convertDocumentEntryMarkers(
      containerSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(containerConverted.replacementCount).toBe(2)
    expect(containerConverted.source.plainText).toBe('【题干】引用题干\n【A】列表选项\n---')
    expect(containerConverted.source.html).toContain('【题干】引用题干')
    expect(containerConverted.source.html).toContain('【A】列表选项')
    expect(containerConverted.source.html).toMatch(/<td\b[^>]*><p>---<\/p><\/td>/)

    // M2-c & M2-d：--- 后接公式或空 alt 图片不误当分隔线删除；跳过行首空文本节点保留真实 marks；plainText 与 document 同步
    const guardedSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p><strong>题目：带格式</strong></p><p>---<img src="data:image/png;base64,AA" alt=""></p><p>---<span class="math-node" data-latex="x">x</span></p>',
      plainText: '题目：带格式\n---\n---x',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '' },
              { type: 'text', text: '题目：带格式', marks: [{ type: 'bold' }] },
            ],
          },
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '---' },
              { type: 'image', attrs: { src: 'data:image/png;base64,AA', alt: '' } },
            ],
          },
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '---' },
              { type: 'mathNode', attrs: { latex: 'x' } },
            ],
          },
        ],
      },
    }
    const guardedConverted = convertDocumentEntryMarkers(
      guardedSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(guardedConverted.replacementCount).toBe(1)
    expect((guardedConverted.source.document?.content as unknown[] | undefined)?.[0]).toEqual({
      type: 'paragraph',
      content: [{ type: 'text', text: '【题干】带格式', marks: [{ type: 'bold' }] }],
    })
    expect(guardedConverted.source.plainText).toBe('【题干】带格式\n---\n---x')
  })

  it('returns an untouched clone when replacementCount is 0 and preserves math delimiters across whitespace or CRLF differences', () => {
    const target = {
      ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      stemMarker: '【题干】',
      answerMarker: '【答案】',
    }

    // 1. replacementCount === 0 时原样返回，不改写文本节点中的 \r\n 换行
    const unchangedSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p>普通第一行\r\n普通第二行</p>',
      plainText: '普通第一行\r\n普通第二行',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [{ type: 'text', text: '普通第一行\r\n普通第二行' }],
          },
        ],
      },
    }
    const unchanged = convertDocumentEntryMarkers(
      unchangedSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(unchanged.replacementCount).toBe(0)
    expect(unchanged.source).toEqual(unchangedSource)
    expect(unchanged.source).not.toBe(unchangedSource)

    // 2. 文档末尾含空段落且 plainText 为 CRLF 无首尾空白时，仍保留公式 \(...\) 定界符并不新增尾随空行
    const mathSource = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      html: '<p>题目：求 <span class="math-node" data-latex="x^2">x^2</span></p><p>答案：1</p><p></p>',
      plainText: '题目：求 \\(x^2\\)\r\n答案：1',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '题目：求 ' },
              { type: 'mathNode', attrs: { latex: 'x^2' } },
            ],
          },
          {
            type: 'paragraph',
            content: [{ type: 'text', text: '答案：1' }],
          },
          {
            type: 'paragraph',
          },
        ],
      },
    }
    const mathConverted = convertDocumentEntryMarkers(
      mathSource,
      DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG,
      target,
    )
    expect(mathConverted.replacementCount).toBe(2)
    expect(mathConverted.source.plainText).toBe('【题干】求 \\(x^2\\)\n【答案】1')
  })
})

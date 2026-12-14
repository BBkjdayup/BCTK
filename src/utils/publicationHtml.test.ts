import { describe, expect, it } from 'vitest'
import { Editor } from '@tiptap/core'
import {
  EditorStarterKit,
  ListMarkerAttributes,
  editorDocumentHtml,
  sanitizeListMarkerStyle,
} from './publicationHtml'

describe('ListMarkerAttributes and sanitizeListMarkerStyle', () => {
  it('blocks url(), image(), comments, quotes and backslashes while preserving valid list markers', () => {
    expect(sanitizeListMarkerStyle('list-style: url(https://evil.test/track.png)')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: image(https://evil.test/a.png)')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: square url("https://evil.test/b.png")')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style-type: lower-alpha /* comment */')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style-type: \\64ecimal')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style-type: custom-counter')).toBeNull()

    expect(sanitizeListMarkerStyle('list-style-type: lower-alpha')).toBe('list-style-type: lower-alpha')
    expect(sanitizeListMarkerStyle('list-style: decimal inside')).toBe('list-style-type: decimal')
    expect(sanitizeListMarkerStyle('list-style: upper-alpha inside none')).toBe('list-style-type: upper-alpha')
    expect(sanitizeListMarkerStyle('list-style: inside upper-roman !important; list-style-type: decimal'))
      .toBe('list-style-type: upper-roman')
    expect(sanitizeListMarkerStyle('list-style: url(https://evil.test/x); list-style-type: cjk-decimal'))
      .toBe('list-style-type: cjk-decimal')
    expect(sanitizeListMarkerStyle('list-style: none')).toBe('list-style-type: none')
  })

  it('guards quoted semicolons via splitCssDeclarations, supports multiline !important and rejects duplicate positions', () => {
    // 1. 引号内分号、花括号块偷渡与未闭合引号/括号不得拆分偷渡出 list-style-type
    expect(sanitizeListMarkerStyle('font-family: "x; list-style-type: lower-alpha"')).toBeNull()
    expect(sanitizeListMarkerStyle("font-family: 'x; list-style: decimal'")).toBeNull()
    expect(sanitizeListMarkerStyle('font-family: "unclosed; list-style-type: decimal')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: url(https://evil.test/x; list-style-type: decimal')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style-type: lower-alpha; } body { background: red')).toBeNull()
    expect(sanitizeListMarkerStyle('a { list-style-type: decimal }')).toBeNull()
    expect(sanitizeListMarkerStyle('font-family: "A\\"B; list-style-type: lower-alpha"')).toBeNull()
    expect(sanitizeListMarkerStyle('font-family: "A\\"B\\"C"; list-style-type: lower-alpha'))
      .toBe('list-style-type: lower-alpha')

    // 2. 跨行 !important 正确识别并覆盖后续非 !important 声明
    expect(sanitizeListMarkerStyle('list-style: inside\nupper-roman !important; list-style-type: decimal'))
      .toBe('list-style-type: upper-roman')
    expect(sanitizeListMarkerStyle('list-style-type: lower-alpha\r\n! important; list-style-type: decimal'))
      .toBe('list-style-type: lower-alpha')

    // 3. list-style 简写重复出现 inside/outside 位置关键字时整条拒绝
    expect(sanitizeListMarkerStyle('list-style: inside outside decimal')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: inside inside square')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: outside outside lower-alpha')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: inside outside decimal; list-style-type: upper-alpha'))
      .toBe('list-style-type: upper-alpha')
  })

  it('sanitizes list style in both Tiptap parseHTML and editorDocumentHtml renderHTML', () => {
    const editor = new Editor({
      extensions: [EditorStarterKit, ListMarkerAttributes],
      content: [
        '<ul style="list-style: url(https://evil.test/track.png)"><li>恶意外链</li></ul>',
        '<ul style="list-style: image(https://evil.test/a.png)"><li>恶意图片函数</li></ul>',
        '<ol style="list-style-type: lower-alpha"><li>小写字母</li></ol>',
        '<ol style="list-style: decimal inside"><li>简写数字</li></ol>',
      ].join(''),
    })
    try {
      const html = editor.getHTML()
      expect(html).not.toContain('evil.test')
      expect(html).not.toContain('url(')
      expect(html).not.toContain('image(')
      expect(html).toMatch(/style="list-style-type:\s*lower-alpha;?"/)
      expect(html).toMatch(/style="list-style-type:\s*decimal;?"/)
    } finally {
      editor.destroy()
    }

    // 直接从 JSON 渲染时同样净化非法 list-style
    const rendered = editorDocumentHtml({
      type: 'doc',
      content: [
        {
          type: 'bulletList',
          attrs: { style: 'list-style: url(https://evil.test/json.png)' },
          content: [{ type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }] }],
        },
        {
          type: 'orderedList',
          attrs: { style: 'list-style: decimal inside' },
          content: [{ type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }] }],
        },
      ],
    })
    expect(rendered).not.toContain('evil.test')
    expect(rendered).not.toContain('url(')
    expect(rendered).toMatch(/style="list-style-type:\s*decimal;?"/)
  })

  it('aligns list-style position shorthand, ASCII whitespace tokenization, reversed attribute and normalized listItem value with Rust', () => {
    // M6-b：仅含 inside/outside 的 list-style 简写按 CSS 规范输出 list-style-type: disc，且不按 NBSP 拆词
    expect(sanitizeListMarkerStyle('list-style: inside')).toBe('list-style-type: disc')
    expect(sanitizeListMarkerStyle('list-style: outside')).toBe('list-style-type: disc')
    expect(sanitizeListMarkerStyle('list-style: inside\u00a0decimal')).toBeNull()
    expect(sanitizeListMarkerStyle('list-style: ')).toBeNull()

    // M6-a & L3：orderedList.reversed 支持布尔 true 与字符串（含空串 ""），listItem.value 输出规范化整数
    const html = editorDocumentHtml({
      type: 'doc',
      content: [
        {
          type: 'orderedList',
          attrs: { reversed: '' as unknown as boolean },
          content: [{
            type: 'listItem',
            attrs: { value: ' +05 ' as unknown as number },
            content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }],
          }],
        },
        {
          type: 'orderedList',
          attrs: { reversed: 1 as unknown as boolean },
          content: [{
            type: 'listItem',
            attrs: { value: '-007' as unknown as number },
            content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }],
          }],
        },
      ],
    })
    expect(html).toContain('<ol reversed=""><li value="5"><p>甲</p></li></ol>')
    expect(html).toContain('<ol><li value="-7"><p>乙</p></li></ol>')

    // reversed 为空字符串 "" 且显式 start: 1 时，必须同时保留 start="1" 与 reversed=""
    const reversedStartOneEmptyStrHtml = editorDocumentHtml({
      type: 'doc',
      content: [
        {
          type: 'orderedList',
          attrs: { start: 1, reversed: '' as unknown as boolean },
          content: [
            { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }] },
            { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }] },
          ],
        },
        {
          type: 'orderedList',
          attrs: { start: 1, reversed: false },
          content: [
            { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '丙' }] }] },
          ],
        },
      ],
    })
    expect(reversedStartOneEmptyStrHtml).toContain('<ol reversed="" start="1">')
    expect(reversedStartOneEmptyStrHtml).toContain('<ol><li><p>丙</p></li></ol>')
  })
})

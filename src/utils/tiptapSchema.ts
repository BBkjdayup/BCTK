import { parseListOrdinal } from './orderedList'
import { splitCssDeclarations } from './sanitizeRichHtml'
import { underlineCss, underlineStyle } from './underline'
import {
  type AnyExtension,
  Extension,
  Node,
  getHTMLFromFragment,
  getSchema,
  mergeAttributes,
  wrappingInputRule,
} from '@tiptap/core'
import StarterKit from '@tiptap/starter-kit'
import Subscript from '@tiptap/extension-subscript'
import Superscript from '@tiptap/extension-superscript'
import { TableKit } from '@tiptap/extension-table'
import type { RichContent } from '../types/domain'
import { normalizeEditorMedia } from './richContent'
import { EditorImage, EditorMath } from './editorMediaNodes'
import { BaseEditorTable, BaseEditorTableRow } from './editorTable'

/**
 * 覆写 Tiptap 内置 OrderedList 的 `start`/`type` 属性、`renderHTML` 与 `addInputRules`：
 * - 默认 `start: null`，避免 `<ol reversed>` 被强行写成 `start="1"`，且保留显式 `<ol reversed start="1">`；
 * - 显式覆写 `type`（仅读取 `<ol>` 自身 `type` 并过滤默认 `'1'`），阻止上游通过 `querySelector('li')` 将子项样式污染到父 `<ol>`；
 * - 在 `addInputRules` 中按 `(node.attrs.start ?? 1)` 计算续接条件，确保 `start: null` 下输入 `2. ` 正常续接列表。
 */
export const EditorStarterKit = StarterKit.extend({
  addExtensions() {
    const parent = (this as { parent?: () => AnyExtension[] }).parent
    const parentExtensions = parent?.() ?? []
    return parentExtensions.map((extension: AnyExtension) => {
      if (extension.name !== 'orderedList') return extension
      return (extension as ReturnType<typeof Node.create>).extend({
        addAttributes() {
          return {
            ...this.parent?.(),
            start: {
              default: null,
              parseHTML: (el: HTMLElement) => parseListOrdinal(el.getAttribute('start')) ?? null,
              renderHTML: (attrs: Record<string, unknown>) => {
                const start = parseListOrdinal(String(attrs.start)) ?? null
                if (start === null) return {}
                const isReversed = attrs.reversed === true || typeof attrs.reversed === 'string'
                return isReversed || start !== 1 ? { start: String(start) } : {}
              },
            },
            type: {
              default: null,
              parseHTML: (el: HTMLElement) => el.getAttribute('type') || null,
              renderHTML: (attrs: Record<string, unknown>) => {
                const type = typeof attrs.type === 'string' ? attrs.type : null
                return type && type !== '1' ? { type } : {}
              },
            },
          }
        },
        addInputRules() {
          const opts = this.options as { keepMarks?: boolean; keepAttributes?: boolean }
          return [
            wrappingInputRule({
              find: /^(\d+)\.\s$/,
              type: this.type,
              keepMarks: Boolean(opts.keepMarks),
              keepAttributes: Boolean(opts.keepAttributes),
              getAttributes: (match) => {
                const parsed = parseListOrdinal(match[1] ?? '') ?? 1
                return { start: parsed === 1 ? null : parsed }
              },
              joinPredicate: (match, node) => (
                !node.attrs.reversed
                && (!node.attrs.type || node.attrs.type === '1')
                && (!node.attrs.style || /^\s*list-style(?:-type)?\s*:\s*decimal\s*;?\s*$/iu.test(String(node.attrs.style)))
                && node.childCount + (node.attrs.start ?? 1) === +match[1]!
              ),
            }),
          ]
        },
        renderHTML({ HTMLAttributes }: { HTMLAttributes: Record<string, unknown> }) {
          const baseAttrs = (this.options as { HTMLAttributes?: Record<string, unknown> }).HTMLAttributes ?? {}
          return ['ol', mergeAttributes(baseAttrs, HTMLAttributes), 0]
        },
      })
    })
  },
})

// 允许保留的标准 CSS 列表标记类型关键字白名单，阻断 url()/image()/注释/反斜杠等样式注入
const ALLOWED_LIST_STYLE_TYPES = new Set([
  'none',
  'disc',
  'circle',
  'square',
  'decimal',
  'decimal-leading-zero',
  'lower-alpha',
  'upper-alpha',
  'lower-latin',
  'upper-latin',
  'lower-roman',
  'upper-roman',
  'lower-greek',
  'cjk-ideographic',
  'simp-chinese-informal',
  'trad-chinese-informal',
  'simp-chinese-formal',
  'trad-chinese-formal',
  'cjk-decimal',
  'katakana',
  'hiragana',
  'katakana-iroha',
  'hiragana-iroha',
  'hebrew',
  'armenian',
  'georgian',
])

const UNSAFE_LIST_STYLE_DECLARATION = /(?:[()\\'"{}]|\/\*|\*\/|url|image)/iu

/**
 * 净化列表节点的 `list-style` / `list-style-type` 样式声明：
 * - 复用引号与括号感知的 `splitCssDeclarations` 拆分声明，阻断引号/括号内分号偷渡；
 * - 拒绝含括号、引号、反斜杠、注释、花括号以及 `url`/`image` 的整条声明；
 * - 支持跨行 `!important` 解析，并在 `list-style` 简写中校验 `inside`/`outside` 最多出现 1 次；
 * - 仅允许标准列表标记类型关键字（`list-style` 简写可附带至多 1 个 `inside`/`outside` 及作为 image 的 `none`）；
 * - 统一规范输出为 `list-style-type: <keyword>`。
 */
export function sanitizeListMarkerStyle(raw: string | null | undefined): string | null {
  if (!raw || typeof raw !== 'string') return null
  if (raw.includes('/*') || raw.includes('*/')) return null
  const declarations = splitCssDeclarations(raw)
  if (!declarations) return null
  let selectedKeyword: string | null = null
  let selectedImportant = false

  for (const declaration of declarations) {
    const trimmed = declaration.trim()
    if (!trimmed) continue
    const match = /^(list-style(?:-type)?)\s*:\s*([\s\S]+)$/iu.exec(trimmed)
    if (!match) continue
    if (UNSAFE_LIST_STYLE_DECLARATION.test(trimmed)) continue

    const prop = match[1]!.toLowerCase()
    const rawValue = match[2]!.trim()
    const importantMatch = /^([\s\S]*?)\s*(!\s*important)$/iu.exec(rawValue)
    const isImportant = Boolean(importantMatch)
    const valueBody = (importantMatch ? importantMatch[1]! : rawValue).trim()
    if (!valueBody || valueBody.includes('!')) continue

    // 按 CSS ASCII 空白拆分词元（不拆分 U+00A0 NBSP），与 Rust rich_style.rs 的 split_ascii_whitespace 对齐
    const words = valueBody.toLowerCase().split(/[ \t\n\r\f]+/).filter(Boolean)
    let keyword: string | null = null
    if (prop === 'list-style-type') {
      if (words.length === 1 && ALLOWED_LIST_STYLE_TYPES.has(words[0]!)) {
        keyword = words[0]!
      }
    } else {
      const positionCount = words.filter((word) => word === 'inside' || word === 'outside').length
      if (positionCount <= 1) {
        const nonPosition = words.filter((word) => word !== 'inside' && word !== 'outside')
        // 按 CSS list-style 简写规范：仅含 inside/outside 时省略的 type 默认为 disc
        if (positionCount === 1 && nonPosition.length === 0) {
          keyword = 'disc'
        } else if (nonPosition.length === 1 && ALLOWED_LIST_STYLE_TYPES.has(nonPosition[0]!)) {
          keyword = nonPosition[0]!
        } else if (
          nonPosition.length === 2
          && (nonPosition[0] === 'none' || nonPosition[1] === 'none')
        ) {
          const candidate = nonPosition[0] === 'none' ? nonPosition[1]! : nonPosition[0]!
          if (ALLOWED_LIST_STYLE_TYPES.has(candidate)) {
            keyword = candidate
          }
        }
      }
    }

    if (!keyword) continue
    if (!selectedImportant || isImportant) {
      selectedKeyword = keyword
      selectedImportant = isImportant
    }
  }

  return selectedKeyword ? `list-style-type: ${selectedKeyword}` : null
}

/**
 * 保留列表标记属性（含 orderedList 的 style/reversed、bulletList/listItem 的 type/style 及 listItem 的 value），
 * 确保首次编辑保存与 JSON 序列化渲染不丢失原题列表样式。
 */
export const ListMarkerAttributes = Extension.create({
  name: 'listMarkerAttributes',
  addGlobalAttributes() {
    return [
      {
        types: ['bulletList', 'listItem'],
        attributes: {
          type: { default: null, parseHTML: el => el.getAttribute('type') },
        },
      },
      {
        types: ['bulletList', 'orderedList', 'listItem'],
        attributes: {
          style: {
            default: null,
            parseHTML: el => sanitizeListMarkerStyle(el.getAttribute('style')),
            renderHTML: attrs => {
              const sanitized = sanitizeListMarkerStyle(
                typeof attrs.style === 'string' ? attrs.style : null,
              )
              return sanitized ? { style: sanitized } : {}
            },
          },
        },
      },
      {
        types: ['orderedList'],
        attributes: {
          reversed: {
            default: false,
            parseHTML: el => el.hasAttribute('reversed'),
            // 与 Rust content_identity.rs 保持一致：布尔 true 或任意字符串（含空串 ""）均视为开启 reversed
            renderHTML: attrs => (
              attrs.reversed === true || typeof attrs.reversed === 'string'
                ? { reversed: '' }
                : {}
            ),
          },
        },
      },
      {
        types: ['listItem'],
        attributes: {
          value: {
            default: null,
            parseHTML: el => parseListOrdinal(el.getAttribute('value')) ?? null,
            renderHTML: attrs => {
              const parsed = parseListOrdinal(String(attrs.value))
              return parsed !== undefined ? { value: String(parsed) } : {}
            },
          },
        },
      },
    ]
  },
})

/** 为 Tiptap 下划线标记附加线型属性（如双下划线、波浪线等） */
export const UnderlineAttributes = Extension.create({
  name: 'underlineAttributes',
  addGlobalAttributes() {
    return [{
      types: ['underline'],
      attributes: {
        lineStyle: {
          default: null,
          parseHTML: el => underlineStyle(el) ?? null,
          renderHTML: attrs => underlineCss(attrs.lineStyle) ? { style: underlineCss(attrs.lineStyle) } : {},
        },
      },
    }]
  },
})

let schema: ReturnType<typeof getSchema> | undefined

/** 与 Rust `rich_validation::tiptap_document_has_non_empty_content` 完全同构的非文本结构/媒体节点集合 */
const TIPTAP_STRUCTURAL_CONTENT_TYPES = new Set([
  'image',
  'mathNode',
  'table',
  'bulletList',
  'orderedList',
  'codeBlock',
  'blockquote',
  'heading',
  'hardBreak',
  'horizontalRule',
])

/** 检查 Tiptap 文档 JSON 是否包含图片、公式、表格、列表等非文本结构性节点 */
export function tiptapDocumentHasStructuralContent(root: unknown): boolean {
  const stack: unknown[] = [root]
  while (stack.length > 0) {
    const current = stack.pop()
    if (!current || typeof current !== 'object') continue
    const node = current as { type?: unknown; content?: unknown }
    if (typeof node.type === 'string' && TIPTAP_STRUCTURAL_CONTENT_TYPES.has(node.type)) {
      return true
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) {
        stack.push(child)
      }
    }
  }
  return false
}

/** 使用通用桌面端 Tiptap Schema 将结构化 JSON 文档序列化为标准 HTML */
export function editorDocumentHtml(document: NonNullable<RichContent['document']>) {
  schema ??= getSchema([
    EditorStarterKit,
    UnderlineAttributes,
    ListMarkerAttributes,
    Subscript,
    Superscript,
    TableKit.configure({ table: false, tableRow: false }),
    BaseEditorTable,
    BaseEditorTableRow,
    EditorImage,
    EditorMath,
  ])
  const node = schema.nodeFromJSON(normalizeEditorMedia(document))
  if (node.type !== schema.topNodeType) throw new Error('文档缺少根节点')
  node.check()
  return getHTMLFromFragment(node.content, schema)
}

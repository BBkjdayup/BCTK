import type { JSONContent } from '@tiptap/core'
import type {
  DocumentEntryOptionStyle,
  DocumentEntryTemplate,
  DocumentEntryTemplateConfig,
  RichContent,
} from '../types/domain'
import { clonePlain } from './clonePlain'
import { editorDocumentHtml } from './tiptapSchema'

export const DEFAULT_DOCUMENT_ENTRY_TEMPLATE_ID = 'labeled_fields_v1'

export const DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG: DocumentEntryTemplateConfig = {
  schemaVersion: 1,
  typeMarker: '题型：',
  stemMarker: '题目：',
  answerMarker: '答案：',
  explanationMarker: '解析：',
  optionStyle: 'letter_dot',
  questionSeparator: '---',
  compatibleDefaultMarkers: true,
  recognizeQuestionNumbers: true,
  stripRecognizedQuestionNumbers: true,
  stemPrompt: '这里输入题目的题干',
  optionPrompt: '这里输入选项',
  answerPrompt: '这里输入参考答案',
  explanationPrompt: '这里输入解析，可以不填',
}

export function systemDocumentEntryTemplate(): DocumentEntryTemplate {
  return {
    id: DEFAULT_DOCUMENT_ENTRY_TEMPLATE_ID,
    name: '默认字段模板',
    config: clonePlain(DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG),
    isBuiltIn: true,
    isDefault: true,
    createdAt: 0,
    updatedAt: 0,
  }
}

export function normalizeDocumentEntryTemplateConfig(
  config: DocumentEntryTemplateConfig,
): DocumentEntryTemplateConfig {
  return {
    ...clonePlain(config),
    recognizeQuestionNumbers: config.recognizeQuestionNumbers ?? true,
    stripRecognizedQuestionNumbers: config.stripRecognizedQuestionNumbers ?? true,
  }
}

function optionMarker(style: DocumentEntryOptionStyle, letter: string) {
  if (style === 'letter_comma') return `${letter}、`
  if (style === 'letter_parentheses') return `（${letter}）`
  if (style === 'letter_brackets') return `【${letter}】`
  return `${letter}. `
}

export function buildDocumentEntryTemplateExample(config: DocumentEntryTemplateConfig) {
  const option = (letter: string) => (
    `${optionMarker(config.optionStyle, letter)}${config.optionPrompt} ${letter}`
  )
  const separator = config.questionSeparator ? `\n${config.questionSeparator}\n` : '\n'
  return [
    `${config.typeMarker}可不填，软件会根据选项和答案自动识别`,
    `${config.stemMarker}${config.stemPrompt}`,
    `${option('A')}（选择题时填写）`,
    `${option('B')}（选择题时填写）`,
    `${option('C')}（选择题时填写）`,
    `${option('D')}（选择题时填写）`,
    `${config.answerMarker}A`,
    `${config.explanationMarker}${config.explanationPrompt}`,
    separator,
    `${config.typeMarker}可不填`,
    config.recognizeQuestionNumbers !== false
      ? `2. ${config.stemPrompt}`
      : `${config.stemMarker}${config.stemPrompt}`,
    `${config.answerMarker}${config.answerPrompt}`,
    `${config.explanationMarker}${config.explanationPrompt}`,
  ].join('\n').replace(/\n{3,}/gu, '\n\n')
}

function normalizedComparable(value: string) {
  return value.normalize('NFKC').replace(/\s+/gu, '').toLocaleLowerCase('zh-CN')
}

function markerError(label: string, value: string) {
  if (!value.trim()) return `${label}不能为空。`
  if ([...value].length > 24) return `${label}不能超过 24 个字符。`
  if (/[\r\n\u0000-\u001f\u007f]/u.test(value)) return `${label}不能包含换行或控制字符。`
  return ''
}

export function validateDocumentEntryTemplateConfig(config: DocumentEntryTemplateConfig) {
  if (config.schemaVersion !== 1) return '录题模板的数据版本无效。'
  const markers: Array<[string, string]> = [
    ['题型标记', config.typeMarker],
    ['题目标记', config.stemMarker],
    ['答案标记', config.answerMarker],
    ['解析标记', config.explanationMarker],
  ]
  for (const [label, marker] of markers) {
    const error = markerError(label, marker)
    if (error) return error
  }
  const comparable = markers.map(([, marker]) => normalizedComparable(marker))
  if (new Set(comparable).size !== comparable.length) return '四个字段标记不能相同。'
  for (let left = 0; left < comparable.length; left += 1) {
    for (let right = 0; right < comparable.length; right += 1) {
      if (left !== right && comparable[left]?.startsWith(comparable[right] ?? '')) {
        return '字段标记之间不能互为开头，否则识别时无法区分。'
      }
    }
  }
  if (!['letter_dot', 'letter_comma', 'letter_parentheses', 'letter_brackets']
    .includes(config.optionStyle)) return '选项格式无效。'
  if ([...config.questionSeparator].length > 24) return '题目分隔线不能超过 24 个字符。'
  if (/[\r\n\u0000-\u001f\u007f]/u.test(config.questionSeparator)) {
    return '题目分隔线不能包含换行或控制字符。'
  }
  const prompts: Array<[string, string]> = [
    ['题目提示', config.stemPrompt],
    ['选项提示', config.optionPrompt],
    ['答案提示', config.answerPrompt],
    ['解析提示', config.explanationPrompt],
  ]
  for (const [label, prompt] of prompts) {
    if ([...prompt].length > 100) return `${label}不能超过 100 个字符。`
    if (/[\r\n\u0000-\u001f\u007f]/u.test(prompt)) return `${label}不能包含换行或控制字符。`
  }
  return ''
}

interface PrefixReplacement {
  consumed: number
  replacement: string
}

function leadingWhitespaceLength(value: string) {
  return value.length - value.trimStart().length
}

function primaryMarkerReplacement(
  line: string,
  from: DocumentEntryTemplateConfig,
  to: DocumentEntryTemplateConfig,
  allowQuestionSeparator = true,
): PrefixReplacement | null {
  const indentationLength = leadingWhitespaceLength(line)
  const body = line.slice(indentationLength)
  const pairs: Array<[string, string]> = [
    [from.typeMarker, to.typeMarker],
    [from.stemMarker, to.stemMarker],
    [from.answerMarker, to.answerMarker],
    [from.explanationMarker, to.explanationMarker],
  ]
  for (const [oldMarker, newMarker] of pairs) {
    if (body.startsWith(oldMarker)) {
      return {
        consumed: indentationLength + oldMarker.length,
        replacement: `${line.slice(0, indentationLength)}${newMarker}`,
      }
    }
  }
  const option = matchOptionMarker(body, from.optionStyle)
  if (option) {
    return {
      consumed: indentationLength + option.consumed,
      replacement: `${line.slice(0, indentationLength)}${optionMarker(to.optionStyle, option.letter)}`,
    }
  }
  if (allowQuestionSeparator && from.questionSeparator && body.trim() === from.questionSeparator) {
    return {
      consumed: line.length,
      replacement: to.questionSeparator,
    }
  }
  return null
}

export function matchOptionMarker(value: string, style: DocumentEntryOptionStyle) {
  const patterns: Record<DocumentEntryOptionStyle, RegExp> = {
    letter_dot: /^([A-HＡ-Ｈ])\s*[.．]\s*/iu,
    letter_comma: /^([A-HＡ-Ｈ])\s*、\s*/iu,
    letter_parentheses: /^[（(]\s*([A-HＡ-Ｈ])\s*[）)]\s*/iu,
    letter_brackets: /^【\s*([A-HＡ-Ｈ])\s*】\s*/iu,
  }
  const match = value.match(patterns[style])
  if (!match?.[1]) return null
  return {
    letter: match[1].normalize('NFKC').toUpperCase(),
    consumed: match[0].length,
  }
}

function replaceLineText(
  value: string,
  from: DocumentEntryTemplateConfig,
  to: DocumentEntryTemplateConfig,
) {
  let count = 0
  const text = value.split(/\r\n|\r|\n/u).map((line) => {
    const replacement = primaryMarkerReplacement(line, from, to)
    if (!replacement) return line
    count += 1
    return replacement.replacement + line.slice(replacement.consumed)
  }).join('\n')
  return { text, count }
}

function escapePlainHtml(value: string) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** 允许递归转换子块标记的容器块类型（表格结构不直接拆解以免破坏 schema 或误改单元格数据） */
const CONTAINER_BLOCK_TYPES = new Set([
  'blockquote',
  'bulletList',
  'orderedList',
  'listItem',
])

const NON_CONVERTIBLE_BLOCK_TYPES = new Set([
  'table',
  'tableRow',
  'tableCell',
  'tableHeader',
  'horizontalRule',
])

/** 比较两个 Tiptap 文本节点的 `marks` 序列是否等价，用于安全合并因换行拆分出的相邻文本段 */
function hasSameMarks(left: JSONContent, right: JSONContent): boolean {
  const leftMarks = left.marks
  const rightMarks = right.marks
  if (!leftMarks?.length && !rightMarks?.length) return true
  if (!leftMarks || !rightMarks || leftMarks.length !== rightMarks.length) return false
  return JSON.stringify(leftMarks) === JSON.stringify(rightMarks)
}

/** 从转换后的 Tiptap 文档结构同构提取纯文本，保证 `plainText` 与 `document`/`html` 完全一致 */
function extractDocumentPlainText(doc: JSONContent, delimitMath = false): string {
  const readInline = (node: JSONContent): string => {
    if (node.type === 'text') return node.text ?? ''
    if (node.type === 'hardBreak') return '\n'
    if (node.type === 'mathNode') {
      const latex = String(node.attrs?.latex ?? '').trim()
      if (!latex) return ''
      return delimitMath ? `\\(${latex}\\)` : latex
    }
    if (node.type === 'image') return String(node.attrs?.alt ?? '')
    if (node.type === 'horizontalRule') return '---'
    return (node.content ?? []).map(readInline).join('')
  }

  const readBlock = (node: JSONContent): string => {
    if (node.type === 'horizontalRule') return '---'
    if (
      node.type === 'doc'
      || node.type === 'blockquote'
      || node.type === 'bulletList'
      || node.type === 'orderedList'
      || node.type === 'listItem'
      || node.type === 'table'
      || node.type === 'tableCell'
      || node.type === 'tableHeader'
    ) {
      return (node.content ?? []).map(readBlock).join('\n')
    }
    if (node.type === 'tableRow') {
      return (node.content ?? []).map(readBlock).join('\t')
    }
    return (node.content ?? []).map(readInline).join('')
  }

  return readBlock(doc)
}

function leadingPureText(nodes: JSONContent[]): string {
  let prefix = ''
  for (const node of nodes) {
    if (node.type !== 'text') break
    prefix += node.text ?? ''
  }
  return prefix
}

function convertInlineLine(
  nodes: JSONContent[],
  from: DocumentEntryTemplateConfig,
  to: DocumentEntryTemplateConfig,
) {
  // 仅当整行全部由文本节点构成（不含 mathNode/image 等非文本节点）时，才允许匹配题目分隔线
  const onlyTextNodes = nodes.every((node) => node.type === 'text')
  const text = leadingPureText(nodes)
  const replacement = primaryMarkerReplacement(text, from, to, onlyTextNodes)
  if (!replacement) return { nodes, count: 0 }

  let remaining = replacement.consumed
  let inserted = false
  const converted = nodes.flatMap((node) => {
    if (node.type !== 'text' || remaining <= 0) return [node]
    const current = node.text ?? ''
    const removed = Math.min(current.length, remaining)
    // 跳过行首空文本节点 `{ type: 'text', text: '' }`，确保新标记继承真实标记节点的 marks
    if (removed === 0) return []
    remaining -= removed
    const suffix = current.slice(removed)
    if (!inserted) {
      inserted = true
      const nextText = replacement.replacement + suffix
      return nextText.length > 0 ? [{ ...node, text: nextText }] : []
    }
    return suffix ? [{ ...node, text: suffix }] : []
  })
  if (!inserted && replacement.replacement) {
    converted.unshift({ type: 'text', text: replacement.replacement })
  }
  return { nodes: converted, count: 1 }
}

function convertBlock(
  block: JSONContent,
  from: DocumentEntryTemplateConfig,
  to: DocumentEntryTemplateConfig,
): { block: JSONContent; count: number } {
  const cloned = clonePlain(block)
  if (!cloned.content?.length || NON_CONVERTIBLE_BLOCK_TYPES.has(cloned.type ?? '')) {
    return { block: cloned, count: 0 }
  }
  if (CONTAINER_BLOCK_TYPES.has(cloned.type ?? '')) {
    let count = 0
    cloned.content = cloned.content.map((child) => {
      const converted = convertBlock(child, from, to)
      count += converted.count
      return converted.block
    })
    return { block: cloned, count }
  }

  const result: JSONContent[] = []
  let line: JSONContent[] = []
  let count = 0
  let mergeNextTextIntoResult = false

  /** 向结果列表追加节点；仅在文本换行拼接边界合并同 marks 的相邻文本段 */
  const appendResultNode = (node: JSONContent, allowMergeWithPrevious: boolean) => {
    if (node.type === 'text') {
      if (!node.text) return
      const prev = result[result.length - 1]
      if (allowMergeWithPrevious && prev?.type === 'text' && hasSameMarks(prev, node)) {
        prev.text = `${prev.text ?? ''}${node.text}`
        return
      }
    }
    result.push(node)
  }

  const flush = () => {
    const converted = convertInlineLine(line, from, to)
    for (let idx = 0; idx < converted.nodes.length; idx += 1) {
      const node = converted.nodes[idx]!
      appendResultNode(node, idx === 0 && mergeNextTextIntoResult)
      if (idx === 0) mergeNextTextIntoResult = false
    }
    count += converted.count
    line = []
  }

  for (const child of cloned.content) {
    if (child.type === 'hardBreak') {
      flush()
      mergeNextTextIntoResult = false
      result.push(child)
      continue
    }
    if (child.type === 'text' && /\r|\n/u.test(child.text ?? '')) {
      // 按换行拆分为多个文本段并保留原 marks：首段并入当前行、中间段独立转换、尾段留待与后续同段节点拼接
      const parts = (child.text ?? '').split(/\r\n|\r|\n/u)
      for (let idx = 0; idx < parts.length; idx += 1) {
        const part = parts[idx]!
        if (part.length > 0) {
          line.push({ ...clonePlain(child), text: part })
        }
        if (idx < parts.length - 1) {
          flush()
          appendResultNode({ ...clonePlain(child), text: '\n' }, true)
          mergeNextTextIntoResult = true
        }
      }
      continue
    }
    line.push(child)
  }
  flush()
  if (result.length > 0) {
    cloned.content = result
  } else {
    delete cloned.content
  }
  return { block: cloned, count }
}

export function convertDocumentEntryMarkers(
  source: RichContent,
  from: DocumentEntryTemplateConfig,
  to: DocumentEntryTemplateConfig,
) {
  if (
    source.schemaVersion !== 2
    || source.editor !== 'tiptap'
    || source.document?.type !== 'doc'
  ) {
    const converted = replaceLineText(source.plainText, from, to)
    if (converted.count === 0) {
      return {
        source: clonePlain(source),
        replacementCount: 0,
      }
    }
    const nextHtml = source.html.trim()
      ? converted.text.split(/\r?\n/u).map(line => `<p>${escapePlainHtml(line)}</p>`).join('')
      : source.html
    return {
      source: { ...clonePlain(source), html: nextHtml, plainText: converted.text },
      replacementCount: converted.count,
    }
  }

  let replacementCount = 0
  const sourceDocument = source.document as JSONContent
  const document = clonePlain(sourceDocument)
  document.content = (document.content ?? []).map((block) => {
    const converted = convertBlock(block, from, to)
    replacementCount += converted.count
    return converted.block
  })
  if (replacementCount === 0) {
    return {
      source: clonePlain(source),
      replacementCount: 0,
    }
  }
  const nextHtml = editorDocumentHtml(document)
  const normalizePlainText = (value: string) => value.replace(/\r\n|\r/gu, '\n').trim()
  // 按转换后的 Tiptap 文档结构同构推导 plainText，容忍首尾空白与 CRLF/LF 差异以准确保留公式定界符
  const preserveMathDelimiters = normalizePlainText(extractDocumentPlainText(sourceDocument, true))
    === normalizePlainText(source.plainText)
  let nextPlainText = extractDocumentPlainText(document, preserveMathDelimiters)
  if (source.plainText === source.plainText.trim()) {
    nextPlainText = nextPlainText.trim()
  }
  return {
    source: {
      ...clonePlain(source),
      document,
      html: nextHtml,
      plainText: nextPlainText,
    },
    replacementCount,
  }
}

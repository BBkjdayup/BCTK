import { emphasisMarks, normalizeUnderlines, underlineStyle, underlineAttributes } from './underline'
import { markerType, orderedLabel, orderedStart, parseListOrdinal } from './orderedList'
import type { Paper, QuestionTypeDefinition, RichContent } from '../types/domain'
import { mediaKey, publicationHtml } from './publicationHtml'
import { questionTypeBehavior } from './questionTypes'
import { choiceAnswerPositions, hasStructuredChoiceContent, judgmentChoicePosition, plainChoiceText, uniqueChoiceIndex } from './choiceAnswer'
import { richContentSearchText } from './richContent'
import { escapeHtml } from './formatters'
import type { PreparedImage } from './miniProgramMedia'

// Keep this publication limit aligned with cloud/src/mini/assets.rs.
const MAX_TABLE_SPAN = 1000

const escape = (text: string) => escapeHtml(text, { escapeSingleQuote: false })
function preserveSpaces(text: string) {
  return text.replace(/\t/gu, '    ').replace(/^ +| +$| {2,}/gu, spaces => '&nbsp;'.repeat(spaces.length))
}
function publishedField(value: RichContent, label: string): RichContent {
  const html = publicationHtml(value, label)
  return { schemaVersion: 1, html, plainText: value.plainText || '' }
}
function content(value: RichContent, label: string, media?: Map<string, PreparedImage>, preflight = false, markTabs = false, preserveTabs = false, compareOptions = false) {
  const sourceText = (text: string) => {
    const escaped = escape(markTabs ? text.replace(/\t/gu, '⇥   ') : text)
    return preserveTabs ? escaped.replace(/\t/gu, '&#9;') : escaped
  }
  const html = value.html
  const doc = new DOMParser().parseFromString(html, 'text/html')
  normalizeUnderlines(doc)
  if (doc.querySelector('video,audio,iframe')) {
    throw new Error(`${label}含不支持的附件或缺失的媒体内容，请先检查原题。`)
  }
  // Whitelist formatting supported by native rich-text; no links, event handlers, or remote resources.
  const tags = new Set(['p', 'div', 'span', 'strong', 'b', 'em', 'i', 'u', 's', 'sub', 'sup', 'br', 'ul', 'ol', 'li', 'table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th'])
  function render(node: Node): string {
    if (node.nodeType === Node.TEXT_NODE) {
      const text = sourceText(node.textContent || '')
      if (node.parentElement?.closest('pre,code')) {
        return text.replace(/\r\n?|\n/gu, '<br/>').replace(/\t/gu, '&nbsp;'.repeat(4)).replace(/ /gu, '&nbsp;')
      }
      if (!text.trim() && !node.parentElement?.closest('p,div,span,strong,b,em,i,u,s,del,strike,sub,sup,li,td,th')) return text
      return preserveSpaces(text)
    }
    if (!(node instanceof Element)) return ''
    if (node.namespaceURI !== 'http://www.w3.org/1999/xhtml') {
      throw new Error(`${label}包含未转换的公式或图形，请在编辑器转换后重新保存。`)
    }
    if (node.hasAttribute('data-latex') || node.tagName === 'IMG') {
      const key = mediaKey(node)
      const prepared = media?.get(key) ?? (preflight ? { id: compareOptions ? key : 'preflight', width: 1 } : undefined)
      if (!prepared) throw new Error(`${label}图片或公式资源尚未就绪，暂不能发布。`)
      const requested = Number(node.getAttribute('width'))
      const width = node.tagName === 'IMG' && !node.hasAttribute('data-latex') && Number.isFinite(requested) && requested > 0
        ? Math.min(prepared.width, requested) : prepared.width
      return `<img src="tkasset:${escape(prepared.id)}" data-width="${Math.ceil(width)}"${prepared.height ? ` data-height="${Math.max(1, Math.ceil(prepared.height * width / prepared.width))}"` : ''} alt="${escape(node.getAttribute('data-latex') || node.getAttribute('alt') || '题目图片')}"/>`
    }
    if (['SCRIPT', 'STYLE', 'IFRAME', 'OBJECT'].includes(node.tagName)) return ''
    const raw = node.tagName.toLowerCase()
    const tag = raw === 'strike' || raw === 'del' ? 's' : raw
    if ((tag === 'ol' || tag === 'ul') && (node.hasAttribute('start') || node.hasAttribute('reversed') || markerType(node) || [...node.children].some(item => item.tagName === 'LI' && (item.hasAttribute('value') || markerType(item))))) {
      const items = [...node.children].filter(child => child.tagName === 'LI')
      const step = node.hasAttribute('reversed') ? -1 : 1
      let number = orderedStart(node)
      return items.map(child => {
        number = parseListOrdinal(child.getAttribute('value')) ?? number
        const body = [...child.childNodes].map(render).join('')
        const type = markerType(child) || markerType(node) || (tag === 'ul' ? 'disc' : '1')
        if (type === 'unsupported') throw new Error(label + '使用了学员端无法还原的列表标记，请核对并转换为文字标号。')
        const bullets: Record<string, string> = {none:'', disc:'• ', circle:'○ ', square:'▪ '}
        const prefix = bullets[type] ?? orderedLabel(number, type) + '. '
        number = Math.min(2147483647, Math.max(-2147483648, number + step))
        return body.startsWith('<p>') ? body.replace('<p>', '<p>' + prefix) : '<div>' + prefix + body + '</div>'
      }).join('')
    }
    let inner = [...node.childNodes].map(render).join('')
    if (tag === 'span' || tag === 'u') {
      const marks = emphasisMarks(node)
      for (const mark of marks.reverse()) inner = '<' + mark + '>' + inner + '</' + mark + '>'
      if (tag === 'span' && (compareOptions || marks.length) && !underlineStyle(node)) return inner
    }
    const decoration = underlineStyle(node)
    if ((tag === 'span' || tag === 'u') && decoration) return '<u' + underlineAttributes(decoration) + '>' + inner + '</u>'
    if (tag === 'pre') return '<div>' + inner + '</div>'
    if (/^h[1-6]$/u.test(tag)) return '<p>' + inner + '</p>'
    if (!tags.has(tag)) return inner
    if (tag === 'br') return '<br/>'
    let attributes = ''
    if (tag === 'td' || tag === 'th') {
      for (const name of ['colspan', 'rowspan']) {
        const value = node.getAttribute(name)
        if (value === null) continue
        if (!/^[1-9]\d{0,3}$/.test(value) || Number(value) > MAX_TABLE_SPAN) {
          throw new Error(`${label}的表格合并行列数无效，仅支持 1–${MAX_TABLE_SPAN} 的整数，请检查原题。`)
        }
        attributes += ` ${name}="${value}"`
      }
    }
    return `<${tag}${attributes}>${inner}</${tag}>`
  }
  return html ? [...doc.body.childNodes].map(render).join('') : sourceText(value.plainText || '').split(/\r\n?|\n/u).map(preserveSpaces).join('<br/>')
}

export function identicalLearnerOptions(options: RichContent[]) {
  const seen = new Set<string>()
  for (const option of options) {
    try {
      const visible = content(publishedField(option, '选项'), '选项', undefined, true, false, false, true)
      if (seen.has(visible)) return true
      seen.add(visible)
    } catch {
      // An unsupported attachment can still be saved and edited in the desktop question bank.
    }
  }
  return false
}

export function miniProgramPaper(paper: Paper, definitions?: readonly QuestionTypeDefinition[], media?: Map<string, PreparedImage>, preflight = false) {
  if (paper.status !== 'saved' || !paper.items.length) throw new Error('请先保存包含题目的试卷')
  const questions = [...paper.items].sort((a, b) => a.position - b.position).map((item, n) => {
    const q = item.snapshot, label = `第 ${n + 1} 题`
    const behavior = questionTypeBehavior(q.type, definitions)
    const choice = behavior === 'single_choice' || behavior === 'multiple_choice'
    const options = choice ? [...q.options].sort((a, b) => a.position - b.position) : []
    const answerField = publishedField(q.answer, label + '答案')
    const optionFields = options.map((o, i) => publishedField(o.content, label + '选项' + String.fromCharCode(65 + i)))
    const answerText = richContentSearchText(answerField).trim()
    let positions: number[] | undefined
    if (choice && !hasStructuredChoiceContent(answerField)) {
      if (q.type === 'true_false') {
        const index = judgmentChoicePosition(answerField, optionFields)
        if (index >= 0) positions = [index]
      } else {
        const optionTexts = () => optionFields.map(plainChoiceText)
        positions = choiceAnswerPositions(answerText, options.length, behavior === 'single_choice' ? optionTexts : undefined)
        if (!positions) {
          const index = uniqueChoiceIndex(optionTexts(), answerText)
          if (index >= 0) positions = [index]
        }
      }
    }
    if (choice && (!positions?.length || new Set(positions).size !== positions.length || positions.some(i => !options[i]) || (behavior === 'single_choice' && positions.length !== 1))) {
      throw new Error(`${label}的正确选项无法确定，请先将答案整理为 A 或 A、C 等选项字母。`)
    }
    const renderOption = (i: number, markTabs = false) =>
      content(optionFields[i]!, label + '选项' + String.fromCharCode(65 + i), media, preflight, markTabs)
    const renderedOptions = options.map((_, i) => renderOption(i))
    const tabOptions = optionFields.map(field => (field.html
      ? new DOMParser().parseFromString(field.html, 'text/html').body.textContent ?? ''
      : field.plainText).includes('\t'))
    const hasTabs = tabOptions.some(Boolean)
    const visible = hasTabs ? renderedOptions.map(html => new DOMParser().parseFromString(html, 'text/html').body.textContent) : []
    const studentOptions = !hasTabs ? renderedOptions : renderedOptions.map((html, i) => {
      return tabOptions[i] && visible.some((text, j) => i !== j && text === visible[i])
        ? renderOption(i, true) : html
    })
    if (hasTabs && studentOptions.some((html, i) => {
      if (html === renderedOptions[i]) return false
      const marked = new DOMParser().parseFromString(html, 'text/html').body.textContent
      return visible.some((text, j) => j !== i && text === marked && studentOptions[j] === renderedOptions[j])
    })) throw new Error(label + '的 Tab 标记与其他选项文字相同，请在原题明确标注缩进后发布。')
    const answer = content(answerField, label + '答案', media, preflight, false, !choice)
    if (!choice) {
      const body = new DOMParser().parseFromString(answer, 'text/html').body
      if (!(body.textContent ?? '').trim() && !body.querySelector('img,table')) throw new Error(label + '的参考答案为空，请打开原题核对。')
    }
    return {
      metadata: { sourceId: q.id, revision: q.contentVersion, subjectId:q.subjectId, subjectName:q.subjectName,
        chapterId:q.chapterId, chapterName:q.chapterName, tags:(q.tags || []).map(tag => tag.name), tagIds:(q.tags || []).map(tag => tag.id) },
      id: item.id, kind: choice ? (behavior === 'single_choice' ? 'single' : 'multiple') : 'text',
      stem: content(publishedField(q.stem, label + '题干'), label + '题干', media, preflight),
      options: options.map((o, i) => ({ id: o.id, content: studentOptions[i]! })),
      correctChoices: positions?.map(i => options[i]!.id) ?? [],
      answer, explanation: content(publishedField(q.explanation, label + '解析'), label + '解析', media, preflight),
    }
  })
  return { title: paper.title, questions }
}

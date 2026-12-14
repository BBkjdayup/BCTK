import type { RichContent } from '../types/domain'
import { normalizeManagedResourceId } from './resourceId'
import { htmlVisibleText } from './richContent'
import {
  EditorStarterKit,
  ListMarkerAttributes,
  UnderlineAttributes,
  editorDocumentHtml,
  sanitizeListMarkerStyle,
} from './tiptapSchema'

// 保持向后兼容：原样重导出已迁至 tiptapSchema.ts 的通用 Tiptap 核心扩展与序列化工具
export {
  EditorStarterKit,
  ListMarkerAttributes,
  UnderlineAttributes,
  editorDocumentHtml,
  sanitizeListMarkerStyle,
}

export function publicationHtml(value: RichContent, label: string) {
  const html = value.html?.trim() ? value.html : ''
  if (/<(?:math|svg)\b/iu.test(html)) {
    const cached = new DOMParser().parseFromString(html, 'text/html')
    if ([...cached.querySelectorAll('math,svg')].some(element => !element.parentElement?.closest('[data-latex]'))) {
      throw new Error(label + '包含未转换的公式或图形，请在编辑器转换后重新保存。')
    }
  }
  if (value.schemaVersion !== 2 || !value.document) {
    if (html && value.plainText?.trim()) {
      const body = new DOMParser().parseFromString(html, 'text/html').body
      if (!body.textContent?.trim() && !body.querySelector('img,table,[data-latex],math,svg,video,audio,iframe,object')) return ''
    }
    return html
  }
  const containsAttachment = /<img\b|\bdata-latex\s*=|<table\b/iu.test(html)
  const containsScriptMark = /<(?:sub|sup)\b/iu.test(html) || /"type"\s*:\s*"(?:superscript|subscript)"/u.test(JSON.stringify(value.document))
  let rendered: string
  try {
    rendered = editorDocumentHtml(value.document)
  } catch {
    throw new Error(`${label}含不支持的文档结构或缺失的媒体内容，请先检查原题。`)
  }
  const selector = 'img,[data-latex],table'
  const parser = new DOMParser()
  const editor = parser.parseFromString(rendered, 'text/html').body
  if (!(editor.textContent ?? '').trim() && !editor.querySelector(selector)) {
    const cached = parser.parseFromString(html, 'text/html').body
    return (cached.textContent ?? '').trim() || cached.querySelector(selector) ? html : ''
  }
  if (containsAttachment) {
    const cached = parser.parseFromString(html, 'text/html').body
    const kind = (el: Element) => el.hasAttribute('data-latex') ? 'formula' : el.tagName
    const cachedMedia = [...cached.querySelectorAll(selector)], editorMedia = [...editor.querySelectorAll(selector)]
    // When both representations describe the same media slots, their contents
    // and order come from the editor, just like ordinary printed choice text.
    if (editorMedia.length === cachedMedia.length && editorMedia.every((el, i) => kind(el) === kind(cachedMedia[i]!))) return rendered
    if (!editorMedia.length && !containsScriptMark) {
      cachedMedia.forEach(el => el.remove())
      const words = htmlVisibleText(cached)
      if (!words) return rendered
      if (words === htmlVisibleText(editor)) return html
    }
    throw new Error(`${label}的文档与缓存中的图片、公式或表格不一致，请打开原题核对后再发布。`)
  }
  return rendered
}

export function mediaKey(element: Element) {
  const latex = element.getAttribute('data-latex')
  if (latex !== null) return 'formula:' + latex
  const id = normalizeManagedResourceId(element.getAttribute('data-resource-id'))
  if (id) return 'image:' + id
  const source = element.getAttribute('src') || ''
  if (/^data:image\/(png|jpeg);base64,[A-Za-z0-9+/]+=*$/u.test(source)) return 'inline:' + source
  throw new Error('图片没有本地资源编号，请先重新导入图片；不能发布外部图片链接。')
}

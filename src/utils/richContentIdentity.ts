import { decorationState, emphasisMarks } from './underline'
import { markerType, orderedStart, parseListOrdinal } from './orderedList'
import type { RichContent } from '../types/domain'
import { normalizeManagedResourceId } from './resourceId'
import { editorDocumentHtml } from './tiptapSchema'
type Identity = { key: string; comparable: boolean }
const textIdentities = new WeakMap<RichContent, { source: string; identity: Identity }>()
const MERGEABLE_INLINE_MARKS = new Set(['strong', 'em', 's', 'u', 'sup', 'sub', 'code'])
const INLINE_MARK_RANK: Record<string, number> = {
  strong: 0,
  em: 1,
  s: 2,
  u: 3,
  sup: 4,
  sub: 5,
  code: 6,
}

/**
 * 与桌面端 Rust `push_down_inline_marks` 保持完全一致：
 * 将行内格式标记（含非 `<pre>` 内的行内 `code`）下推至叶子内容并按固定优先级排序去重，
 * 消除多子嵌套与内外层顺序差异造成的指纹不一致。
 */
function pushDownInlineMarks(tokens: [string, string][]): [string, string][] {
  const output: [string, string][] = []
  let inPre = 0
  const activeMarks: [string, string][] = []
  const openIsInline: boolean[] = []

  for (const [kind, detail] of tokens) {
    if (kind.startsWith('open:')) {
      const tag = kind.slice(5)
      if (tag === 'pre') {
        inPre += 1
        openIsInline.push(false)
        output.push([kind, detail])
      } else if (INLINE_MARK_RANK[tag] !== undefined && !(tag === 'code' && inPre > 0)) {
        activeMarks.push([tag, detail])
        openIsInline.push(true)
      } else {
        openIsInline.push(false)
        output.push([kind, detail])
      }
    } else if (kind.startsWith('close:')) {
      const tag = kind.slice(6)
      if (tag === 'pre') inPre = Math.max(0, inPre - 1)
      if (openIsInline.pop()) {
        activeMarks.pop()
      } else {
        output.push([kind, detail])
      }
    } else if (kind === 'break' || activeMarks.length === 0) {
      output.push([kind, detail])
    } else {
      const canonicalMarks: Array<{ rank: number; tag: string; detail: string }> = []
      for (const [tag, markDetail] of activeMarks) {
        const existing = canonicalMarks.find(entry => entry.tag === tag)
        if (existing) {
          existing.detail = markDetail
        } else {
          canonicalMarks.push({ rank: INLINE_MARK_RANK[tag] ?? 99, tag, detail: markDetail })
        }
      }
      canonicalMarks.sort((a, b) => a.rank - b.rank)
      for (const mark of canonicalMarks) output.push([`open:${mark.tag}`, mark.detail])
      output.push([kind, detail])
      for (let i = canonicalMarks.length - 1; i >= 0; i -= 1) {
        output.push([`close:${canonicalMarks[i]!.tag}`, ''])
      }
    }
  }
  return output
}

function canonicalizeTokens(tokens: [string, string][]): [string, string][] {
  let current = pushDownInlineMarks(tokens)
  for (let pass = 0; pass < 16; pass += 1) {
    const next: [string, string][] = []
    const openStack: [string, string][] = []
    let lastClosed: [string, string] | null = null
    let inPre = 0
    let changed = false
    for (let i = 0; i < current.length; i += 1) {
      if (
        i + 2 < current.length
        && current[i]![0] === 'open:p'
        && current[i]![1] === ''
        && current[i + 1]![0] === 'break'
        && current[i + 2]![0] === 'close:p'
      ) {
        next.push(current[i]!, current[i + 2]!)
        lastClosed = null
        i += 2
        changed = true
        continue
      }
      const [kind, detail] = current[i]!
      if (kind.startsWith('open:')) {
        const tag = kind.slice(5)
        const mergeable = MERGEABLE_INLINE_MARKS.has(tag) && !(tag === 'code' && inPre > 0)
        if (mergeable && i + 1 < current.length && current[i + 1]![0] === `close:${tag}`) {
          i += 1
          changed = true
          continue
        }
        if (
          mergeable
          && lastClosed
          && lastClosed[0] === tag
          && lastClosed[1] === detail
          && next[next.length - 1]?.[0] === `close:${tag}`
        ) {
          next.pop()
          openStack.push([tag, detail])
          lastClosed = null
          changed = true
          continue
        }
        if (tag === 'pre') inPre += 1
        openStack.push([tag, detail])
        lastClosed = null
        next.push([kind, detail])
      } else if (kind.startsWith('close:')) {
        const tag = kind.slice(6)
        if (tag === 'pre') inPre = Math.max(0, inPre - 1)
        const popped = openStack.pop()
        lastClosed = popped && popped[0] === tag ? popped : null
        next.push([kind, detail])
      } else if (kind === 'text') {
        lastClosed = null
        const prev = next[next.length - 1]
        if (prev?.[0] === 'text') {
          prev[1] += detail
          changed = true
        } else {
          next.push([kind, detail])
        }
      } else {
        lastClosed = null
        next.push([kind, detail])
      }
    }
    current = next
    if (!changed) break
  }
  return current
}

function foldIdentityText(text: string) {
  return text.normalize('NFC').replace(/[！-～]/gu, letter => String.fromCharCode(letter.charCodeAt(0) - 0xfee0))
}

function literalSpacing() {
  let closing = '', escaped = false, previousWord = false, wordPrefix = '', wordBoundary = false, gap = ''
  let lineStart = true
  return (text: string) => {
    let value = ''
    for (const ch of foldIdentityText(text)) {
      if (lineStart && /[ \t\u00a0]/u.test(ch)) { value += ch; continue }
      lineStart = ch === '\n' || ch === '\r'
      const inside = Boolean(closing)
      if (inside) {
        if (escaped) escaped = false
        else if (ch === '\\') escaped = true
        else if (ch === closing) closing = ''
      } else if (ch === '"' || (ch === "'" && (!previousWord || /^(?:[rfbu]|br|rb|fr|rf)$/iu.test(wordPrefix)))) closing = ch
      else if (ch === '“' || ch === '‘') closing = ch === '“' ? '”' : '’'
      const word = /[\p{L}\p{N}_]/u.test(ch)
      const spacedWord = word && !/[\u3000-\u9fff\uac00-\ud7ff]/u.test(ch)
      if (!inside && /[\s\u0085\u200b\ufeff]/u.test(ch)) {
        if (wordBoundary && !/[\u200b\ufeff]/u.test(ch)) gap += ch
      } else {
        if (spacedWord) value += gap
        gap = ''
        wordBoundary = spacedWord
        value += ch
      }
      previousWord = word
      wordPrefix = word ? (wordPrefix + ch).slice(0, 3) : ''
    }
    return value
  }
}

function htmlTokens(html: string, imageContent: (id: string) => string | undefined) {
  let exactText = literalSpacing()
  const tokens: [string, string][] = []
  const doc = new DOMParser().parseFromString(html, 'text/html')
  const pending: { node: Node; closing: boolean }[] = [{ node: doc.body, closing: false }]
  while (pending.length) {
    const { node, closing } = pending.pop()!
    if (node.nodeType === Node.TEXT_NODE) {
      const text = node.parentElement?.closest('pre,code') ? (node.textContent ?? '') : exactText(node.textContent ?? '')
      if (text) {
        const previous = tokens[tokens.length - 1]
        if (previous?.[0] === 'text') previous[1] += text
        else tokens.push(['text', text])
      }
      continue
    }
    if (!(node instanceof Element)) continue
    const raw = node.tagName.toLowerCase()
    const state = decorationState(node)
    const decoration = state.line
    let tag = raw
    if (raw === 'strong' || raw === 'b') tag = state.boldExplicit === false ? 'span' : 'strong'
    else if (raw === 'em' || raw === 'i') tag = state.italicExplicit === false ? 'span' : 'em'
    else if (raw === 's' || raw === 'strike' || raw === 'del') tag = state.strike ? 's' : 'span'
    else if (raw === 'u') tag = decoration ? 'u' : 'span'
    else if (raw === 'span' && decoration) tag = 'u'
    const structural = /^(p|h[1-6]|blockquote|pre|code|[uo]l|li|table|tr|td|th|sup|sub|u|strong|em|s)$/u.test(tag)
    const nestedUnderline = tag !== 'u' && decoration
    const marks = emphasisMarks(node).filter(mark => mark !== tag)
    if (closing) {
      if (nestedUnderline) tokens.push(['close:u', ''])
      for (const mark of [...marks].reverse()) tokens.push(['close:' + mark, ''])
      if (structural) {
        if (!['sup', 'sub', 'u', 'strong', 'em', 's'].includes(tag)) exactText = literalSpacing()
        tokens.push(['close:' + tag, ''])
      }
      continue
    }
    if (['script', 'style', 'template'].includes(tag)) continue
    if (node.hasAttribute('data-latex')) {
      const rawLatex = node.getAttribute('data-latex') ?? ''
      if (/\S/u.test(rawLatex.replace(/[\u200b\ufeff]/gu, ''))) {
        tokens.push(['formula', rawLatex.trim().normalize('NFC')])
      }
      continue
    }
    if (tag === 'img') {
      const rawId = (node.getAttribute('data-resource-id') ?? '').trim()
      const id = normalizeManagedResourceId(rawId)
      const src = node.getAttribute('src') ?? ''
      if (id || src) {
        tokens.push(['image', (id ? (imageContent(id) ?? imageContent(rawId)) : undefined) ?? `unresolved:${id}:${src}`])
      }
      continue
    }
    if (tag === 'br') {
      exactText = literalSpacing()
      tokens.push(['break', ''])
      continue
    }
    if (['svg', 'math', 'object'].includes(tag)) {
      tokens.push(['opaque', node.outerHTML])
      continue
    }
    if (structural) {
      if (!['sup', 'sub', 'u', 'strong', 'em', 's'].includes(tag)) exactText = literalSpacing()
      let detail = tag === 'u' && decoration && decoration !== 'solid' ? decoration : ''
      if (tag === 'td' || tag === 'th') detail = `${node.getAttribute('colspan') ?? '1'},${node.getAttribute('rowspan') ?? '1'}`
      if (tag === 'ol') detail = String(orderedStart(node)) + (node.hasAttribute('reversed') ? ':reversed' : '')
      if (tag === 'li') {
        const ordinal = parseListOrdinal(node.getAttribute('value'))
        if (ordinal !== undefined) detail = String(ordinal)
      }
      if (tag === 'ol' || tag === 'ul' || tag === 'li') {
        const type = markerType(node)
        if (type && (type !== '1' || tag !== 'ol')) detail += ':' + type
      }
      tokens.push([`open:${tag}`, detail])
    }
    for (const mark of marks) tokens.push(['open:' + mark, ''])
    if (nestedUnderline) tokens.push(['open:u', nestedUnderline === 'solid' ? '' : nestedUnderline])
    if (structural || nestedUnderline || marks.length) pending.push({ node, closing: true })
    pending.push(...[...node.childNodes].reverse().map((child) => ({ node: child, closing: false })))
  }
  return canonicalizeTokens(tokens)
}

/** Use the editor document when the cache is blank. As on desktop, conflicting
 * representations cannot establish an exact duplicate. */
export function richContentIdentity(value: RichContent, imageContent: (id: string) => string | undefined): Identity {
  const source = JSON.stringify([value.schemaVersion, value.html, value.plainText, value.document, value.sourceOoxml])
  const cacheable = !/<img\b/iu.test(source) && !source.includes('"image"')
  const cached = textIdentities.get(value)
  if (cacheable && cached?.source === source) return cached.identity
  const html = value.html.trim()
  let tokens = html ? htmlTokens(html, imageContent) : []
  let comparable = true
  if (value.schemaVersion === 2 && value.document) {
    try {
      const structured = htmlTokens(editorDocumentHtml(value.document), imageContent)
      if (html && JSON.stringify(tokens) !== JSON.stringify(structured)) comparable = false
      tokens = structured
    } catch {
      comparable = false
    }
  } else if (!html) {
    const text = literalSpacing()(value.plainText ?? '')
    tokens = [['open:p', '']]
    if (text) tokens.push(['text', text])
    tokens.push(['close:p', ''])
  }
  if (value.sourceOoxml?.trim()) tokens.push(['ooxml', value.sourceOoxml])
  const identity = {
    key: JSON.stringify(tokens),
    comparable: comparable && !tokens.some(([kind, data]) =>
      kind === 'opaque'
      || (kind === 'image' && data.startsWith('unresolved:'))
      || ((kind === 'open:ol' || kind === 'open:ul' || kind === 'open:li') && data.endsWith(':unsupported'))),
  }
  if (cacheable) textIdentities.set(value, { source, identity })
  return identity
}

import { splitCssDeclarations, stripClosedCssComments } from './sanitizeRichHtml'

// Resolve inline longhands, including shorthand resets and declaration priority.
const VALID_LINE_TOKENS = new Set(['underline', 'line-through', 'overline', 'blink'])
const VALID_STYLE_TOKENS = new Set(['solid', 'double', 'dotted', 'dashed', 'wavy'])
const PLAUSIBLE_COLORS = new Set([
  'currentcolor', 'transparent', 'black', 'white', 'red', 'green', 'blue', 'yellow',
  'orange', 'purple', 'pink', 'gray', 'grey', 'silver', 'maroon', 'olive', 'lime',
  'aqua', 'teal', 'navy', 'fuchsia', 'brown', 'cyan', 'magenta',
  'inherit', 'initial', 'unset', 'revert',
])

function isCssLengthOrKeyword(token: string) {
  if (token === 'auto' || token === 'from-font' || token === '0') return true
  const match = /^([0-9]+(?:\.[0-9]+)?|\.[0-9]+)(px|em|rem|pt|pc|mm|cm|in|ex|ch|%)$/u.exec(token)
  return Boolean(match && Number.isFinite(Number(match[1])))
}

function isPlausibleCssColor(token: string) {
  if (!token) return false
  if (/^#(?:[0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/iu.test(token)) return true
  if (/^(?:rgba?|hsla?)\([^()]*\)$/iu.test(token)) return true
  return PLAUSIBLE_COLORS.has(token)
}

function splitCssTokens(value: string) {
  const tokens: string[] = []
  let start = -1
  let depth = 0
  for (let i = 0; i < value.length; i += 1) {
    const ch = value[i]!
    if (ch === '(') {
      if (start < 0) start = i
      depth += 1
    } else if (ch === ')') {
      if (start < 0) start = i
      depth = Math.max(0, depth - 1)
    } else if (/[ \t\n\r\f]/.test(ch) && depth === 0) {
      if (start >= 0) {
        tokens.push(value.slice(start, i))
        start = -1
      }
    } else if (start < 0) {
      start = i
    }
  }
  if (start >= 0) tokens.push(value.slice(start))
  return tokens
}

export interface ElementDecorationState {
  bold: boolean
  boldExplicit: boolean | null
  italic: boolean
  italicExplicit: boolean | null
  strike: boolean
  strikeExplicit: boolean | null
  line: string | undefined
  underlineExplicit: boolean
}

export function decorationState(node: Element): ElementDecorationState {
  let underlined = node.tagName === 'U'
  let strike = ['S', 'STRIKE', 'DEL'].includes(node.tagName)
  let bold = ['STRONG', 'B'].includes(node.tagName)
  let italic = ['EM', 'I'].includes(node.tagName)
  let boldExplicit: boolean | null = bold ? true : null
  let italicExplicit: boolean | null = italic ? true : null
  let lineExplicit = false
  let kind = 'solid'
  let heavy = false
  const priorities = new Set<string>()
  const rawStyle = node.getAttribute('style') ?? ''
  const uncommented = stripClosedCssComments(rawStyle)
  const declarations = (uncommented !== null ? splitCssDeclarations(uncommented) : null) ?? rawStyle.split(';')
  for (const raw of declarations) {
    const colon = raw.indexOf(':')
    if (colon < 0) continue
    const key = raw.slice(0, colon).trim().toLowerCase()
    const source = raw.slice(colon + 1).trim().toLowerCase()
    const bang = source.indexOf('!')
    let value = source
    let important = false
    if (bang >= 0) {
      if (source.slice(bang + 1).trim() !== 'important') continue
      value = source.slice(0, bang).trim()
      important = true
    }
    if (!value) continue
    const words = splitCssTokens(value)
    if (!words.length) continue
    const canApply = (prop: string) => important || !priorities.has(prop)
    const markWin = (prop: string) => { if (important) priorities.add(prop) }

    if (key === 'font-weight' && canApply('weight')) {
      if (/^(?:normal|bold|bolder|lighter|[1-9]\d{0,2}|1000)$/u.test(value)) {
        bold = ['bold', 'bolder'].includes(value) || Number(value) >= 600
        boldExplicit = bold
        markWin('weight')
      }
    } else if (key === 'font-style' && canApply('italic')) {
      if (value === 'italic' || value === 'oblique' || /^oblique[ \t\n\r\f]+[-+]?(?:\d+(?:\.\d+)?|\.\d+)(?:deg|rad|grad|turn)$/u.test(value)) {
        italic = true
        italicExplicit = true
        markWin('italic')
      } else if (value === 'normal') {
        italic = false
        italicExplicit = false
        markWin('italic')
      }
    } else if (key === 'text-decoration-line' && canApply('line')) {
      const seen = new Set<string>()
      const valid = (words.length === 1 && words[0] === 'none')
        || words.every(w => VALID_LINE_TOKENS.has(w) && !seen.has(w) && (seen.add(w), true))
      if (valid) {
        underlined = words.includes('underline')
        strike = words.includes('line-through')
        lineExplicit = true
        markWin('line')
      }
    } else if (key === 'text-decoration-style' && canApply('kind')) {
      if (words.length === 1 && VALID_STYLE_TOKENS.has(words[0]!)) {
        kind = words[0]!
        markWin('kind')
      }
    } else if (key === 'text-decoration-thickness' && canApply('thickness')) {
      if (words.length === 1 && isCssLengthOrKeyword(words[0]!)) {
        heavy = words[0] === '3px'
        markWin('thickness')
      }
    } else if (key === 'text-decoration') {
      let seenNone = false
      const seenLines = new Set<string>()
      let parsedStyle: string | null = null
      let parsedThickness: boolean | null = null
      let seenColor = false
      let valid = true
      for (const w of words) {
        if (w === 'none') {
          if (seenNone || seenLines.size) { valid = false; break }
          seenNone = true
        } else if (VALID_LINE_TOKENS.has(w)) {
          if (seenNone || seenLines.has(w)) { valid = false; break }
          seenLines.add(w)
        } else if (VALID_STYLE_TOKENS.has(w)) {
          if (parsedStyle !== null) { valid = false; break }
          parsedStyle = w
        } else if (isCssLengthOrKeyword(w)) {
          if (parsedThickness !== null) { valid = false; break }
          parsedThickness = w === '3px'
        } else if (!seenColor && isPlausibleCssColor(w)) {
          seenColor = true
        } else {
          valid = false
          break
        }
      }
      if (!valid) continue
      if (canApply('line')) {
        underlined = seenLines.has('underline')
        strike = seenLines.has('line-through')
        lineExplicit = true
        markWin('line')
      }
      if (canApply('kind')) {
        kind = parsedStyle ?? 'solid'
        markWin('kind')
      }
      if (canApply('thickness')) {
        heavy = parsedThickness ?? false
        markWin('thickness')
      }
    }
  }
  const strikeExplicit = lineExplicit ? strike : (['S', 'STRIKE', 'DEL'].includes(node.tagName) ? true : null)
  return {
    bold,
    boldExplicit,
    italic,
    italicExplicit,
    strike,
    strikeExplicit,
    line: underlined ? kind + (heavy && kind !== 'double' ? '-heavy' : '') : undefined,
    underlineExplicit: lineExplicit,
  }
}

export function underlineStyle(node: Element) { return decorationState(node).line }

export function emphasisMarks(node: Element) {
  const { bold, italic, strike } = decorationState(node)
  return [
    ...(bold ? ['strong'] : []),
    ...(italic ? ['em'] : []),
    ...(strike ? ['s'] : []),
  ]
}

export function underlineCss(style?: string) {
  if (!style || !/^(?:(?:solid|dotted|dashed|wavy)(?:-heavy)?|double)$/u.test(style) || style === 'solid') return ''
  return 'text-decoration:underline ' + style.replace('-heavy', '') + (style.endsWith('-heavy') ? ';text-decoration-thickness:3px' : '')
}

export function underlineAttributes(style?: string) {
  const css = underlineCss(style)
  return css ? ' style="' + css + '"' : ''
}

function semanticTagFor(tagName: string): 'strong' | 'em' | 's' | 'u' | null {
  if (tagName === 'STRONG' || tagName === 'B') return 'strong'
  if (tagName === 'EM' || tagName === 'I') return 'em'
  if (tagName === 'S' || tagName === 'STRIKE' || tagName === 'DEL') return 's'
  if (tagName === 'U') return 'u'
  return null
}

const DECORATION_STYLE_PROPS = new Set([
  'font-weight',
  'font-style',
  'text-decoration',
  'text-decoration-line',
  'text-decoration-style',
  'text-decoration-thickness',
])

function stripDecorationStyle(element: Element, keepUnderlineCss = '') {
  const raw = element.getAttribute('style')
  if (!raw) {
    if (keepUnderlineCss) element.setAttribute('style', keepUnderlineCss)
    return
  }
  const kept: string[] = []
  const uncommented = stripClosedCssComments(raw)
  const declarations = (uncommented !== null ? splitCssDeclarations(uncommented) : null) ?? raw.split(';')
  for (const part of declarations) {
    const trimmed = part.trim()
    if (!trimmed) continue
    const colon = trimmed.indexOf(':')
    if (colon < 0) continue
    const prop = trimmed.slice(0, colon).trim().toLowerCase()
    if (DECORATION_STYLE_PROPS.has(prop)) continue
    kept.push(trimmed)
  }
  if (keepUnderlineCss) kept.push(keepUnderlineCss)
  if (kept.length) element.setAttribute('style', kept.join('; '))
  else element.removeAttribute('style')
}

function descendantDisablesMark(text: Node, ancestor: Element, tag: string) {
  let cursor = text.parentElement
  while (cursor && cursor !== ancestor) {
    const state = decorationState(cursor)
    if (tag === 'strong' && state.boldExplicit !== null) return !state.boldExplicit
    if (tag === 'em' && state.italicExplicit !== null) return !state.italicExplicit
    if (tag === 's' && state.strikeExplicit !== null) return !state.strikeExplicit
    if (tag === 'u') {
      if (state.underlineExplicit) return !state.line
      if (cursor.tagName === 'U' && state.line) return false
    }
    cursor = cursor.parentElement
  }
  return false
}

function descendantOverridesUnderline(text: Node, ancestor: Element) {
  let cursor = text.parentElement
  while (cursor && cursor !== ancestor) {
    const state = decorationState(cursor)
    if (state.underlineExplicit) return true
    if (cursor.tagName === 'U' && state.line) return true
    cursor = cursor.parentElement
  }
  return false
}

function collectNonEmptyTexts(doc: Document, container: Element) {
  const walker = doc.createTreeWalker(container, NodeFilter.SHOW_TEXT)
  const texts: Node[] = []
  while (walker.nextNode()) {
    const text = walker.currentNode
    if (text.textContent?.length) texts.push(text)
  }
  return texts
}

function semanticSelectorFor(tag: string) {
  if (tag === 'strong') return 'strong,b'
  if (tag === 'em') return 'em,i'
  if (tag === 's') return 's,del,strike'
  return tag
}

function wrapEffectiveTexts(
  doc: Document,
  element: Element,
  texts: readonly Node[],
  line: string | undefined,
  marks: readonly string[],
  unwrappingSelf = false,
) {
  for (const text of texts) {
    for (const tag of [...(line ? ['u'] : []), ...marks]) {
      if (descendantDisablesMark(text, element, tag)) continue
      if (tag === 'u' && descendantOverridesUnderline(text, element)) continue
      const selector = semanticSelectorFor(tag)
      let existingAncestor = text.parentElement?.closest(selector) ?? null
      if (unwrappingSelf && existingAncestor === element) {
        existingAncestor = element.parentElement?.closest(selector) ?? null
      }
      if (existingAncestor && existingAncestor !== element && element.contains(existingAncestor)) continue
      if (existingAncestor && !descendantDisablesMark(text, existingAncestor, tag)) continue
      const mark = doc.createElement(tag)
      if (tag === 'u' && underlineCss(line)) mark.setAttribute('style', underlineCss(line))
      text.parentNode?.insertBefore(mark, text)
      mark.append(text)
    }
  }
}

// Keep li, tr and cell parents intact. Mark the text inside existing blocks.
export function normalizeUnderlines(doc: Document) {
  // 按前序遍历（从外向内）统一规范语义标签与行内样式，确保内层显式关闭（如 font-weight:normal）
  // 能在解包外层语义标签前精确阻断样式继承，同时不丢失外层剩余有效样式。
  for (const element of [...doc.body.querySelectorAll('[style], strong, b, em, i, s, del, strike, u')]) {
    if (!element.isConnected || element.hasAttribute('data-latex')) continue
    const rawTag = element.tagName
    if (rawTag === 'IMG' || rawTag === 'BR') continue

    const state = decorationState(element)
    const ownSemantic = semanticTagFor(rawTag)
    const disabledSemantic =
      (rawTag === 'U' && !state.line)
      || ((rawTag === 'STRONG' || rawTag === 'B') && state.boldExplicit === false)
      || ((rawTag === 'EM' || rawTag === 'I') && state.italicExplicit === false)
      || ((rawTag === 'S' || rawTag === 'STRIKE' || rawTag === 'DEL') && !state.strike)

    if (ownSemantic) {
      const texts = collectNonEmptyTexts(doc, element)
      const allMarks = emphasisMarks(element)
      const hasDescendantOverride = texts.some((text) => (
        descendantDisablesMark(text, element, ownSemantic)
        || (Boolean(state.line) && descendantOverridesUnderline(text, element))
        || allMarks.some((mark) => descendantDisablesMark(text, element, mark))
      ))
      if (disabledSemantic || hasDescendantOverride) {
        if (state.line || allMarks.length) {
          wrapEffectiveTexts(doc, element, texts, state.line, allMarks, true)
        }
        element.replaceWith(...element.childNodes)
        continue
      }
      // 语义标签自身有效且内部无关闭：下推附加在 style 上的额外装饰后，剥离已下推的装饰 CSS 防止重复包裹
      const extraLine = rawTag === 'U' ? undefined : state.line
      const extraMarks = allMarks.filter((tag) => tag !== ownSemantic)
      if (extraLine || extraMarks.length) {
        wrapEffectiveTexts(doc, element, texts, extraLine, extraMarks)
        stripDecorationStyle(element, rawTag === 'U' ? underlineCss(state.line) : '')
      }
      continue
    }

    const line = state.line
    const marks = emphasisMarks(element)
    if (!line && !marks.length) continue
    const texts = collectNonEmptyTexts(doc, element)
    if (rawTag === 'SPAN') {
      const hasDescendantOverride = texts.some((text) => (
        (Boolean(line) && descendantOverridesUnderline(text, element))
        || marks.some((mark) => descendantDisablesMark(text, element, mark))
      ))
      if (hasDescendantOverride) {
        wrapEffectiveTexts(doc, element, texts, line, marks, true)
        stripDecorationStyle(element)
        if (!element.attributes.length) element.replaceWith(...element.childNodes)
      }
      continue
    }
    wrapEffectiveTexts(doc, element, texts, line, marks)
    stripDecorationStyle(element)
  }
}

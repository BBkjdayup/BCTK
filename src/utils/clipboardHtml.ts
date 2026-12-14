import { sanitizeStyleAttribute } from './sanitizeRichHtml'

// 严格排版属性白名单：仅保留画布与题面所需排版、列表与表格属性，剔除 position/z-index/filter/background-image/content/behavior/-moz-binding 等
const ALLOWED_CANVAS_STYLE_PROPERTIES = new Set([
  'color',
  'background',
  'background-color',
  'font',
  'font-size',
  'font-weight',
  'font-style',
  'font-family',
  'font-variant',
  'text-decoration',
  'text-decoration-line',
  'text-decoration-style',
  'text-decoration-thickness',
  'text-decoration-color',
  'text-align',
  'text-indent',
  'text-transform',
  'line-height',
  'letter-spacing',
  'white-space',
  'word-break',
  'word-wrap',
  'word-spacing',
  'overflow-wrap',
  'vertical-align',
  'list-style',
  'list-style-type',
  'list-style-position',
  'width',
  'min-width',
  'max-width',
  'height',
  'min-height',
  'max-height',
  'margin',
  'margin-top',
  'margin-right',
  'margin-bottom',
  'margin-left',
  'padding',
  'padding-top',
  'padding-right',
  'padding-bottom',
  'padding-left',
  'border',
  'border-top',
  'border-right',
  'border-bottom',
  'border-left',
  'border-width',
  'border-top-width',
  'border-right-width',
  'border-bottom-width',
  'border-left-width',
  'border-style',
  'border-top-style',
  'border-right-style',
  'border-bottom-style',
  'border-left-style',
  'border-color',
  'border-top-color',
  'border-right-color',
  'border-bottom-color',
  'border-left-color',
  'border-collapse',
  'border-spacing',
])
// 完整文档 <body> 节点允许安全继承到内容层的排版属性集合
const SAFE_BODY_INHERITED_STYLE_PROPERTIES = new Set([
  'color',
  'font',
  'font-size',
  'font-weight',
  'font-style',
  'font-family',
  'font-variant',
  'text-align',
  'text-indent',
  'text-transform',
  'line-height',
  'letter-spacing',
  'word-spacing',
  'white-space',
])
const CSS_COLOR_KEYWORDS = new Set([
  'inherit',
  'initial',
  'unset',
  'revert',
  'revert-layer',
  'currentcolor',
])

/** 判断 CSS 颜色值是否为继承/全局关键字 */
export function isCssColorKeyword(value: string | null | undefined): boolean {
  if (!value) return false
  const cleaned = value.replace(/!\s*important/gi, '').trim().toLowerCase()
  return CSS_COLOR_KEYWORDS.has(cleaned)
}

/** 按属性白名单与反混淆规则净化剪贴板内联 CSS 样式 */
export function sanitizeClipboardStyleAttribute(
  raw: string,
  allowedProperties: ReadonlySet<string> = ALLOWED_CANVAS_STYLE_PROPERTIES,
): string {
  return sanitizeStyleAttribute(raw, {
    allowedProperties,
    acceptDeclaration: (prop, value) => !(prop === 'color' && isCssColorKeyword(value)),
  })
}

const BARE_TABLE_SECTION_TAGS = new Set(['TBODY', 'THEAD', 'TFOOT', 'COLGROUP', 'CAPTION'])
const BARE_TABLE_CHILD_TAGS = new Set([
  'TD',
  'TH',
  'TR',
  'COL',
  'TBODY',
  'THEAD',
  'TFOOT',
  'COLGROUP',
  'CAPTION',
])
const HTML_RAWTEXT_TAGS = new Set(['script', 'style', 'title', 'textarea', 'xmp', 'iframe', 'noembed', 'noframes'])
const HTML_VOID_TAGS = new Set([
  'area',
  'base',
  'br',
  'col',
  'embed',
  'hr',
  'img',
  'input',
  'link',
  'meta',
  'param',
  'source',
  'track',
  'wbr',
])
const SVG_HTML_INTEGRATION_POINTS = new Set(['foreignobject', 'desc', 'title'])
const MATHML_TEXT_INTEGRATION_POINTS = new Set(['mi', 'mo', 'mn', 'ms', 'mtext'])
/** HTML5 §13.2.6.5 外来命名空间内会强制跳回 HTML 命名空间的起始标签 */
const FOREIGN_BREAKOUT_TAGS = new Set([
  'b', 'big', 'blockquote', 'body', 'br', 'center', 'code', 'dd', 'div', 'dl', 'dt',
  'em', 'embed', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'head', 'hr', 'i', 'img', 'li',
  'listing', 'menu', 'meta', 'nobr', 'ol', 'p', 'pre', 'ruby', 's', 'small', 'span',
  'strong', 'strike', 'sub', 'sup', 'table', 'tt', 'u', 'ul', 'var',
])
/** HTML5 外来命名空间闭合时阻断非同名闭合标签向上穿透的 HTML special 边界标签 */
const HTML_SPECIAL_CLOSE_BARRIERS = new Set([
  'address', 'applet', 'area', 'article', 'aside', 'base', 'basefont', 'bgsound',
  'blockquote', 'body', 'br', 'button', 'caption', 'center', 'col', 'colgroup',
  'dd', 'details', 'dir', 'div', 'dl', 'dt', 'embed', 'fieldset', 'figcaption',
  'figure', 'footer', 'form', 'frame', 'frameset', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
  'head', 'header', 'hgroup', 'hr', 'html', 'iframe', 'img', 'input', 'keygen', 'li',
  'link', 'listing', 'main', 'marquee', 'menu', 'meta', 'nav', 'noembed', 'noframes',
  'noscript', 'object', 'ol', 'p', 'param', 'plaintext', 'pre', 'script', 'search',
  'section', 'select', 'source', 'style', 'summary', 'table', 'tbody', 'td', 'template',
  'textarea', 'tfoot', 'th', 'thead', 'title', 'tr', 'track', 'ul', 'wbr', 'xmp',
])
const HTML_TABLE_CLOSE_BARRIERS = new Set(['table', 'td', 'th', 'caption'])
const DETACHED_TABLE_SECTION_TAGS = new Set(['caption', 'colgroup', 'thead', 'tbody', 'tfoot'])
const TABLE_ROW_GROUP_TAGS = new Set(['thead', 'tbody', 'tfoot'])
const TABLE_CONTENT_CONTAINER_TAGS = new Set(['td', 'th', 'caption'])
const TABLE_CONTAINER_TAGS = new Set(['table', 'thead', 'tbody', 'tfoot', 'tr', 'colgroup'])
const TABLE_ONLY_CHILD_TAGS = new Set([
  'caption', 'colgroup', 'col', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th',
])
const HTML_TABLE_CLOSE_TAGS = new Set([
  'table', 'caption', 'colgroup', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th',
])
const TABLE_ONLY_STOP_TAGS = new Set(['table'])
const TABLE_COL_STOP_TAGS = new Set(['table', 'colgroup'])
const TABLE_ROW_STOP_TAGS = new Set(['table', 'thead', 'tbody', 'tfoot'])
const TABLE_CELL_STOP_TAGS = new Set(['table', 'thead', 'tbody', 'tfoot', 'tr'])
const TABLE_SECTION_REPLACE_TAGS = new Set(['caption', 'colgroup', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th'])
const TABLE_COL_REPLACE_TAGS = new Set(['caption', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'th'])
const TABLE_ROW_REPLACE_TAGS = new Set(['tr', 'td', 'th', 'caption', 'colgroup'])
const TABLE_CELL_REPLACE_TAGS = new Set(['td', 'th', 'caption', 'colgroup'])
/** HTML5 `in body` 中隐式闭合开放 `<p>` 的块级起始标签集合 */
const HTML_P_CLOSING_TAGS = new Set([
  'address', 'article', 'aside', 'blockquote', 'center', 'details', 'dialog', 'dir',
  'div', 'dl', 'fieldset', 'figcaption', 'figure', 'footer', 'form', 'h1', 'h2', 'h3',
  'h4', 'h5', 'h6', 'header', 'hgroup', 'hr', 'main', 'menu', 'nav', 'ol', 'p', 'pre',
  'search', 'section', 'summary', 'ul',
])
/** HTML5 `in body` 中闭合 `<p>` 时的 button scope 停止边界 */
const HTML_P_CLOSE_STOP_TAGS = new Set([
  'table', 'td', 'th', 'caption', 'button', 'ol', 'ul', 'applet', 'marquee', 'object',
])
/** HTML5 严格区分大小写的常用命名字符实体映射表（含常用 ASCII 符号命名实体） */
const LIGHT_HTML_NAMED_ENTITIES = new Map<string, string>([
  ['amp', '&'],
  ['AMP', '&'],
  ['lt', '<'],
  ['LT', '<'],
  ['gt', '>'],
  ['GT', '>'],
  ['quot', '"'],
  ['QUOT', '"'],
  ['apos', "'"],
  ['nbsp', '\u00a0'],
  ['Tab', '\t'],
  ['NewLine', '\n'],
  ['colon', ':'],
  ['sol', '/'],
  ['plus', '+'],
  ['lpar', '('],
  ['rpar', ')'],
  ['semi', ';'],
  ['equals', '='],
  ['comma', ','],
  ['period', '.'],
  ['num', '#'],
  ['excl', '!'],
  ['quest', '?'],
  ['ast', '*'],
  ['midast', '*'],
  ['bsol', '\\'],
  ['lowbar', '_'],
  ['UnderBar', '_'],
  ['verbar', '|'],
  ['vert', '|'],
  ['VerticalLine', '|'],
  ['lsqb', '['],
  ['lbrack', '['],
  ['rsqb', ']'],
  ['rbrack', ']'],
  ['lcub', '{'],
  ['lbrace', '{'],
  ['rcub', '}'],
  ['rbrace', '}'],
  ['commat', '@'],
  ['percnt', '%'],
  ['dollar', '$'],
  ['Hat', '^'],
  ['grave', '`'],
])

interface HtmlLexToken {
  kind: 'text' | 'comment' | 'declaration' | 'rawtext' | 'openTag' | 'closeTag'
  raw: string
  tagName?: string
  foreign?: boolean
  /** 当前 token 是否处于外来命名空间子树内（含 `<svg><foreignObject>` / `<math><mi>` 等集成点内部） */
  inForeignSubtree?: boolean
}

interface ForeignNamespaceNode {
  ns: 'html' | 'svg' | 'math'
  tagName: string
  isHtmlIntegrationPoint?: boolean
  isMathTextIntegrationPoint?: boolean
}

type SyntheticTableWrap = 'table' | 'colgroup' | 'tbody' | 'tr'

/** 判断字符是否为 HTML5 ASCII 空白字符 */
function isHtmlAsciiWhitespace(ch: string): boolean {
  return ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r' || ch === '\f'
}

/** 判断字符是否为 HTML5 标签名后的合法分隔符（`>`、`/` 或 ASCII 空白） */
function isHtmlTagNameBoundary(ch: string): boolean {
  return ch === '>' || ch === '/' || isHtmlAsciiWhitespace(ch)
}

/** 按 WHATWG HTML5 词法（§13.2.5.32–40）从标签名之后扫描至闭合 `>`，同时返回是否带有自闭合标志 `/>` */
function scanHtmlTagEndInfo(html: string, start: number): { end: number; selfClosing: boolean } | null {
  let i = start
  let state:
    | 'beforeAttrName'
    | 'attrName'
    | 'afterAttrName'
    | 'beforeAttrValue'
    | 'quotedValue'
    | 'unquotedValue'
    | 'selfClosingStartTag' = 'beforeAttrName'
  let quote: "'" | '"' = '"'

  while (i < html.length) {
    const ch = html[i]!
    if (state === 'selfClosingStartTag') {
      if (ch === '>') return { end: i + 1, selfClosing: true }
      // 非 `>` 字符按 §13.2.5.40 回退至 beforeAttrName 并重新消费当前字符
      state = 'beforeAttrName'
      continue
    }
    if (state === 'beforeAttrName') {
      if (isHtmlAsciiWhitespace(ch)) {
        i += 1
        continue
      }
      if (ch === '/') {
        state = 'selfClosingStartTag'
        i += 1
        continue
      }
      if (ch === '>') return { end: i + 1, selfClosing: false }
      // 含 `=`、`"`、`'` 在内的任意其他字符均开启新属性名，避免无属性名 `=` 进入假引号状态
      state = 'attrName'
      i += 1
      continue
    }
    if (state === 'attrName') {
      if (isHtmlAsciiWhitespace(ch)) {
        state = 'afterAttrName'
        i += 1
        continue
      }
      if (ch === '/') {
        state = 'selfClosingStartTag'
        i += 1
        continue
      }
      if (ch === '>') return { end: i + 1, selfClosing: false }
      if (ch === '=') {
        state = 'beforeAttrValue'
        i += 1
        continue
      }
      i += 1
      continue
    }
    if (state === 'afterAttrName') {
      if (isHtmlAsciiWhitespace(ch)) {
        i += 1
        continue
      }
      if (ch === '/') {
        state = 'selfClosingStartTag'
        i += 1
        continue
      }
      if (ch === '>') return { end: i + 1, selfClosing: false }
      if (ch === '=') {
        state = 'beforeAttrValue'
        i += 1
        continue
      }
      state = 'attrName'
      i += 1
      continue
    }
    if (state === 'beforeAttrValue') {
      if (isHtmlAsciiWhitespace(ch)) {
        i += 1
        continue
      }
      if (ch === '>') return { end: i + 1, selfClosing: false }
      if (ch === '"' || ch === "'") {
        quote = ch
        state = 'quotedValue'
        i += 1
        continue
      }
      state = 'unquotedValue'
      i += 1
      continue
    }
    if (state === 'quotedValue') {
      if (ch === quote) {
        state = 'beforeAttrName'
      }
      i += 1
      continue
    }
    // state === 'unquotedValue'
    if (isHtmlAsciiWhitespace(ch)) {
      state = 'beforeAttrName'
      i += 1
      continue
    }
    if (ch === '>') return { end: i + 1, selfClosing: false }
    i += 1
  }
  return null
}

/** 按 WHATWG HTML5 词法（§13.2.5.32–40）从标签名之后扫描至闭合 `>` 的下一位置，未闭合返回 `-1` */
function scanHtmlTagEnd(html: string, start: number): number {
  return scanHtmlTagEndInfo(html, start)?.end ?? -1
}

/** 仅将 ASCII 大写字母 A-Z 转为小写，严格保持 UTF-16 码元长度与下标 1:1 对齐 */
function toAsciiLower(value: string): string {
  return value.replace(/[A-Z]/g, (ch) => String.fromCharCode(ch.charCodeAt(0) + 32))
}

/** 轻量解码常见 HTML 字符实体（按 HTML5 严格区分大小写命名实体，允许数字字符引用省略末尾分号） */
function decodeLightHtmlAttrEntities(value: string): string {
  if (!value.includes('&')) return value
  return value.replace(/&(?:#[xX]([0-9a-fA-F]+);?|#(\d+);?|([a-zA-Z]+);)/g, (match, hex, dec, named) => {
    if (hex || dec) {
      const cp = Number.parseInt(hex ?? dec, hex ? 16 : 10)
      if (!Number.isFinite(cp) || cp <= 0 || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) {
        return '\ufffd'
      }
      return String.fromCodePoint(cp)
    }
    return LIGHT_HTML_NAMED_ENTITIES.get(String(named)) ?? match
  })
}

/** 从单个已闭合起始标签的属性区间解析属性映射，仅在外来命名空间判断 `<font>` / `<annotation-xml>` 时按需调用 */
function parseHtmlTagAttributes(html: string, attrStart: number, tagEnd: number): Map<string, string> {
  const attrs = new Map<string, string>()
  let cursor = attrStart
  const limit = Math.max(attrStart, tagEnd - 1)
  while (cursor < limit) {
    while (cursor < limit && (isHtmlAsciiWhitespace(html[cursor]!) || html[cursor] === '/')) {
      cursor += 1
    }
    if (cursor >= limit) break
    const nameStart = cursor
    cursor += 1
    while (cursor < limit && !isHtmlTagNameBoundary(html[cursor]!) && html[cursor] !== '=') {
      cursor += 1
    }
    const attrName = toAsciiLower(html.slice(nameStart, cursor))
    while (cursor < limit && isHtmlAsciiWhitespace(html[cursor]!)) {
      cursor += 1
    }
    let attrValue = ''
    if (attrName.length > 0 && cursor < limit && html[cursor] === '=') {
      cursor += 1
      while (cursor < limit && isHtmlAsciiWhitespace(html[cursor]!)) {
        cursor += 1
      }
      if (cursor < limit && (html[cursor] === '"' || html[cursor] === "'")) {
        const quote = html[cursor]!
        cursor += 1
        const valStart = cursor
        const quoteEnd = html.indexOf(quote, valStart)
        if (quoteEnd < 0 || quoteEnd > limit) {
          attrValue = html.slice(valStart, limit)
          cursor = limit
        } else {
          attrValue = html.slice(valStart, quoteEnd)
          cursor = quoteEnd + 1
        }
      } else {
        const valStart = cursor
        while (cursor < limit && !isHtmlAsciiWhitespace(html[cursor]!) && html[cursor] !== '>') {
          cursor += 1
        }
        attrValue = html.slice(valStart, cursor)
      }
    }
    if (attrName && !attrs.has(attrName)) {
      attrs.set(attrName, decodeLightHtmlAttrEntities(attrValue))
    }
  }
  return attrs
}

/** 判断外来命名空间内的 `<font>` 是否携带 `color`/`face`/`size` 属性（HTML5 §13.2.6.5 逃逸条件） */
function hasForeignFontBreakoutAttr(html: string, attrStart: number, tagEnd: number): boolean {
  const attrs = parseHtmlTagAttributes(html, attrStart, tagEnd)
  return attrs.has('color') || attrs.has('face') || attrs.has('size')
}

/** 判断 MathML `<annotation-xml>` 是否为 HTML 集成点（encoding 为 text/html 或 application/xhtml+xml） */
function isHtmlAnnotationXmlTag(html: string, attrStart: number, tagEnd: number): boolean {
  const attrs = parseHtmlTagAttributes(html, attrStart, tagEnd)
  const encoding = attrs.get('encoding')
  if (encoding === undefined) return false
  const lower = toAsciiLower(encoding)
  return lower === 'text/html' || lower === 'application/xhtml+xml'
}

/** 从原串指定偏移处按 ASCII 大小写无关逐码元比对小写标签名，避免 Unicode 小写膨胀偏移 */
function matchesAsciiTagName(html: string, offset: number, lowerTagName: string): boolean {
  if (offset + lowerTagName.length > html.length) return false
  for (let i = 0; i < lowerTagName.length; i += 1) {
    const code = html.charCodeAt(offset + i)
    const asciiLower = code >= 65 && code <= 90 ? code + 32 : code
    if (asciiLower !== lowerTagName.charCodeAt(i)) return false
  }
  return true
}

/**
 * 严格遵循 WHATWG HTML5 §13.2.5.17–32 扫描 `<script>` 结束标签位置：
 * - 完整区分 `data`、`escaped`（遇 `<!--` 进入）与 `doubleEscaped`（在 `escaped` 内遇 `<script`+边界进入）；
 * - 仅在非 `doubleEscaped` 状态遇 `</script`+边界时闭合标签，防止 `<script><!--<script></script><table></script>` 提前截断。
 */
function findHtmlScriptEnd(html: string, start: number): number {
  const len = html.length
  let i = start
  let state:
    | 'data'
    | 'escaped'
    | 'escapedDash'
    | 'escapedDashDash'
    | 'doubleEscaped'
    | 'doubleEscapedDash'
    | 'doubleEscapedDashDash' = 'data'

  while (i < len) {
    const ch = html[i]!
    if (state === 'data') {
      if (ch === '<') {
        if (
          i + 2 < len
          && html[i + 1] === '/'
          && matchesAsciiTagName(html, i + 2, 'script')
        ) {
          const afterName = i + 8
          if (afterName < len && isHtmlTagNameBoundary(html[afterName]!)) {
            const end = scanHtmlTagEnd(html, afterName)
            return end < 0 ? len : end
          }
        }
        if (html.startsWith('<!--', i)) {
          // §13.2.5.18-21：`<!--` 直接进入 script data escaped dash dash 状态，兼容 `<!-->` / `<!--->`
          i += 4
          state = 'escapedDashDash'
          continue
        }
      }
      i += 1
      continue
    }

    if (state === 'escaped') {
      if (ch === '-') {
        state = 'escapedDash'
        i += 1
        continue
      }
      if (ch === '<') {
        if (
          i + 2 < len
          && html[i + 1] === '/'
          && matchesAsciiTagName(html, i + 2, 'script')
        ) {
          const afterName = i + 8
          if (afterName < len && isHtmlTagNameBoundary(html[afterName]!)) {
            const end = scanHtmlTagEnd(html, afterName)
            return end < 0 ? len : end
          }
        }
        if (matchesAsciiTagName(html, i + 1, 'script')) {
          const afterName = i + 7
          if (afterName < len && isHtmlTagNameBoundary(html[afterName]!)) {
            i = afterName + 1
            state = 'doubleEscaped'
            continue
          }
        }
      }
      i += 1
      continue
    }

    if (state === 'escapedDash') {
      if (ch === '-') {
        state = 'escapedDashDash'
        i += 1
        continue
      }
      if (ch === '<') {
        state = 'escaped'
        continue
      }
      state = 'escaped'
      i += 1
      continue
    }

    if (state === 'escapedDashDash') {
      if (ch === '-') {
        i += 1
        continue
      }
      if (ch === '>') {
        state = 'data'
        i += 1
        continue
      }
      if (ch === '<') {
        state = 'escaped'
        continue
      }
      state = 'escaped'
      i += 1
      continue
    }

    if (state === 'doubleEscaped') {
      if (ch === '-') {
        state = 'doubleEscapedDash'
        i += 1
        continue
      }
      if (ch === '<') {
        if (
          i + 2 < len
          && html[i + 1] === '/'
          && matchesAsciiTagName(html, i + 2, 'script')
        ) {
          const afterName = i + 8
          if (afterName < len && isHtmlTagNameBoundary(html[afterName]!)) {
            i = afterName + 1
            state = 'escaped'
            continue
          }
        }
      }
      i += 1
      continue
    }

    if (state === 'doubleEscapedDash') {
      if (ch === '-') {
        state = 'doubleEscapedDashDash'
        i += 1
        continue
      }
      if (ch === '<') {
        state = 'doubleEscaped'
        continue
      }
      state = 'doubleEscaped'
      i += 1
      continue
    }

    // state === 'doubleEscapedDashDash'
    if (ch === '-') {
      i += 1
      continue
    }
    if (ch === '>') {
      state = 'data'
      i += 1
      continue
    }
    if (ch === '<') {
      state = 'doubleEscaped'
      continue
    }
    state = 'doubleEscaped'
    i += 1
  }

  return len
}

/** 查找原始文本标签（style/title/textarea/xmp/iframe/noembed/noframes）对应的结束标签末尾位置 */
function findHtmlRawtextEnd(html: string, start: number, tagName: string): number {
  let pos = start
  while (pos < html.length) {
    const idx = html.indexOf('</', pos)
    if (idx < 0) return html.length
    const nameStart = idx + 2
    if (!matchesAsciiTagName(html, nameStart, tagName)) {
      pos = nameStart
      continue
    }
    const afterName = nameStart + tagName.length
    if (afterName < html.length && isHtmlTagNameBoundary(html[afterName]!)) {
      const end = scanHtmlTagEnd(html, afterName)
      return end < 0 ? html.length : end
    }
    pos = afterName
  }
  return html.length
}

/**
 * 词法级扫描 HTML，准确区分注释、声明、外来命名空间（SVG/MathML 及 CDATA/自闭合/集成点）、
 * `<template>` 惰性子树、原始文本标签、`<script>` 双转义态与真实起止标签。
 */
function scanHtmlLexTokens(html: string): HtmlLexToken[] {
  const tokens: HtmlLexToken[] = []
  const len = html.length
  let i = 0
  let nsStack: ForeignNamespaceNode[] = []
  const savedNsStacks: ForeignNamespaceNode[][] = []
  let templateStart = -1

  const inTemplate = () => savedNsStacks.length > 0
  const inForeignCdataContext = () => nsStack.length > 0 && nsStack[nsStack.length - 1]!.ns !== 'html'
  const isInForeignSubtree = () => nsStack.some((node) => node.ns !== 'html')
  const isInForeignNonIntegrationContext = () => {
    if (nsStack.length === 0) return false
    const top = nsStack[nsStack.length - 1]!
    return top.ns !== 'html' && !top.isHtmlIntegrationPoint && !top.isMathTextIntegrationPoint
  }

  /** 判断 `nsStack` 中是否已存在任意显式或合成 HTML 表格作用域节点（表容器或单元格/表题） */
  const hasHtmlTableScopeInNsStack = (): boolean => (
    nsStack.some((node) => (
      node.ns === 'html'
      && (TABLE_CONTAINER_TAGS.has(node.tagName) || TABLE_CONTENT_CONTAINER_TAGS.has(node.tagName))
    ))
  )

  /** 按 HTML5 `in column group` 规则：遇非 `col`/`template` 标签或非空白文本前隐式弹出栈顶 `html:colgroup` */
  const popImplicitColgroupIfNeeded = () => {
    const top = nsStack[nsStack.length - 1]
    if (top?.ns === 'html' && top.tagName === 'colgroup') {
      nsStack.pop()
    }
  }

  /**
   * 同步清理表外悬空表容器节点（与 `wrapDetachedTableFragmentsFromTokens` 的 `closeSyntheticWrap()` 严格同构）：
   * 仅当当前顶部连续 HTML 段中无显式 `html:table` 且不在 `td`/`th`/`caption` 内容槽位内时，
   * 截断首个表容器节点（`thead`/`tbody`/`tfoot`/`tr`/`colgroup`）及其上方滞留节点。
   */
  const clearDetachedTableContainersInNsStack = () => {
    let segmentStart = nsStack.length
    while (segmentStart > 0 && nsStack[segmentStart - 1]!.ns === 'html') {
      segmentStart -= 1
    }
    let firstContainerIdx = -1
    for (let idx = segmentStart; idx < nsStack.length; idx += 1) {
      const tag = nsStack[idx]!.tagName
      if (tag === 'table' || TABLE_CONTENT_CONTAINER_TAGS.has(tag)) return
      if (firstContainerIdx < 0 && TABLE_CONTAINER_TAGS.has(tag)) {
        firstContainerIdx = idx
      }
    }
    if (firstContainerIdx >= 0) {
      nsStack.length = firstContainerIdx
    }
  }

  const isForeignInsertionMode = (tagName: string): boolean => {
    if (nsStack.length === 0) return false
    const top = nsStack[nsStack.length - 1]!
    if (top.ns === 'html' || top.isHtmlIntegrationPoint) return false
    if (top.ns === 'math' && top.tagName === 'annotation-xml' && tagName === 'svg') return false
    if (top.isMathTextIntegrationPoint) {
      return tagName === 'mglyph' || tagName === 'malignmark'
    }
    return true
  }

  const popForeignToHtmlOrIntegrationPoint = () => {
    while (nsStack.length > 0) {
      const top = nsStack[nsStack.length - 1]!
      if (top.ns === 'html' || top.isHtmlIntegrationPoint || top.isMathTextIntegrationPoint) break
      nsStack.pop()
    }
  }

  /** 在 `nsStack` 顶层连续 HTML 段内按 HTML5 button scope 规则隐式闭合开放的 `html:p` */
  const closeHtmlPInNamespaceStack = () => {
    for (let idx = nsStack.length - 1; idx >= 0; idx -= 1) {
      const node = nsStack[idx]!
      if (node.ns !== 'html') break
      if (node.tagName === 'p') {
        nsStack.length = idx
        return
      }
      if (HTML_P_CLOSE_STOP_TAGS.has(node.tagName)) break
    }
  }

  /** 在限定表格边界内弹出最外层匹配的 HTML 表格节点及其上方全部节点；若直接命中边界则清除边界上方滞留外来节点 */
  const popOutermostInNsStack = (target: ReadonlySet<string>, stopAt: ReadonlySet<string>): boolean => {
    let deepest = -1
    let stopIdx = -1
    for (let idx = nsStack.length - 1; idx >= 0; idx -= 1) {
      const node = nsStack[idx]!
      if (node.ns !== 'html') continue
      if (target.has(node.tagName)) {
        deepest = idx
      } else if (stopAt.has(node.tagName)) {
        stopIdx = idx
        break
      }
    }
    if (deepest >= 0) {
      nsStack.length = deepest
      return true
    }
    if (stopIdx >= 0 && stopIdx + 1 < nsStack.length) {
      nsStack.length = stopIdx + 1
    }
    return false
  }

  /** 按 HTML5 规则将 HTML 命名空间起始标签压入 `nsStack`，同步维护 `html:p` 隐式闭合与外层表格容器作用域 */
  const pushHtmlInNamespaceStack = (tagName: string) => {
    if (nsStack.length > 0 && HTML_P_CLOSING_TAGS.has(tagName)) {
      closeHtmlPInNamespaceStack()
    }
    if (tagName === 'table') {
      for (let idx = nsStack.length - 1; idx >= 0; idx -= 1) {
        const node = nsStack[idx]!
        if (node.ns !== 'html') continue
        if (TABLE_CONTENT_CONTAINER_TAGS.has(node.tagName)) break
        if (TABLE_CONTAINER_TAGS.has(node.tagName)) {
          let detachedStart = idx
          let foundTable = false
          for (let tableIdx = idx; tableIdx >= 0; tableIdx -= 1) {
            const candidate = nsStack[tableIdx]!
            if (candidate.ns !== 'html') break
            if (candidate.tagName === 'table') {
              nsStack.length = tableIdx
              foundTable = true
              break
            }
            if (TABLE_CONTAINER_TAGS.has(candidate.tagName)) {
              detachedStart = tableIdx
            }
          }
          if (!foundTable) {
            nsStack.length = detachedStart
          }
          break
        }
      }
      nsStack.push({ ns: 'html', tagName: 'table' })
      return
    }
    if (TABLE_ONLY_CHILD_TAGS.has(tagName)) {
      // 外来命名空间集成点内若外层不处于任何显式或合成 HTML 表格作用域，按 HTML5 `in body` 规则忽略裸表子标签
      if (isInForeignSubtree() && !hasHtmlTableScopeInNsStack()) {
        return
      }
      if (DETACHED_TABLE_SECTION_TAGS.has(tagName)) {
        popOutermostInNsStack(TABLE_SECTION_REPLACE_TAGS, TABLE_ONLY_STOP_TAGS)
        nsStack.push({ ns: 'html', tagName })
      } else if (tagName === 'col') {
        popOutermostInNsStack(TABLE_COL_REPLACE_TAGS, TABLE_COL_STOP_TAGS)
      } else if (tagName === 'tr') {
        popOutermostInNsStack(TABLE_ROW_REPLACE_TAGS, TABLE_ROW_STOP_TAGS)
        const top = nsStack[nsStack.length - 1]
        if (top?.ns === 'html' && top.tagName === 'table') {
          nsStack.push({ ns: 'html', tagName: 'tbody' })
        }
        nsStack.push({ ns: 'html', tagName: 'tr' })
      } else if (tagName === 'td' || tagName === 'th') {
        popOutermostInNsStack(TABLE_CELL_REPLACE_TAGS, TABLE_CELL_STOP_TAGS)
        const top = nsStack[nsStack.length - 1]
        if (top?.ns === 'html' && top.tagName === 'table') {
          nsStack.push({ ns: 'html', tagName: 'tbody' }, { ns: 'html', tagName: 'tr' })
        } else if (top?.ns === 'html' && TABLE_ROW_GROUP_TAGS.has(top.tagName)) {
          nsStack.push({ ns: 'html', tagName: 'tr' })
        }
        nsStack.push({ ns: 'html', tagName })
      }
      return
    }
    clearDetachedTableContainersInNsStack()
    if (nsStack.length > 0 && !HTML_VOID_TAGS.has(tagName)) {
      nsStack.push({ ns: 'html', tagName })
    }
  }

  /** 按 HTML5 外来命名空间、集成点与外层表格作用域规则处理闭合标签；若在顶部连续外来段内命中同名外来标签则返回 true */
  const closeInNamespaceStack = (closeTagName: string): boolean => {
    if (nsStack.length === 0) return false
    const top = nsStack[nsStack.length - 1]!
    if (top.ns !== 'html') {
      if (
        (closeTagName === 'br' || closeTagName === 'p')
        && !top.isHtmlIntegrationPoint
        && !top.isMathTextIntegrationPoint
      ) {
        popForeignToHtmlOrIntegrationPoint()
      } else {
        for (let idx = nsStack.length - 1; idx >= 0; idx -= 1) {
          const node = nsStack[idx]!
          if (node.ns === 'html') break
          if (node.tagName === closeTagName) {
            nsStack.length = idx
            return true
          }
        }
      }
    }

    // HTML5 table scope 闭合：遇 `</table>`/`</tr>`/`</td>`/`</th>`/`</caption>` 等同步弹出上方滞留外来节点与对应外层表容器
    if (HTML_TABLE_CLOSE_TAGS.has(closeTagName)) {
      const stopAt = closeTagName === 'table'
        ? undefined
        : closeTagName === 'tr'
          ? TABLE_ROW_STOP_TAGS
          : closeTagName === 'td' || closeTagName === 'th'
            ? TABLE_CELL_STOP_TAGS
            : TABLE_ONLY_STOP_TAGS
      for (let idx = nsStack.length - 1; idx >= 0; idx -= 1) {
        const node = nsStack[idx]!
        if (node.ns !== 'html') continue
        if (node.tagName === closeTagName) {
          nsStack.length = idx
          return false
        }
        if (stopAt?.has(node.tagName)) break
      }
      return false
    }

    let startIdx = nsStack.length - 1
    while (startIdx >= 0 && nsStack[startIdx]!.ns !== 'html') {
      const node = nsStack[startIdx]!
      if (
        node.isHtmlIntegrationPoint
        || node.isMathTextIntegrationPoint
        || (node.ns === 'math' && node.tagName === 'annotation-xml')
      ) {
        break
      }
      startIdx -= 1
    }
    for (let idx = startIdx; idx >= 0; idx -= 1) {
      const node = nsStack[idx]!
      if (node.tagName === closeTagName) {
        nsStack.length = idx
        return false
      }
      if (node.ns !== 'html') break
      if (HTML_TABLE_CLOSE_BARRIERS.has(node.tagName) && !HTML_TABLE_CLOSE_BARRIERS.has(closeTagName)) {
        break
      }
      if (HTML_SPECIAL_CLOSE_BARRIERS.has(node.tagName) && !HTML_SPECIAL_CLOSE_BARRIERS.has(closeTagName)) {
        break
      }
    }
    return false
  }

  const pushText = (
    raw: string,
    foreign = isInForeignNonIntegrationContext(),
    inForeignSubtree = isInForeignSubtree(),
  ) => {
    if (!raw || inTemplate()) return
    const prev = tokens[tokens.length - 1]
    if (
      prev
      && prev.kind === 'text'
      && Boolean(prev.foreign) === foreign
      && Boolean(prev.inForeignSubtree) === inForeignSubtree
    ) {
      prev.raw += raw
    } else {
      const token: HtmlLexToken = { kind: 'text', raw }
      if (foreign) token.foreign = true
      if (inForeignSubtree) token.inForeignSubtree = true
      tokens.push(token)
    }
  }

  while (i < len) {
    if (html[i] !== '<') {
      const nextLt = html.indexOf('<', i)
      const end = nextLt < 0 ? len : nextLt
      const raw = html.slice(i, end)
      if (!isInForeignNonIntegrationContext()) {
        if (/[^ \t\n\r\f]/.test(raw)) {
          popImplicitColgroupIfNeeded()
        }
        if (!/^\s*$/u.test(raw)) {
          clearDetachedTableContainersInNsStack()
        }
      }
      pushText(raw)
      i = end
      continue
    }

    // HTML 注释（兼容短注释 `<!-->`、`<!--->` 与异常闭合 `--!>`）
    if (html.startsWith('<!--', i)) {
      let end: number
      if (html[i + 4] === '>') {
        end = i + 5
      } else if (html.startsWith('->', i + 4)) {
        end = i + 6
      } else {
        const closeNormal = html.indexOf('-->', i + 4)
        const closeBang = html.indexOf('--!>', i + 4)
        if (closeNormal >= 0 && (closeBang < 0 || closeNormal < closeBang)) {
          end = closeNormal + 3
        } else if (closeBang >= 0) {
          end = closeBang + 4
        } else {
          end = len
        }
      }
      if (!inTemplate()) {
        const token: HtmlLexToken = { kind: 'comment', raw: html.slice(i, end) }
        if (isInForeignSubtree()) token.inForeignSubtree = true
        tokens.push(token)
      }
      i = end
      continue
    }

    // 外来命名空间内的精确 `<![CDATA[...]]>` 按 XML CDATA 扫至 `]]>`；HTML 命名空间内按伪注释停在首个 `>`
    if (inForeignCdataContext() && html.startsWith('<![CDATA[', i)) {
      const closeCdata = html.indexOf(']]>', i + 9)
      const end = closeCdata < 0 ? len : closeCdata + 3
      if (!inTemplate()) {
        tokens.push({ kind: 'declaration', raw: html.slice(i, end), foreign: true, inForeignSubtree: true })
      }
      i = end
      continue
    }

    // DOCTYPE / 处理指令 / 伪注释
    if (i + 1 < len && (html[i + 1] === '!' || html[i + 1] === '?')) {
      const closeGt = html.indexOf('>', i + 2)
      const end = closeGt < 0 ? len : closeGt + 1
      if (!inTemplate()) {
        const token: HtmlLexToken = { kind: 'declaration', raw: html.slice(i, end) }
        if (isInForeignSubtree()) token.inForeignSubtree = true
        tokens.push(token)
      }
      i = end
      continue
    }

    // 结束标签 `</tag...>` 与 HTML5 伪注释（Bogus Comment，如 `</1 ...>`、`</>`）
    if (i + 1 < len && html[i + 1] === '/') {
      if (i + 2 < len && /[A-Za-z]/u.test(html[i + 2]!)) {
        let nameEnd = i + 3
        while (nameEnd < len && !/[\t\n\f\r />]/u.test(html[nameEnd]!)) {
          nameEnd += 1
        }
        const tagName = toAsciiLower(html.slice(i + 2, nameEnd))
        const tagEnd = scanHtmlTagEnd(html, nameEnd)
        if (tagEnd < 0) {
          pushText(html.slice(i))
          break
        }
        const wasInForeignNonIntegration = isInForeignNonIntegrationContext()
        const wasInForeignSubtree = isInForeignSubtree()
        if (!wasInForeignNonIntegration && tagName !== 'colgroup' && tagName !== 'col' && tagName !== 'template') {
          popImplicitColgroupIfNeeded()
        }
        if (inTemplate()) {
          // 若当前外来栈顶部存在同名外来 `<template>` 则仅闭合外来标签；否则按 HTML5 `in template` 闭合当前层模板
          const closedForeign = closeInNamespaceStack(tagName)
          if (tagName === 'template' && !closedForeign) {
            nsStack = savedNsStacks.pop()!
            if (!inTemplate()) {
              const token: HtmlLexToken = {
                kind: 'rawtext',
                tagName: 'template',
                raw: html.slice(templateStart, tagEnd),
              }
              if (isInForeignSubtree()) token.inForeignSubtree = true
              tokens.push(token)
              templateStart = -1
            }
          }
          i = tagEnd
          continue
        }
        const closedForeign = closeInNamespaceStack(tagName)
        const isForeignClose = closedForeign || isInForeignNonIntegrationContext()
        if (!isForeignClose && !HTML_TABLE_CLOSE_TAGS.has(tagName) && tagName !== 'col' && tagName !== 'template') {
          clearDetachedTableContainersInNsStack()
        }
        const token: HtmlLexToken = { kind: 'closeTag', tagName, raw: html.slice(i, tagEnd) }
        if (isForeignClose) token.foreign = true
        // 当表格闭合标签已弹出上方滞留外来节点并回到 HTML 顶层时，不再误标为 inForeignSubtree
        const escapedForeignViaTableClose = (
          HTML_TABLE_CLOSE_TAGS.has(tagName)
          && !isForeignClose
          && !isInForeignSubtree()
        )
        if (!escapedForeignViaTableClose && (wasInForeignSubtree || isInForeignSubtree())) {
          token.inForeignSubtree = true
        }
        tokens.push(token)
        i = tagEnd
        continue
      }
      const closeGt = html.indexOf('>', i + 2)
      const end = closeGt < 0 ? len : closeGt + 1
      if (!inTemplate()) {
        const token: HtmlLexToken = { kind: 'comment', raw: html.slice(i, end) }
        if (isInForeignSubtree()) token.inForeignSubtree = true
        tokens.push(token)
      }
      i = end
      continue
    }

    // 起始标签 `<tag...>`
    if (i + 1 < len && /[A-Za-z]/u.test(html[i + 1]!)) {
      let nameEnd = i + 2
      while (nameEnd < len && !/[\t\n\f\r />]/u.test(html[nameEnd]!)) {
        nameEnd += 1
      }
      const tagName = toAsciiLower(html.slice(i + 1, nameEnd))
      const tagInfo = scanHtmlTagEndInfo(html, nameEnd)
      if (!tagInfo) {
        pushText(html.slice(i))
        break
      }
      const { end: tagEnd, selfClosing } = tagInfo

      // 判断是否处于外来命名空间插入模式，并处理 HTML5 §13.2.6.5 外来逃逸标签
      let foreignMode = isForeignInsertionMode(tagName)
      if (
        foreignMode
        && (
          FOREIGN_BREAKOUT_TAGS.has(tagName)
          || (tagName === 'font' && hasForeignFontBreakoutAttr(html, nameEnd, tagEnd))
        )
      ) {
        popForeignToHtmlOrIntegrationPoint()
        foreignMode = false
      }

      if (foreignMode) {
        // 外来命名空间内不切入 HTML rawtext / plaintext / template，按普通外来元素维护命名空间栈与自闭合
        if (!selfClosing) {
          const ns = nsStack[nsStack.length - 1]!.ns as 'svg' | 'math'
          const isHtmlIntegrationPoint = (
            (ns === 'svg' && SVG_HTML_INTEGRATION_POINTS.has(tagName))
            || (ns === 'math' && tagName === 'annotation-xml' && isHtmlAnnotationXmlTag(html, nameEnd, tagEnd))
          )
          const isMathTextIntegrationPoint = ns === 'math' && MATHML_TEXT_INTEGRATION_POINTS.has(tagName)
          nsStack.push({ ns, tagName, isHtmlIntegrationPoint, isMathTextIntegrationPoint })
        }
        if (!inTemplate()) {
          tokens.push({ kind: 'openTag', tagName, raw: html.slice(i, tagEnd), foreign: true, inForeignSubtree: true })
        }
        i = tagEnd
        continue
      }

      // HTML 命名空间（含 HTML 集成点与 MathML 文本集成点内）：
      // 遇非 `col`/`template` 起始标签前先隐式弹出栈顶 `html:colgroup`
      if (tagName !== 'col' && tagName !== 'template') {
        popImplicitColgroupIfNeeded()
      }
      const inForeignSubtreeBefore = isInForeignSubtree()

      if (tagName === 'template') {
        if (!inTemplate()) {
          templateStart = i
        }
        savedNsStacks.push(nsStack)
        nsStack = []
        i = tagEnd
        continue
      }

      if (tagName === 'plaintext') {
        clearDetachedTableContainersInNsStack()
        if (inTemplate()) {
          tokens.push({
            kind: 'rawtext',
            tagName: 'template',
            raw: html.slice(templateStart, len),
          })
          savedNsStacks.length = 0
          nsStack = []
          templateStart = -1
        } else {
          const token: HtmlLexToken = { kind: 'rawtext', tagName, raw: html.slice(i, len) }
          if (inForeignSubtreeBefore) token.inForeignSubtree = true
          tokens.push(token)
        }
        i = len
        continue
      }

      if (tagName === 'script') {
        clearDetachedTableContainersInNsStack()
        const rawEnd = findHtmlScriptEnd(html, tagEnd)
        if (!inTemplate()) {
          const token: HtmlLexToken = { kind: 'rawtext', tagName, raw: html.slice(i, rawEnd) }
          if (inForeignSubtreeBefore) token.inForeignSubtree = true
          tokens.push(token)
        }
        i = rawEnd
        continue
      }

      if (HTML_RAWTEXT_TAGS.has(tagName)) {
        clearDetachedTableContainersInNsStack()
        const rawEnd = findHtmlRawtextEnd(html, tagEnd, tagName)
        if (!inTemplate()) {
          const token: HtmlLexToken = { kind: 'rawtext', tagName, raw: html.slice(i, rawEnd) }
          if (inForeignSubtreeBefore) token.inForeignSubtree = true
          tokens.push(token)
        }
        i = rawEnd
        continue
      }

      if (tagName === 'svg' || tagName === 'math') {
        clearDetachedTableContainersInNsStack()
        if (!selfClosing) {
          nsStack.push({ ns: tagName, tagName })
        }
        if (!inTemplate()) {
          const token: HtmlLexToken = { kind: 'openTag', tagName, raw: html.slice(i, tagEnd) }
          if (inForeignSubtreeBefore) token.inForeignSubtree = true
          tokens.push(token)
        }
        i = tagEnd
        continue
      }

      pushHtmlInNamespaceStack(tagName)
      if (!inTemplate()) {
        const token: HtmlLexToken = { kind: 'openTag', tagName, raw: html.slice(i, tagEnd) }
        if (isInForeignSubtree()) token.inForeignSubtree = true
        tokens.push(token)
      }
      i = tagEnd
      continue
    }

    if (!isInForeignNonIntegrationContext()) {
      popImplicitColgroupIfNeeded()
      clearDetachedTableContainersInNsStack()
    }
    pushText('<')
    i += 1
  }

  // 未闭合的 `<template>` 直至 EOF 合并为单个惰性 rawtext token
  if (inTemplate() && templateStart >= 0) {
    tokens.push({
      kind: 'rawtext',
      tagName: 'template',
      raw: html.slice(templateStart, len),
    })
  }

  return tokens
}

/** 词法级检测 HTML 是否包含真实 `<body...>` 起始标签（忽略注释、属性值、外来命名空间与原始文本标签内容） */
function hasRealBodyStartTagInTokens(tokens: readonly HtmlLexToken[]): boolean {
  return tokens.some((token) => token.kind === 'openTag' && !token.foreign && token.tagName === 'body')
}

function closeTagsForSyntheticWrap(wrap: SyntheticTableWrap): string {
  if (wrap === 'tr') return '</tr></tbody></table>'
  if (wrap === 'tbody') return '</tbody></table>'
  if (wrap === 'colgroup') return '</colgroup></table>'
  return '</table>'
}

/**
 * 基于已扫描词法流为表外裸表格子元素自动补齐缺失的外层包装：
 * - 为每个显式 `<table>` 维护独立内部状态栈（追踪 `caption`/`colgroup`/`thead`/`tbody`/`tfoot`/`tr`/`td`/`th` 与 HTML5 隐式闭合）；
 * - 显式表栈为空时遇到 `caption`/`colgroup`/`col`/`thead`/`tbody`/`tfoot`/`tr`/`td`/`th`，
 *   按层级自动补齐 `<table>`（及必要的 `<colgroup>`/`<tbody>`/`<tr>`），确保 `<td>A</td><tr><td>B</td></tr>` 保持两行、
 *   `<col width="100"><tr><td>A</td></tr>` 不吞正文，并在遇到非表格元素、完整表格或输入结束时干净闭合。
 */
function wrapDetachedTableFragmentsFromTokens(tokens: readonly HtmlLexToken[]): string {
  let out = ''
  const explicitTableStacks: string[][] = []
  let synthWrap: SyntheticTableWrap | null = null
  const synthStack: string[] = []
  let pendingTrivia = ''

  const inContentContainer = () => synthStack.some((tag) => TABLE_CONTENT_CONTAINER_TAGS.has(tag))
  const flushTrivia = () => {
    if (pendingTrivia) {
      out += pendingTrivia
      pendingTrivia = ''
    }
  }
  const closeSyntheticWrap = () => {
    if (!synthWrap) {
      flushTrivia()
      return
    }
    out += closeTagsForSyntheticWrap(synthWrap)
    synthWrap = null
    synthStack.length = 0
    flushTrivia()
  }
  const transitionSyntheticWrap = (target: SyntheticTableWrap) => {
    if (synthWrap === target) return
    if (target === 'table') {
      if (synthWrap === null) out += '<table>'
      else if (synthWrap === 'colgroup') out += '</colgroup>'
      else if (synthWrap === 'tbody') out += '</tbody>'
      else if (synthWrap === 'tr') out += '</tr></tbody>'
    } else if (target === 'colgroup') {
      if (synthWrap === null) out += '<table><colgroup>'
      else if (synthWrap === 'table') out += '<colgroup>'
      else if (synthWrap === 'tbody') out += '</tbody><colgroup>'
      else if (synthWrap === 'tr') out += '</tr></tbody><colgroup>'
    } else if (target === 'tbody') {
      if (synthWrap === null) out += '<table><tbody>'
      else if (synthWrap === 'table') out += '<tbody>'
      else if (synthWrap === 'colgroup') out += '</colgroup><tbody>'
      else if (synthWrap === 'tr') out += '</tr>'
    } else {
      // target === 'tr'
      if (synthWrap === null) out += '<table><tbody><tr>'
      else if (synthWrap === 'table') out += '<tbody><tr>'
      else if (synthWrap === 'colgroup') out += '</colgroup><tbody><tr>'
      else if (synthWrap === 'tbody') out += '<tr>'
    }
    synthWrap = target
  }

  const popMatchingTag = (tag: string, stopAt?: ReadonlySet<string>): boolean => {
    for (let idx = synthStack.length - 1; idx >= 0; idx -= 1) {
      const current = synthStack[idx]!
      if (current === tag) {
        synthStack.length = idx
        return true
      }
      if (stopAt?.has(current)) return false
    }
    return false
  }

  for (const token of tokens) {
    // 外来命名空间（SVG/MathML）内部令牌绝不进入 HTML 表格栈或合成包装逻辑，防止向 <svg>/<math> 注入 <table> 触发命名空间逃逸
    if (token.foreign) {
      if (explicitTableStacks.length === 0) {
        if (synthWrap !== null && !inContentContainer()) {
          closeSyntheticWrap()
        } else {
          flushTrivia()
        }
      }
      out += token.raw
      continue
    }

    if (explicitTableStacks.length > 0) {
      const currentTable = explicitTableStacks[explicitTableStacks.length - 1]!
      if (token.kind === 'openTag') {
        const tag = token.tagName!
        if (tag === 'table') {
          // 仅在 td/th/caption 内容槽位内遇新 <table> 时递增真实嵌套深度；
          // 在表格容器层遇新 <table> 按 HTML5 规则隐式闭合前表并重置当前表内部状态
          const inSlot = currentTable.some((ancestor) => TABLE_CONTENT_CONTAINER_TAGS.has(ancestor))
          if (inSlot) {
            explicitTableStacks.push([])
          } else {
            currentTable.length = 0
          }
        } else if (DETACHED_TABLE_SECTION_TAGS.has(tag)) {
          currentTable.length = 0
          currentTable.push(tag)
        } else if (tag === 'col') {
          if (currentTable[currentTable.length - 1] !== 'colgroup') {
            currentTable.length = 0
            currentTable.push('colgroup')
          }
        } else if (tag === 'tr') {
          while (currentTable.length > 0 && !TABLE_ROW_GROUP_TAGS.has(currentTable[currentTable.length - 1]!)) {
            currentTable.pop()
          }
          if (currentTable.length === 0) {
            currentTable.push('tbody')
          }
          currentTable.push('tr')
        } else if (tag === 'td' || tag === 'th') {
          while (
            currentTable.length > 0
            && (
              currentTable[currentTable.length - 1] === 'td'
              || currentTable[currentTable.length - 1] === 'th'
              || currentTable[currentTable.length - 1] === 'caption'
              || currentTable[currentTable.length - 1] === 'colgroup'
            )
          ) {
            currentTable.pop()
          }
          if (currentTable.length === 0) {
            currentTable.push('tbody', 'tr')
          } else if (TABLE_ROW_GROUP_TAGS.has(currentTable[currentTable.length - 1]!)) {
            currentTable.push('tr')
          }
          currentTable.push(tag)
        }
      } else if (token.kind === 'closeTag') {
        const tag = token.tagName!
        if (tag === 'table') {
          explicitTableStacks.pop()
        } else if (tag === 'td' || tag === 'th' || tag === 'caption' || tag === 'colgroup') {
          if (currentTable[currentTable.length - 1] === tag) {
            currentTable.pop()
          }
        } else if (tag === 'tr') {
          const trIdx = currentTable.lastIndexOf('tr')
          if (trIdx >= 0) currentTable.length = trIdx
        } else if (TABLE_ROW_GROUP_TAGS.has(tag)) {
          const groupIdx = currentTable.lastIndexOf(tag)
          if (groupIdx >= 0) currentTable.length = groupIdx
        }
      }
      out += token.raw
      continue
    }

    if (token.kind === 'openTag') {
      const tag = token.tagName!
      if (tag === 'table') {
        if (synthWrap !== null && !inContentContainer()) {
          closeSyntheticWrap()
        } else {
          flushTrivia()
        }
        explicitTableStacks.push([])
        out += token.raw
        continue
      }

      // 处于外来命名空间子树内（含 `<svg><foreignObject>` / `<math><mi>` 等集成点）时，
      // 绝不为表外裸表格标签合成外层 `<table>`，避免跨界吞噬外层外来闭合标签及后续正文
      if (token.inForeignSubtree && TABLE_ONLY_CHILD_TAGS.has(tag)) {
        if (synthWrap !== null && !inContentContainer()) {
          closeSyntheticWrap()
        } else {
          flushTrivia()
        }
        out += token.raw
        continue
      }

      if (DETACHED_TABLE_SECTION_TAGS.has(tag)) {
        synthStack.length = 0
        transitionSyntheticWrap('table')
        flushTrivia()
        synthStack.push(tag)
        out += token.raw
        continue
      }

      if (tag === 'col') {
        if (synthStack.includes('colgroup')) {
          flushTrivia()
          out += token.raw
          continue
        }
        synthStack.length = 0
        transitionSyntheticWrap('colgroup')
        flushTrivia()
        out += token.raw
        continue
      }

      if (tag === 'tr') {
        while (synthStack.length > 0 && !TABLE_ROW_GROUP_TAGS.has(synthStack[synthStack.length - 1]!)) {
          synthStack.pop()
        }
        if (synthStack.length > 0) {
          flushTrivia()
          synthStack.push('tr')
          out += token.raw
          continue
        }
        transitionSyntheticWrap('tbody')
        flushTrivia()
        synthStack.push('tr')
        out += token.raw
        continue
      }

      if (tag === 'td' || tag === 'th') {
        while (
          synthStack.length > 0
          && (
            synthStack[synthStack.length - 1] === 'td'
            || synthStack[synthStack.length - 1] === 'th'
            || synthStack[synthStack.length - 1] === 'caption'
            || synthStack[synthStack.length - 1] === 'colgroup'
          )
        ) {
          synthStack.pop()
        }
        if (synthStack.length > 0) {
          // 按 HTML5 表格解析语义：行组（thead/tbody/tfoot）内直接出现 td/th 时补入隐式 tr，
          // 确保后续遇 </tr> 可正确弹出隐式行与单元格，防止表后正文被 Foster Parenting 倒置。
          if (TABLE_ROW_GROUP_TAGS.has(synthStack[synthStack.length - 1]!)) {
            synthStack.push('tr')
          }
          flushTrivia()
          synthStack.push(tag)
          out += token.raw
          continue
        }
        transitionSyntheticWrap('tr')
        flushTrivia()
        synthStack.push(tag)
        out += token.raw
        continue
      }

      // 其他非表格起始标签：若不在打开的单元格/表格子容器内则闭合合成包装
      if (synthWrap !== null && !inContentContainer()) {
        closeSyntheticWrap()
      } else {
        flushTrivia()
      }
      out += token.raw
      continue
    }

    if (token.kind === 'closeTag') {
      const tag = token.tagName!
      if (synthWrap === null) {
        out += token.raw
        continue
      }
      // 外来命名空间子树内的 HTML 闭合标签不篡改外层合成包装（若不在内容槽位则先行安全闭合）
      if (token.inForeignSubtree) {
        if (!inContentContainer()) {
          closeSyntheticWrap()
        } else {
          flushTrivia()
        }
        out += token.raw
        continue
      }
      if (tag === 'table') {
        closeSyntheticWrap()
        continue
      }
      if (tag === 'body' || tag === 'html') {
        closeSyntheticWrap()
        out += token.raw
        continue
      }
      if (tag === 'td' || tag === 'th') {
        popMatchingTag(tag, new Set(['tr', 'thead', 'tbody', 'tfoot']))
        flushTrivia()
        out += token.raw
        continue
      }
      if (tag === 'caption') {
        popMatchingTag('caption')
        flushTrivia()
        out += token.raw
        continue
      }
      if (tag === 'tr') {
        if (popMatchingTag('tr', TABLE_ROW_GROUP_TAGS)) {
          flushTrivia()
          out += token.raw
          continue
        }
        if (synthWrap === 'tr') {
          synthStack.length = 0
          flushTrivia()
          transitionSyntheticWrap('tbody')
          continue
        }
        flushTrivia()
        out += token.raw
        continue
      }
      if (TABLE_ROW_GROUP_TAGS.has(tag)) {
        if (popMatchingTag(tag)) {
          flushTrivia()
          out += token.raw
          continue
        }
        if (tag === 'tbody' && (synthWrap === 'tbody' || synthWrap === 'tr')) {
          synthStack.length = 0
          flushTrivia()
          transitionSyntheticWrap('table')
          continue
        }
        flushTrivia()
        out += token.raw
        continue
      }
      if (tag === 'colgroup') {
        if (popMatchingTag('colgroup')) {
          flushTrivia()
          out += token.raw
          continue
        }
        if (synthWrap === 'colgroup') {
          synthStack.length = 0
          flushTrivia()
          transitionSyntheticWrap('table')
          continue
        }
        flushTrivia()
        out += token.raw
        continue
      }
      if (tag === 'col') {
        flushTrivia()
        out += token.raw
        continue
      }
      if (!inContentContainer()) {
        closeSyntheticWrap()
      } else {
        flushTrivia()
      }
      out += token.raw
      continue
    }

    if (token.kind === 'rawtext') {
      if (synthWrap !== null && !inContentContainer()) {
        closeSyntheticWrap()
      } else {
        flushTrivia()
      }
      out += token.raw
      continue
    }

    if (token.kind === 'comment' || token.kind === 'declaration') {
      if (synthWrap !== null && !inContentContainer()) {
        pendingTrivia += token.raw
      } else {
        flushTrivia()
        out += token.raw
      }
      continue
    }

    // token.kind === 'text'
    if (synthWrap !== null && !inContentContainer()) {
      if (/^\s*$/u.test(token.raw)) {
        pendingTrivia += token.raw
      } else {
        closeSyntheticWrap()
        out += token.raw
      }
    } else {
      flushTrivia()
      out += token.raw
    }
  }

  closeSyntheticWrap()
  return out
}

/** 词法级预处理：为表外裸表格子元素自动补齐外层表格包装 */
function wrapDetachedTableFragments(html: string): string {
  return wrapDetachedTableFragmentsFromTokens(scanHtmlLexTokens(html))
}

/**
 * 将 HTML 片段或完整文档解析为惰性文档中的容器节点：
 * - 先经词法级扫描跳过注释、引号属性值与原始文本标签，准确识别真实 `<body...>` 并对表外裸表格片段自动补包；
 * - 若输入包含真实 `<body...>`（完整文档），通过 `DOMParser` 解析并将 `<body>` 自身的安全继承排版样式（如合法字色）挂入外层容器；
 * - 否则在惰性文档内使用 `<template>`（HTML5 `in template` 插入模式）解析片段，免疫游离 `</div>` 截断并保留裸表格结构。
 */
export function parseHtmlFragmentIntoRoot(html: string): { doc: Document; root: HTMLElement } | null {
  if (typeof DOMParser === 'undefined') return null
  const tokens = scanHtmlLexTokens(html)
  const wrappedHtml = tokens.length > 0 ? wrapDetachedTableFragmentsFromTokens(tokens) : wrapDetachedTableFragments(html)
  if (hasRealBodyStartTagInTokens(tokens)) {
    const doc = new DOMParser().parseFromString(wrappedHtml, 'text/html')
    const root = doc.body
    if (!root) return null
    const rawBodyStyle = root.getAttribute('style')
    root.removeAttribute('style')
    if (rawBodyStyle && root.childNodes.length > 0) {
      const inheritedStyle = sanitizeClipboardStyleAttribute(rawBodyStyle, SAFE_BODY_INHERITED_STYLE_PROPERTIES)
      if (inheritedStyle) {
        const wrapper = doc.createElement('div')
        wrapper.setAttribute('style', inheritedStyle)
        while (root.firstChild) {
          wrapper.appendChild(root.firstChild)
        }
        root.appendChild(wrapper)
      }
    }
    return { doc, root }
  }

  const inertDoc = new DOMParser().parseFromString('', 'text/html')
  const root = inertDoc.body
  if (!root) return null
  const tpl = inertDoc.createElement('template')
  tpl.innerHTML = wrappedHtml

  let activeTable: HTMLTableElement | null = null
  let openColgroup: HTMLTableColElement | null = null
  let openTbody: HTMLTableSectionElement | null = null
  let openTr: HTMLTableRowElement | null = null
  let pendingTrivia: ChildNode[] = []

  const closeActiveTable = () => {
    activeTable = null
    openColgroup = null
    openTbody = null
    openTr = null
    if (pendingTrivia.length) {
      for (const trivia of pendingTrivia) {
        root.appendChild(trivia)
      }
      pendingTrivia = []
    }
  }

  for (const node of Array.from(tpl.content.childNodes)) {
    const isElement = node.nodeType === Node.ELEMENT_NODE
    const tag = isElement ? (node as Element).tagName.toUpperCase() : ''

    if (isElement && BARE_TABLE_CHILD_TAGS.has(tag)) {
      pendingTrivia = []
      if (!activeTable) {
        activeTable = inertDoc.createElement('table')
        root.appendChild(activeTable)
      }
      if (BARE_TABLE_SECTION_TAGS.has(tag)) {
        openColgroup = null
        openTbody = null
        openTr = null
        activeTable.appendChild(node)
      } else if (tag === 'COL') {
        openTbody = null
        openTr = null
        if (!openColgroup) {
          openColgroup = inertDoc.createElement('colgroup')
          activeTable.appendChild(openColgroup)
        }
        openColgroup.appendChild(node)
      } else if (tag === 'TR') {
        openColgroup = null
        openTr = null
        if (!openTbody) {
          openTbody = inertDoc.createElement('tbody')
          activeTable.appendChild(openTbody)
        }
        openTbody.appendChild(node)
      } else {
        // TD / TH
        openColgroup = null
        if (!openTbody) {
          openTbody = inertDoc.createElement('tbody')
          activeTable.appendChild(openTbody)
        }
        if (!openTr) {
          openTr = inertDoc.createElement('tr')
          openTbody.appendChild(openTr)
        }
        openTr.appendChild(node)
      }
      continue
    }

    const isTrivia = node.nodeType === Node.COMMENT_NODE
      || (node.nodeType === Node.TEXT_NODE && !(node.textContent ?? '').trim())
    if (activeTable && isTrivia) {
      pendingTrivia.push(node)
      continue
    }

    closeActiveTable()
    root.appendChild(node)
  }

  closeActiveTable()
  return { doc: inertDoc, root }
}

/** 判断剪贴板 HTML 去掉标签与不可见内容后是否无实质正文（例如复制图片时附带的单图包装 HTML） */
export function isImageOnlyWrapperHtml(html: string): boolean {
  if (!html || !html.trim()) return true
  if (typeof DOMParser === 'undefined') {
    return html.replace(/<[^>]*>/g, '').replace(/[\u00a0\u200b\ufeff\s]+/gu, '').length === 0
  }
  const parsed = parseHtmlFragmentIntoRoot(html)
  if (!parsed) return true
  const { root } = parsed
  root.querySelectorAll('script, style, meta, link, title, head, template').forEach((node) => node.remove())
  const visibleText = (root.textContent ?? '').replace(/[\u00a0\u200b\ufeff\s]+/gu, '')
  return visibleText.length === 0
}

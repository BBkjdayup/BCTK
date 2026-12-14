// 明确丢弃整棵子树的高危或非富文本元素
const DROP_SUBTREE_TAGS = new Set([
  'script',
  'style',
  'iframe',
  'object',
  'embed',
  'applet',
  'form',
  'input',
  'button',
  'textarea',
  'select',
  'option',
  'meta',
  'link',
  'base',
  'svg',
  'math',
  'template',
  'noscript',
  'frame',
  'frameset',
  'audio',
  'video',
  'source',
  'track',
  'marquee',
  'canvas',
  'portal',
  'head',
  'title',
])

// 允许保留的富文本排版、表格、列表、图片与公式占位标签白名单
const ALLOWED_TAGS = new Set([
  'p',
  'div',
  'span',
  'br',
  'hr',
  'strong',
  'b',
  'em',
  'i',
  'u',
  's',
  'del',
  'strike',
  'ins',
  'sub',
  'sup',
  'mark',
  'small',
  'code',
  'pre',
  'blockquote',
  'q',
  'cite',
  'abbr',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'ul',
  'ol',
  'li',
  'dl',
  'dt',
  'dd',
  'table',
  'caption',
  'colgroup',
  'col',
  'thead',
  'tbody',
  'tfoot',
  'tr',
  'td',
  'th',
  'a',
  'img',
  'figure',
  'figcaption',
  'ruby',
  'rt',
  'rp',
  'wbr',
])

const ALLOWED_GLOBAL_ATTRS = new Set([
  'class',
  'style',
  'title',
  'dir',
  'lang',
  'aria-label',
  'aria-hidden',
])

const ALLOWED_TAG_ATTRS: Record<string, ReadonlySet<string>> = {
  a: new Set(['href', 'target', 'rel']),
  img: new Set(['src', 'alt', 'width', 'height', 'data-resource-id', 'data-width', 'data-height', 'data-resource-load-error']),
  span: new Set(['data-latex', 'data-formula', 'data-type']),
  div: new Set(['data-latex', 'data-formula', 'data-type']),
  ol: new Set(['start', 'type', 'reversed']),
  ul: new Set(['type']),
  li: new Set(['value', 'type']),
  td: new Set(['colspan', 'rowspan', 'scope', 'headers', 'align', 'valign']),
  th: new Set(['colspan', 'rowspan', 'scope', 'headers', 'align', 'valign']),
  col: new Set(['span']),
  colgroup: new Set(['span']),
  table: new Set(['border', 'cellpadding', 'cellspacing']),
}

const SAFE_URL_PROTOCOLS = /^(?:https?:\/\/|mailto:|#)/iu
const SAFE_DATA_IMAGE = /^data:image\/(?:png|jpeg|jpg|gif|webp|bmp);base64,/iu
export const DANGEROUS_CSS_VALUE = /(?:url\s*\(|(?<![a-z0-9-])image\s*\(|image-set\s*\(|-webkit-image-set\s*\(|cross-fade\s*\(|(?:-moz-)?element\s*\(|src\s*\(|expression\s*\(|@import|-moz-binding|behavior\s*:|javascript\s*:|vbscript\s*:)/iu

// 严格 CSS 属性白名单，仅保留富文本排版、表格与列表展示属性，阻断 position/z-index/background-image/filter 等样式注入
const ALLOWED_STYLE_PROPERTIES = new Set([
  'color',
  'background-color',
  'font-size',
  'font-weight',
  'font-style',
  'font-family',
  'text-decoration',
  'text-decoration-line',
  'text-decoration-style',
  'text-decoration-thickness',
  'text-decoration-color',
  'text-align',
  'text-indent',
  'vertical-align',
  'line-height',
  'letter-spacing',
  'white-space',
  'word-break',
  'word-wrap',
  'overflow-wrap',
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
  'border-style',
  'border-color',
  'border-collapse',
  'border-spacing',
])

function normalizedUrl(raw: string) {
  return raw.replace(/[\u0000-\u0020\u007f]+/gu, '')
}

function isSafeUrl(raw: string, allowDataImage: boolean) {
  const value = normalizedUrl(raw)
  if (!value) return true
  // 拦截协议相对 URL（含带端口 `//evil.com:8080/x`）及反斜杠/混合斜杠变体
  if (value.startsWith('//') || value.startsWith('\\') || value.startsWith('/\\')) return false
  if (allowDataImage && SAFE_DATA_IMAGE.test(value)) return true
  if (SAFE_URL_PROTOCOLS.test(value)) return true
  // 相对路径不含冒号或冒号位于路径段之后才安全，防止 javascript:/vbscript:/data: 伪装
  const colon = value.indexOf(':')
  if (colon < 0) return true
  const slash = value.search(/[/?#\\]/u)
  return slash >= 0 && slash < colon
}

/**
 * 整串剥离闭合 CSS 注释；若出现未闭合注释起止符直接判定非法并返回 null，
 * 防止跨分号注释绕过声明拆分检查。
 */
export function stripClosedCssComments(raw: string): string | null {
  let result = ''
  let i = 0
  while (i < raw.length) {
    if (raw[i] === '/' && raw[i + 1] === '*') {
      const close = raw.indexOf('*/', i + 2)
      if (close < 0) return null
      i = close + 2
      continue
    }
    if (raw[i] === '*' && raw[i + 1] === '/') return null
    result += raw[i]
    i += 1
  }
  return result
}

/**
 * 预检整串 CSS 中是否存在裸反斜杠或跨声明偷渡的非法反斜杠转义，
 * 拦截末尾裸 `\`、`\`+换行、`\\`、`\;`、`\{`、`\}` 及越界十六进制码点。
 */
export function hasMalformedCssBackslash(raw: string): boolean {
  if (!raw.includes('\\')) return false
  let i = 0
  while (i < raw.length) {
    if (raw[i] !== '\\') {
      i += 1
      continue
    }
    if (i + 1 >= raw.length) return true
    const next = raw[i + 1]!
    if (
      next === '\r'
      || next === '\n'
      || next === '\f'
      || next === '\\'
      || next === ';'
      || next === '{'
      || next === '}'
    ) {
      return true
    }
    const hexMatch = /^[0-9a-fA-F]{1,6}[\t\n\f\r ]?/u.exec(raw.slice(i + 1))
    if (hexMatch) {
      const hexDigits = /^[0-9a-fA-F]{1,6}/u.exec(hexMatch[0])![0]
      const code = Number.parseInt(hexDigits, 16)
      if (!Number.isFinite(code) || code <= 0 || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) {
        return true
      }
      i += 1 + hexMatch[0].length
      continue
    }
    i += 2
  }
  return false
}

/**
 * 解码 CSS 反斜杠十六进制/字符转义，阻断 `\75rl(...)`、`u\72l(...)`、`c\6flor: inherit` 等转义绕过。
 */
export function decodeCssEscapes(raw: string): string | null {
  if (!raw.includes('\\')) return raw
  let result = ''
  let i = 0
  while (i < raw.length) {
    const ch = raw[i]!
    if (ch !== '\\') {
      result += ch
      i += 1
      continue
    }
    if (i + 1 >= raw.length) return null
    const next = raw[i + 1]!
    if (next === '\r' || next === '\n' || next === '\f' || next === '\\') return null
    const hexMatch = /^[0-9a-fA-F]{1,6}[\t\n\f\r ]?/u.exec(raw.slice(i + 1))
    if (hexMatch) {
      const hexDigits = /^[0-9a-fA-F]{1,6}/u.exec(hexMatch[0])![0]
      const code = Number.parseInt(hexDigits, 16)
      if (!Number.isFinite(code) || code <= 0 || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) {
        return null
      }
      result += String.fromCodePoint(code)
      i += 1 + hexMatch[0].length
      continue
    }
    result += next
    i += 2
  }
  return result
}

/**
 * 引号与括号感知的 CSS 声明拆分器：
 * - 单/双引号及圆括号内部的分号不拆分（保留 `font-family: 'A; B'`）；
 * - 引号内外遇到反斜杠转义对时整体跳过，防止 `\"`/`\(` 破坏括号与引号配对；
 * - 若存在未闭合引号、未配对圆括号或引号外方括号 `[`/`]`、花括号 `{`/`}` 则返回 `null`，由调用方整体拒绝。
 */
export function splitCssDeclarations(raw: string): string[] | null {
  const declarations: string[] = []
  let current = ''
  let quote: "'" | '"' | null = null
  let parenDepth = 0
  let i = 0

  while (i < raw.length) {
    const ch = raw[i]!
    if (quote !== null) {
      if (ch === '\\' && i + 1 < raw.length) {
        current += ch + raw[i + 1]!
        i += 2
        continue
      }
      if (ch === quote) quote = null
      current += ch
      i += 1
      continue
    }

    if (ch === '\\' && i + 1 < raw.length) {
      current += ch + raw[i + 1]!
      i += 2
      continue
    }
    if (ch === '[' || ch === ']' || ch === '{' || ch === '}') {
      return null
    }
    if (ch === "'" || ch === '"') {
      quote = ch
      current += ch
      i += 1
      continue
    }
    if (ch === '(') {
      parenDepth += 1
      current += ch
      i += 1
      continue
    }
    if (ch === ')') {
      if (parenDepth === 0) return null
      parenDepth -= 1
      current += ch
      i += 1
      continue
    }
    if (ch === ';' && parenDepth === 0) {
      const trimmed = current.trim()
      if (trimmed) declarations.push(trimmed)
      current = ''
      i += 1
      continue
    }
    current += ch
    i += 1
  }

  if (quote !== null || parenDepth !== 0) return null
  const tail = current.trim()
  if (tail) declarations.push(tail)
  return declarations
}

/**
 * 校验单条 CSS 声明值中的反斜杠转义是否会破坏引号字符串边界：
 * - 引号字面量内部若包含会解码为同种裸引号的转义（如双引号内的 `\"`/`\22`，单引号内的 `\'`/`\27`），直接拒绝；
 * - 引号外部若包含会解码为裸引号 `"`/`'` 的转义，直接拒绝；
 * - 对比解码前后的闭合引号对数量，若不一致或存在未闭合引号则直接拒绝，防止序列化出非法 CSS（如 `"A"B"C"`）。
 */
function hasCorruptedCssQuoteEscape(rawValue: string, decodedValue: string): boolean {
  if (!rawValue.includes('\\')) return false
  let rawQuote: "'" | '"' | null = null
  let rawQuotePairs = 0
  let i = 0

  while (i < rawValue.length) {
    const ch = rawValue[i]!
    if (ch === '\\') {
      if (i + 1 >= rawValue.length) return true
      const next = rawValue[i + 1]!
      if (next === '\r' || next === '\n' || next === '\f' || next === '\\') return true
      let decodedCh: string
      const hexMatch = /^[0-9a-fA-F]{1,6}[\t\n\f\r ]?/u.exec(rawValue.slice(i + 1))
      if (hexMatch) {
        const hexDigits = /^[0-9a-fA-F]{1,6}/u.exec(hexMatch[0])![0]
        const code = Number.parseInt(hexDigits, 16)
        if (!Number.isFinite(code) || code <= 0 || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff)) {
          return true
        }
        decodedCh = String.fromCodePoint(code)
        i += 1 + hexMatch[0].length
      } else {
        decodedCh = next
        i += 2
      }
      if (rawQuote !== null) {
        if (decodedCh === rawQuote) return true
      } else if (decodedCh === '"' || decodedCh === "'") {
        return true
      }
      continue
    }

    if (rawQuote !== null) {
      if (ch === rawQuote) {
        rawQuote = null
        rawQuotePairs += 1
      }
      i += 1
      continue
    }

    if (ch === "'" || ch === '"') {
      rawQuote = ch
    }
    i += 1
  }

  if (rawQuote !== null) return true

  let decodedQuote: "'" | '"' | null = null
  let decodedQuotePairs = 0
  for (let j = 0; j < decodedValue.length; j += 1) {
    const ch = decodedValue[j]!
    if (decodedQuote !== null) {
      if (ch === decodedQuote) {
        decodedQuote = null
        decodedQuotePairs += 1
      }
    } else if (ch === "'" || ch === '"') {
      decodedQuote = ch
    }
  }
  return decodedQuote !== null || decodedQuotePairs !== rawQuotePairs
}

/**
 * 校验解码后的单条 CSS 声明值是否包含危险语法结构：
 * - 若传入 `rawValue`，先拦截会解码为裸引号并破坏字符串边界的反斜杠转义；
 * - 禁止任意 `\`、`{`、`}`、`[`、`]`、`/*`、`*\/`；
 * - 禁止引号外分号、未闭合引号及未配对圆括号，阻断十六进制转义（如 `\3b`、`\27`、`\28`、`\5b`）跨声明或语法块偷渡。
 */
export function hasUnsafeCssValueSyntax(value: string, rawValue?: string): boolean {
  if (rawValue !== undefined && hasCorruptedCssQuoteEscape(rawValue, value)) return true
  if (value.includes('/*') || value.includes('*/')) return true
  let quote: "'" | '"' | null = null
  let parenDepth = 0
  for (let i = 0; i < value.length; i += 1) {
    const ch = value[i]!
    if (ch === '\\' || ch === '{' || ch === '}' || ch === '[' || ch === ']') return true
    if (quote !== null) {
      if (ch === quote) quote = null
      continue
    }
    if (ch === "'" || ch === '"') {
      quote = ch
      continue
    }
    if (ch === '(') {
      parenDepth += 1
      continue
    }
    if (ch === ')') {
      if (parenDepth === 0) return true
      parenDepth -= 1
      continue
    }
    if (ch === ';') return true
  }
  return quote !== null || parenDepth !== 0
}

export interface SanitizeStyleOptions {
  /** 允许保留的 CSS 属性白名单，默认使用富文本白名单 */
  allowedProperties?: ReadonlySet<string>
  /** 可选额外声明过滤钩子，返回 `false` 时剔除该声明 */
  acceptDeclaration?: (prop: string, value: string) => boolean
}

/** 按属性白名单、反混淆规则与可选声明过滤器净化内联 CSS `style` 属性 */
export function sanitizeStyleAttribute(
  raw: string,
  options: SanitizeStyleOptions = {},
): string {
  const allowedProperties = options.allowedProperties ?? ALLOWED_STYLE_PROPERTIES
  const acceptDeclaration = options.acceptDeclaration
  const uncommented = stripClosedCssComments(raw)
  if (uncommented === null || hasMalformedCssBackslash(uncommented)) return ''
  const declarations = splitCssDeclarations(uncommented)
  if (declarations === null) return ''
  const safeDeclarations: string[] = []
  for (const part of declarations) {
    const colon = part.indexOf(':')
    if (colon <= 0) continue
    const rawValue = part.slice(colon + 1)
    const decodedProp = decodeCssEscapes(part.slice(0, colon))
    const decodedValue = decodeCssEscapes(rawValue)
    if (decodedProp === null || decodedValue === null) continue
    const prop = decodedProp.replace(/[\u0000-\u001f\u007f]+/gu, '').trim().toLowerCase()
    if (!prop || !allowedProperties.has(prop)) continue
    const value = decodedValue.replace(/[\u0000-\u001f\u007f]+/gu, '').trim()
    if (!value) continue
    if (hasUnsafeCssValueSyntax(value, rawValue)) continue
    const compact = value.replace(/\s+/gu, '')
    if (DANGEROUS_CSS_VALUE.test(value) || DANGEROUS_CSS_VALUE.test(compact)) continue
    if (acceptDeclaration && !acceptDeclaration(prop, value)) continue
    safeDeclarations.push(`${prop}: ${value}`)
  }
  return safeDeclarations.join('; ')
}

function isAllowedAttr(tag: string, name: string) {
  if (ALLOWED_GLOBAL_ATTRS.has(name)) return true
  return ALLOWED_TAG_ATTRS[tag]?.has(name) ?? false
}

/**
 * 在前端 `v-html` 渲染前做严格 DOM 标签与属性白名单净化，拦截危险标签、
 * 未登记属性、内联事件处理器、伪协议链接与混淆 CSS 函数，同时保留受管图片、
 * 公式占位、列表与表格排版。
 */
export function sanitizeRichHtml(html: string): string {
  if (!html || !html.trim()) return ''
  if (typeof DOMParser === 'undefined') {
    return html
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;')
  }

  const doc = new DOMParser().parseFromString(html, 'text/html')
  const root = doc.body
  if (!root) return ''

  const walk = (container: Element) => {
    for (const child of [...container.childNodes]) {
      if (child.nodeType === Node.COMMENT_NODE) {
        child.remove()
        continue
      }
      if (!(child instanceof Element)) continue
      const tag = child.tagName.toLowerCase()
      if (DROP_SUBTREE_TAGS.has(tag)) {
        child.remove()
        continue
      }
      if (!ALLOWED_TAGS.has(tag)) {
        walk(child)
        child.replaceWith(...child.childNodes)
        continue
      }

      for (const attr of [...child.attributes]) {
        const name = attr.name.toLowerCase()
        if (!isAllowedAttr(tag, name)) {
          child.removeAttribute(attr.name)
          continue
        }
        if (name === 'style') {
          const clean = sanitizeStyleAttribute(attr.value)
          if (clean) child.setAttribute('style', clean)
          else child.removeAttribute('style')
          continue
        }
        if (name === 'href') {
          if (!isSafeUrl(attr.value, false)) child.removeAttribute(attr.name)
          continue
        }
        if (name === 'src') {
          if (!isSafeUrl(attr.value, tag === 'img')) {
            child.removeAttribute(attr.name)
          }
          continue
        }
        if (name === 'target') {
          const normalizedTarget = attr.value.trim().toLowerCase()
          if (!['_blank', '_self'].includes(normalizedTarget)) {
            child.removeAttribute(attr.name)
          } else {
            child.setAttribute('target', normalizedTarget)
          }
        }
      }
      if (tag === 'a' && child.getAttribute('target') === '_blank') {
        child.setAttribute('rel', 'noopener noreferrer')
      }
      walk(child)
    }
  }

  walk(root)
  return root.innerHTML
}

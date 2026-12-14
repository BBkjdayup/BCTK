import { splitCssDeclarations, stripClosedCssComments } from './sanitizeRichHtml'

export function parseListOrdinal(raw: string | null) {
  const text = raw?.trim() ?? ''
  const value = Number(text)
  return /^[-+]?\d+$/u.test(text) && value >= -2147483648 && value <= 2147483647 ? value : undefined
}

export function orderedStart(list: Element) {
  const start = parseListOrdinal(list.getAttribute('start'))
  if (start !== undefined) return start
  return list.hasAttribute('reversed') ? [...list.children].filter(item => item.tagName === 'LI').length : 1
}

export function markerType(node: Element) {
  const css: Record<string, string> = { disc:'disc', circle:'circle', square:'square', none:'none', 'decimal-leading-zero':'01', decimal:'1', 'upper-alpha':'A', 'upper-latin':'A',
    'lower-alpha':'a', 'lower-latin':'a', 'upper-roman':'I', 'lower-roman':'i' }
  let styleType = ''
  let important = false
  const rawStyle = node.getAttribute('style') ?? ''
  const uncommented = stripClosedCssComments(rawStyle)
  const declarations = (uncommented !== null ? splitCssDeclarations(uncommented) : null) ?? rawStyle.split(';')
  for (const declaration of declarations) {
    const match = /^\s*(list-style(?:-type)?)\s*:\s*([^!;]+?)\s*(!\s*important)?\s*$/iu.exec(declaration)
    if (!match) continue
    const shorthand = match[1]!.toLowerCase() === 'list-style'
    const rawValue = match[2]!.toLowerCase().trim()
    if (!rawValue) continue
    // 仅按 CSS ASCII 空白拆分（与 Rust rich_style.rs 的 split_ascii_whitespace() 保持一致）
    const words = rawValue.split(/[ \t\n\r\f]+/)
    const types = shorthand
      ? words.filter(word => word !== 'inside' && word !== 'outside') : words
    // 与 Rust rich_style::list_marker 对齐：仅 list-style 简写允许 `none` 作为 image 与显式 type 并列，长属性禁止多词
    let first: string
    if (types.length === 0) first = 'disc'
    else if (types.length === 1) first = types[0]!
    else if (shorthand && types.length === 2 && (types[0] === 'none' || types[1] === 'none')) {
      first = types[0] === 'none' ? types[1]! : types[0]!
    } else {
      first = 'unsupported'
    }
    const value = css[first]
    if (!important || match[3]) {
      styleType = value ?? 'unsupported'
      important = !!match[3]
    }
  }
  const type = styleType || node.getAttribute('type') || ''
  return styleType || (['a', 'A', 'i', 'I', '1', '01', 'disc', 'circle', 'square', 'none'].includes(type) ? type : '')
}

export function orderedLabel(number: number, type: string) {
  if (type === '01') return (number < 0 ? '-' : '') + String(Math.abs(number)).padStart(2, '0')
  let label = ''
  if ((type === 'a' || type === 'A') && number > 0) {
    for (let n = number; n > 0; n = Math.floor((n - 1) / 26)) {
      label = String.fromCharCode(65 + (n - 1) % 26) + label
    }
  } else if ((type === 'i' || type === 'I') && number > 0 && number <= 3999) {
    const digits = [['', 'I','II','III','IV','V','VI','VII','VIII','IX'],
      ['', 'X','XX','XXX','XL','L','LX','LXX','LXXX','XC'],
      ['', 'C','CC','CCC','CD','D','DC','DCC','DCCC','CM'], ['', 'M','MM','MMM']]
    label = [...String(number)].reverse().map((digit, i) => digits[i]![Number(digit)]).reverse().join('')
  }
  return label ? (type === type.toLowerCase() ? label.toLowerCase() : label) : String(number)
}

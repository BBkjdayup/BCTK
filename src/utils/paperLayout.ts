import {
  ElementType,
  getElementListByHTML,
  ImageDisplay,
  PaperDirection,
  RowFlex,
  TextDecorationStyle,
  type IEditorData,
  type IEditorOption,
  type IElement,
} from '@hufe921/canvas-editor'
import { fitTableColumns, tablePixelSize } from './tableGeometry'
import { orderedLabel, parseListOrdinal } from './orderedList'
import {
  QUESTION_TYPE_LABELS,
  type Paper,
  type PaperItem,
  type PaperPageSetup,
  type QuestionContentSlot,
  type QuestionType,
  type QuestionTypeDefinition,
  type RichContent,
  type TemplatePageSetup,
  type TemplateLayoutPreview,
  type TemplateFontTheme,
  type TemplateStylePrototype,
} from '../types/domain'
import { effectiveQuestionTypes, questionTypeLabel } from './questionTypes'
import { hashString } from './paperSourceSignature'
import { hasMeaningfulRichContent } from './richContent'
import { normalizeManagedResourceId } from './resourceId'
import { splitCssDeclarations } from './sanitizeRichHtml'
import {
  isCssColorKeyword,
  parseHtmlFragmentIntoRoot,
  sanitizeClipboardStyleAttribute,
} from './clipboardHtml'
// 保持向后兼容：原样重导出已迁至 clipboardHtml.ts 的剪贴板 HTML 判定函数
export { isImageOnlyWrapperHtml } from './clipboardHtml'

// This identifies the local adapter as well as the upstream editor. Changing
// it lets old template previews be regenerated when our OOXML mapping improves.
export const CANVAS_EDITOR_VERSION = '0.9.137-zhitiku.12'

export const PAPER_FORMULA_RENDER_SCALE_VERSION = 1

export interface PaperCanvasFormulaReference {
  kind: 'paper-formula'
  paperItemId: string
  contentSlot: QuestionContentSlot
  optionId?: string
  nodeId?: string
  ordinal: number
  sourceLatex: string
}

export interface PaperCanvasFormulaChange {
  reference: PaperCanvasFormulaReference
  latex: string
}

export interface PaperCanvasImageSource {
  src: string
  widthPx?: number | null
  heightPx?: number | null
}

export type PaperCanvasImageSources = ReadonlyMap<string, PaperCanvasImageSource>

export const DEFAULT_CANVAS_EDITOR_OPTIONS: IEditorOption = {
  locale: 'zhCN',
  defaultFont: 'Microsoft YaHei',
  defaultSize: 16,
  width: 794,
  height: 1123,
  scale: 1,
  pageGap: 20,
  margins: [72, 72, 72, 72],
  defaultRowMargin: 1,
  printPixelRatio: 2,
  pageNumber: { disabled: true },
}

export { paperLayoutSourceSignature } from './paperSourceSignature'

const WORD_NAMESPACE = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main'

function decodeHexXml(value: string) {
  if (!value || value.length % 2 !== 0) return ''
  const bytes = new Uint8Array(value.length / 2)
  for (let index = 0; index < value.length; index += 2) {
    const byte = Number.parseInt(value.slice(index, index + 2), 16)
    if (!Number.isFinite(byte)) return ''
    bytes[index / 2] = byte
  }
  return new TextDecoder().decode(bytes)
}

function fragmentDocument(value: string) {
  const xml = decodeHexXml(value)
  if (!xml) return null
  const document = new DOMParser().parseFromString(
    `<root xmlns:w="${WORD_NAMESPACE}">${xml}</root>`,
    'application/xml',
  )
  return document.querySelector('parsererror') ? null : document
}

function firstElement(document: Document | null, localName: string) {
  return document?.getElementsByTagNameNS('*', localName).item(0) ?? null
}

function wordAttribute(element: Element | null, localName = 'val') {
  return element?.getAttributeNS(WORD_NAMESPACE, localName)
    ?? element?.getAttribute(`w:${localName}`)
    ?? element?.getAttribute(localName)
    ?? null
}

function wordToggle(document: Document | null, localName: string) {
  const element = firstElement(document, localName)
  if (!element) return undefined
  const value = (wordAttribute(element) ?? '1').toLowerCase()
  return !['0', 'false', 'off', 'none'].includes(value)
}

function themeFont(themeName: string | null, theme?: TemplateFontTheme | null) {
  if (!themeName || !theme) return undefined
  const normalized = themeName.toLowerCase()
  if (normalized.startsWith('major')) {
    return normalized.includes('eastasia')
      ? theme.majorEastAsia ?? theme.majorLatin ?? undefined
      : theme.majorLatin ?? theme.majorEastAsia ?? undefined
  }
  if (normalized.startsWith('minor')) {
    return normalized.includes('eastasia')
      ? theme.minorEastAsia ?? theme.minorLatin ?? undefined
      : theme.minorLatin ?? theme.minorEastAsia ?? undefined
  }
  return undefined
}

function wordColor(value: string | null) {
  if (!value || value === 'auto' || value === 'none') return undefined
  return /^[0-9a-f]{6}$/i.test(value) ? `#${value}` : undefined
}

function wordHighlight(value: string | null) {
  if (!value || value === 'none') return undefined
  const colors: Record<string, string> = {
    black: '#000000',
    blue: '#0000ff',
    cyan: '#00ffff',
    green: '#00a000',
    magenta: '#ff00ff',
    red: '#ff0000',
    yellow: '#ffff00',
    white: '#ffffff',
    darkBlue: '#000080',
    darkCyan: '#008080',
    darkGreen: '#008000',
    darkMagenta: '#800080',
    darkRed: '#800000',
    darkYellow: '#808000',
    darkGray: '#808080',
    lightGray: '#c0c0c0',
  }
  return colors[value]
}

function templateStyle(
  prototype?: TemplateStylePrototype | null,
  fontTheme?: TemplateFontTheme | null,
  page?: TemplatePageSetup | null,
): Partial<IElement> {
  if (!prototype) return {}
  const paragraph = fragmentDocument(prototype.paragraphProperties)
  const run = fragmentDocument(prototype.runProperties)
  const fonts = firstElement(run, 'rFonts')
  const font = wordAttribute(fonts, 'eastAsia')
    ?? wordAttribute(fonts, 'ascii')
    ?? wordAttribute(fonts, 'hAnsi')
    ?? themeFont(
      wordAttribute(fonts, 'eastAsiaTheme')
        ?? wordAttribute(fonts, 'asciiTheme')
        ?? wordAttribute(fonts, 'hAnsiTheme'),
      fontTheme,
    )
    ?? undefined
  const halfPoints = Number(wordAttribute(firstElement(run, 'sz')))
  const size = Number.isFinite(halfPoints) && halfPoints > 0
    ? Math.round((halfPoints / 2) * (96 / 72))
    : undefined
  const spacing = firstElement(paragraph, 'spacing')
  const line = Number(wordAttribute(spacing, 'line'))
  const lineRule = wordAttribute(spacing, 'lineRule')?.toLowerCase()
  const spacingLineHeight = Number.isFinite(line) && line > 0
    ? lineRule === 'auto' || !lineRule
      ? (size ?? 16) * (line / 240)
      : twipsToPixels(line)
    : undefined
  const gridType = page?.documentGridType?.toLowerCase()
  const gridLinePitchTwips = page?.documentGridLinePitchTwips ?? 0
  const gridApplies = Boolean(
    gridLinePitchTwips > 0
      && (!gridType || gridType === 'lines' || gridType === 'linesandchars')
      && wordToggle(paragraph, 'snapToGrid') !== false,
  )
  const gridLineHeight = gridApplies
    ? twipsToPixels(gridLinePitchTwips)
    : undefined
  const targetLineHeight = spacingLineHeight == null
    ? gridLineHeight
    : gridLineHeight == null
      ? spacingLineHeight
      : Math.max(spacingLineHeight, gridLineHeight)
  // canvas-editor applies its basic 8 px row margin both above and below a
  // row. Word's line height is the total row height, so divide the difference
  // by 16 rather than by 8.
  const rowMargin = targetLineHeight == null
    ? undefined
    : Math.min(5, Math.max(0, (targetLineHeight - (size ?? 16)) / 16))
  const alignment = wordAttribute(firstElement(paragraph, 'jc'))
  const rowFlex = alignment === 'center'
    ? RowFlex.CENTER
    : alignment === 'right' || alignment === 'end'
      ? RowFlex.RIGHT
      : alignment === 'both' || alignment === 'distribute'
        ? RowFlex.JUSTIFY
        : alignment === 'left' || alignment === 'start'
          ? RowFlex.LEFT
          : undefined
  return {
    font,
    size,
    bold: wordToggle(run, 'b'),
    italic: wordToggle(run, 'i'),
    underline: wordToggle(run, 'u'),
    strikeout: wordToggle(run, 'strike'),
    color: wordColor(wordAttribute(firstElement(run, 'color'))),
    highlight: wordHighlight(wordAttribute(firstElement(run, 'highlight'))),
    rowFlex,
    rowMargin,
  }
}

function mergeElementStyle(style: Partial<IElement>, element: IElement): IElement {
  const result = { ...style } as IElement
  for (const [key, value] of Object.entries(element)) {
    if (value !== undefined) Reflect.set(result, key, value)
  }
  return result
}

function twipsToPixels(value: number) {
  return value * (96 / 1440)
}

function emuToPixels(value: number) {
  return value / 9525
}

export function createPaperCanvasOptions(
  template?: TemplateLayoutPreview | null,
  pageSetup?: PaperPageSetup | null,
): IEditorOption {
  const overrideWidth = pageSetup ? Math.round(pageSetup.widthMm * (96 / 25.4)) : null
  const overrideHeight = pageSetup ? Math.round(pageSetup.heightMm * (96 / 25.4)) : null
  if (!template) {
    if (!overrideWidth || !overrideHeight) return { ...DEFAULT_CANVAS_EDITOR_OPTIONS }
    const isLandscape = overrideWidth > overrideHeight
    return {
      ...DEFAULT_CANVAS_EDITOR_OPTIONS,
      width: Math.min(overrideWidth, overrideHeight),
      height: Math.max(overrideWidth, overrideHeight),
      paperDirection: isLandscape ? PaperDirection.HORIZONTAL : PaperDirection.VERTICAL,
    }
  }
  const templateWidth = Math.round(twipsToPixels(template.page.widthTwips))
  const templateHeight = Math.round(twipsToPixels(template.page.heightTwips))
  const sourceWidth = overrideWidth ?? templateWidth
  const sourceHeight = overrideHeight ?? templateHeight
  const validPageSize = Number.isFinite(sourceWidth)
    && Number.isFinite(sourceHeight)
    && sourceWidth >= 300
    && sourceWidth <= 3000
    && sourceHeight >= 300
    && sourceHeight <= 3000
  const resolvedWidth = validPageSize
    ? sourceWidth
    : Number(DEFAULT_CANVAS_EDITOR_OPTIONS.width)
  const resolvedHeight = validPageSize
    ? sourceHeight
    : Number(DEFAULT_CANVAS_EDITOR_OPTIONS.height)
  const isLandscape = resolvedWidth > resolvedHeight
  // canvas-editor stores the unrotated portrait dimensions and swaps them
  // internally when paperDirection is horizontal.
  const safeWidth = Math.min(resolvedWidth, resolvedHeight)
  const safeHeight = Math.max(resolvedWidth, resolvedHeight)
  const sourceMargins = [
    template.page.marginTopTwips,
    template.page.marginRightTwips,
    template.page.marginBottomTwips,
    template.page.marginLeftTwips,
  ].map((value, index) => {
    const pixels = Math.max(0, Math.round(twipsToPixels(value)))
    const dimension = index % 2 === 0 ? resolvedHeight : resolvedWidth
    return Math.min(pixels, Math.floor(dimension * 0.4))
  }) as [number, number, number, number]
  // For horizontal paper canvas-editor rotates [top,right,bottom,left] to
  // [right,bottom,left,top], so store the inverse rotation here.
  const margins = isLandscape
    ? [
        sourceMargins[3],
        sourceMargins[0],
        sourceMargins[1],
        sourceMargins[2],
      ] as [number, number, number, number]
    : sourceMargins
  const baseStyle = templateStyle(
    template.styleProfile?.roles.question
      ?? template.blocks.find((block) => block.style)?.style,
    template.fontTheme,
    template.page,
  )
  const footerBottom = Math.max(0, Math.round(twipsToPixels(template.page.footerTwips)))
  return {
    ...DEFAULT_CANVAS_EDITOR_OPTIONS,
    width: safeWidth,
    height: safeHeight,
    margins,
    paperDirection: isLandscape ? PaperDirection.HORIZONTAL : PaperDirection.VERTICAL,
    column: template.page.columnCount > 1
      ? {
          count: Math.min(Math.max(Math.round(template.page.columnCount), 1), 8),
          gap: Math.max(0, Math.round(twipsToPixels(template.page.columnGapTwips))),
          separator: template.page.columnSeparator,
        }
      : undefined,
    header: {
      top: Math.max(0, Math.round(twipsToPixels(template.page.headerTwips))),
      editable: true,
    },
    footer: {
      bottom: footerBottom,
      editable: true,
    },
    pageNumber: template.pageNumberFormat
      ? {
          disabled: false,
          format: template.pageNumberFormat,
          rowFlex: RowFlex.CENTER,
          font: baseStyle.font ?? DEFAULT_CANVAS_EDITOR_OPTIONS.defaultFont,
          size: Math.max(12, Math.round((baseStyle.size ?? 16) * 0.8)),
          bottom: Math.max(12, footerBottom),
        }
      : { disabled: true },
    defaultFont: baseStyle.font ?? DEFAULT_CANVAS_EDITOR_OPTIONS.defaultFont,
    defaultSize: baseStyle.size ?? DEFAULT_CANVAS_EDITOR_OPTIONS.defaultSize,
    defaultRowMargin: baseStyle.rowMargin ?? DEFAULT_CANVAS_EDITOR_OPTIONS.defaultRowMargin,
  }
}

function visibleFooterElement(element: IElement): boolean {
  if (element.hide) return false
  if (element.type && ['image', 'table', 'latex', 'separator', 'pageBreak'].includes(element.type)) {
    return true
  }
  return /[^\s\u200b]/u.test(element.value ?? '') || Boolean(element.valueList?.some(visibleFooterElement))
}

export function withCanvasFooterSpacing(
  options: IEditorOption,
  elements: IEditorData['footer'],
): IEditorOption {
  const { footer, pageNumber } = options
  if (!footer || footer.disabled || pageNumber?.disabled || !pageNumber?.size
    || pageNumber.bottom == null) return options

  // 页脚从底边向上排，页码独立绘制。空页脚仍有一行占位，避免额外挤占正文。
  const bottom = elements?.some(visibleFooterElement)
    ? pageNumber.bottom + pageNumber.size + 4
    : Math.min(footer.bottom ?? pageNumber.bottom, pageNumber.bottom)
  if (footer.bottom === bottom) return options
  return { ...options, footer: { ...footer, bottom } }
}

/** 将 Tiptap underline 标记的 lineStyle 属性映射为 canvas-editor 的 TextDecorationStyle */
function resolveUnderlineDecorationStyle(rawLineStyle: unknown): TextDecorationStyle | undefined {
  if (typeof rawLineStyle !== 'string' || !rawLineStyle.trim()) return undefined
  const normalized = rawLineStyle.trim().toLowerCase().replace(/-heavy$/u, '')
  switch (normalized) {
    case 'double':
      return TextDecorationStyle.DOUBLE
    case 'wavy':
      return TextDecorationStyle.WAVY
    case 'dashed':
      return TextDecorationStyle.DASHED
    case 'dotted':
      return TextDecorationStyle.DOTTED
    default:
      return undefined
  }
}

function marksToStyle(marks: unknown): Partial<IElement> {
  if (!Array.isArray(marks)) return {}
  const types = new Set<string>()
  let underlineDecorationStyle: TextDecorationStyle | undefined
  for (const mark of marks) {
    if (!mark || typeof mark !== 'object') continue
    const markType = Reflect.get(mark, 'type')
    if (typeof markType !== 'string') continue
    types.add(markType)
    if (markType === 'underline') {
      const attrs = Reflect.get(mark, 'attrs')
      const rawLineStyle = attrs && typeof attrs === 'object'
        ? Reflect.get(attrs, 'lineStyle')
        : undefined
      underlineDecorationStyle = resolveUnderlineDecorationStyle(rawLineStyle)
    }
  }
  return {
    bold: types.has('bold') || undefined,
    italic: types.has('italic') || undefined,
    underline: types.has('underline') || undefined,
    textDecoration: types.has('underline') && underlineDecorationStyle
      ? { style: underlineDecorationStyle }
      : undefined,
    strikeout: types.has('strike') || undefined,
    type: types.has('superscript')
      ? ElementType.SUPERSCRIPT
      : types.has('subscript')
        ? ElementType.SUBSCRIPT
        : undefined,
  }
}

function plainTextElement(value: string, style: Partial<IElement> = {}): IElement[] {
  return value ? [{ value, ...style }] : []
}

interface FormulaContext {
  paperItemId: string
  contentSlot: QuestionContentSlot
  optionId?: string
}

interface FormulaTraversalState {
  context?: FormulaContext
  ordinal: number
}

interface FormulaToken {
  latex: string
  reference?: PaperCanvasFormulaReference
}

/** canvas-editor 0.9.137 recognizes the long inequality aliases only. */
export function normalizeCanvasLatex(value: string) {
  return value
    .replace(/\\le(?![A-Za-z])/g, '\\leq')
    .replace(/\\ge(?![A-Za-z])/g, '\\geq')
}

export function isPaperCanvasFormulaReference(value: unknown): value is PaperCanvasFormulaReference {
  if (!value || typeof value !== 'object') return false
  return Reflect.get(value, 'kind') === 'paper-formula'
    && typeof Reflect.get(value, 'paperItemId') === 'string'
    && ['stem', 'option', 'answer', 'explanation'].includes(String(Reflect.get(value, 'contentSlot')))
    && Number.isInteger(Reflect.get(value, 'ordinal'))
}

function createFormulaReference(
  state: FormulaTraversalState,
  latex: string,
  nodeId?: string | null,
): PaperCanvasFormulaReference | undefined {
  const ordinal = state.ordinal
  state.ordinal += 1
  if (!state.context) return undefined
  return {
    kind: 'paper-formula',
    ...state.context,
    nodeId: nodeId?.trim() || undefined,
    ordinal,
    sourceLatex: latex,
  }
}

function paperFormulaElement(latex: string, reference?: PaperCanvasFormulaReference): IElement {
  const value = normalizeCanvasLatex(latex)
  return {
    type: ElementType.LATEX,
    value,
    id: reference
      ? `paper-formula-${hashString([
          reference.paperItemId,
          reference.contentSlot,
          reference.optionId ?? '',
          reference.nodeId ?? reference.ordinal,
        ].join('|'))}`
      : undefined,
    externalId: reference ? `paper-formula:${reference.paperItemId}:${reference.contentSlot}:${reference.ordinal}` : undefined,
    extension: reference,
    imgPreviewDisabled: true,
    imgToolDisabled: true,
  }
}

const LEGACY_MATH_TOKEN_PREFIX = '\uE000zhitiku-math-'
const LEGACY_MATH_TOKEN_SUFFIX = '\uE001'
const LEGACY_MATH_TOKEN_PATTERN = /\uE000zhitiku-math-(\d+)\uE001/g
const INLINE_MATH_PATTERN = /\\\(([\s\S]*?)\\\)/g
const LEGACY_HTML_INNER_WIDTH = (
  (DEFAULT_CANVAS_EDITOR_OPTIONS.width ?? 794)
  - (DEFAULT_CANVAS_EDITOR_OPTIONS.margins?.[1] ?? 72)
  - (DEFAULT_CANVAS_EDITOR_OPTIONS.margins?.[3] ?? 72)
)

function splitLegacyMathTokens(element: IElement, formulas: readonly FormulaToken[]): IElement[] {
  const value = element.value
  if (!value.includes(LEGACY_MATH_TOKEN_PREFIX)) return [element]

  const result: IElement[] = []
  let offset = 0
  LEGACY_MATH_TOKEN_PATTERN.lastIndex = 0
  for (
    let match = LEGACY_MATH_TOKEN_PATTERN.exec(value);
    match;
    match = LEGACY_MATH_TOKEN_PATTERN.exec(value)
  ) {
    if (match.index > offset) {
      result.push({ ...element, value: value.slice(offset, match.index) })
    }
    const formula = formulas[Number(match[1])]
    if (formula?.latex) result.push({ ...element, ...paperFormulaElement(formula.latex, formula.reference) })
    offset = match.index + match[0].length
  }
  if (offset < value.length) result.push({ ...element, value: value.slice(offset) })
  return result
}

function restoreLegacyMathElements(elements: readonly IElement[], formulas: readonly FormulaToken[]): IElement[] {
  return elements.flatMap((source) => {
    const element = { ...source }
    if (Array.isArray(element.valueList)) {
      element.valueList = restoreLegacyMathElements(element.valueList, formulas)
    }
    if (Array.isArray(element.trList)) {
      element.trList = element.trList.map((row) => ({
        ...row,
        tdList: row.tdList.map((cell) => ({
          ...cell,
          value: restoreLegacyMathElements(cell.value ?? [], formulas),
        })),
      }))
    }
    if (element.control && Array.isArray(element.control.value)) {
      element.control = {
        ...element.control,
        value: restoreLegacyMathElements(element.control.value, formulas),
      }
    }
    return splitLegacyMathTokens(element, formulas)
  })
}

function positiveNumber(value: string | null | undefined) {
  const parsed = Number.parseFloat(value ?? '')
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null
}

function prepareHtmlImage(
  document: Document,
  image: HTMLImageElement,
  imageSources?: PaperCanvasImageSources,
  managedResourceIds?: Map<string, string>,
) {
  const rawResourceId = image.dataset.resourceId?.trim() ?? ''
  const resourceId = normalizeManagedResourceId(rawResourceId)
  const source = resourceId
    ? (imageSources?.get(resourceId) ?? (rawResourceId ? imageSources?.get(rawResourceId) : undefined))
    : undefined
  if (source?.src) image.src = source.src

  if (!image.src) {
    image.replaceWith(document.createTextNode('[图片暂时无法读取]'))
    return
  }

  if (resourceId && managedResourceIds) {
    managedResourceIds.set(image.src, resourceId)
  }

  const intrinsicWidth = source?.widthPx && source.widthPx > 0 ? source.widthPx : null
  const intrinsicHeight = source?.heightPx && source.heightPx > 0 ? source.heightPx : null
  let width = positiveNumber(image.getAttribute('width')) ?? intrinsicWidth ?? 240
  let height = positiveNumber(image.getAttribute('height'))
    ?? (intrinsicWidth && intrinsicHeight ? width * intrinsicHeight / intrinsicWidth : 160)
  if (width > LEGACY_HTML_INNER_WIDTH) {
    const scale = LEGACY_HTML_INNER_WIDTH / width
    width = LEGACY_HTML_INNER_WIDTH
    height *= scale
  }
  image.width = Math.max(1, Math.round(width))
  image.height = Math.max(1, Math.round(height))
}

function attachManagedImageExtensions(
  elements: readonly IElement[],
  managedResourceIds: ReadonlyMap<string, string>,
): IElement[] {
  if (!managedResourceIds.size) return [...elements]
  const visit = (list: readonly IElement[]): IElement[] => list.map((source) => {
    const element: IElement = { ...source }
    if (element.type === ElementType.IMAGE && element.value) {
      const resourceId = managedResourceIds.get(element.value)
      if (resourceId) {
        element.extension = {
          ...(element.extension && typeof element.extension === 'object' ? element.extension as Record<string, unknown> : {}),
          kind: 'managed-image',
          resourceId,
        }
      }
    }
    if (Array.isArray(element.valueList)) {
      element.valueList = visit(element.valueList)
    }
    if (Array.isArray(element.trList)) {
      element.trList = element.trList.map((row) => ({
        ...row,
        tdList: row.tdList.map((cell) => ({
          ...cell,
          value: visit(cell.value ?? []),
        })),
      }))
    }
    if (element.control && Array.isArray(element.control.value)) {
      element.control = {
        ...element.control,
        value: visit(element.control.value),
      }
    }
    return element
  })
  return visit(elements)
}

const SENTINEL_INHERITED_COLOR = 'rgb(1, 2, 3)'
const NORMALIZED_SENTINEL_COLOR = 'rgb(1,2,3)'
const DANGEROUS_HTML_TAG_SELECTOR = 'script, style, svg, math, canvas, video, audio, picture, source, track, template, iframe, frame, frameset, object, embed, applet, link, meta, base, form, noscript, noembed, noframes, portal, marquee, title, head, textarea, select, option, button, input, xmp, plaintext'
const DANGEROUS_HTML_ATTRS = new Set([
  'srcdoc',
  'formaction',
  'srcset',
  'background',
  'poster',
  'ping',
  'action',
  'xlink:href',
])
// 剪贴板粘贴仅放行可随 Word 导出（或经离屏画布转为 PNG）的本地 Blob 与指定 data:image/*，阻断外链图
const SAFE_CLIPBOARD_IMAGE_URL = /^(?:blob:|data:image\/(?:png|jpeg|jpg|gif|webp|bmp);base64,)/iu
const CLIPBOARD_EXTERNAL_IMAGE_URL = /^https?:\/\//iu
const CLIPBOARD_UNSUPPORTED_DATA_IMAGE_URL = /^data:image\/(?!svg\+xml\b)/iu
const SAFE_LEGACY_IMAGE_URL = /^(?:https?:\/\/|blob:|asset:\/\/|tauri:\/\/|data:image\/(?:png|jpeg|jpg|gif|webp|bmp);base64,)/iu
const SAFE_CLIPBOARD_LINK_URL = /^(?:https?:\/\/|mailto:|#)/iu
// 暗色主题表面与富文本编辑器背景色 RGB 键集合，粘贴到白纸时强制剥离
const DARK_THEME_SURFACE_RGB_KEYS = new Set([
  '15,19,27',   // #0f131b --tk-bg-canvas
  '19,24,34',   // #131822 --tk-bg-rail
  '19,26,39',   // #131a27 --tk-editor-bg
  '21,27,38',   // #151b26 --tk-bg-sidebar
  '22,28,40',   // #161c28 --el-disabled-bg-color
  '26,33,48',   // #1a2130 --tk-bg-surface
  '29,38,56',   // #1d2638 --el-bg-color-overlay
  '32,41,58',   // #20293a --tk-bg-subtle
  '37,48,68',   // #253044 --tk-bg-hover
])

interface RgbaColor {
  r: number
  g: number
  b: number
  a: number
}

function normalizeCssColor(color: string | null | undefined): string {
  return (color ?? '').trim().toLowerCase().replace(/\s+/g, '')
}

function parseRgbChannel(raw: string): number | null {
  const trimmed = raw.trim()
  if (trimmed.endsWith('%')) {
    const percent = Number.parseFloat(trimmed.slice(0, -1))
    if (!Number.isFinite(percent)) return null
    return Math.max(0, Math.min(255, Math.round((percent / 100) * 255)))
  }
  const value = Number.parseFloat(trimmed)
  if (!Number.isFinite(value)) return null
  return Math.max(0, Math.min(255, Math.round(value)))
}

function parseAlphaChannel(raw: string | undefined): number | null {
  if (raw === undefined) return 1
  const trimmed = raw.trim()
  if (!trimmed) return 1
  if (trimmed.endsWith('%')) {
    const percent = Number.parseFloat(trimmed.slice(0, -1))
    if (!Number.isFinite(percent)) return null
    return Math.max(0, Math.min(1, percent / 100))
  }
  const value = Number.parseFloat(trimmed)
  if (!Number.isFinite(value)) return null
  return Math.max(0, Math.min(1, value))
}

function parseHexOrRgbColor(raw: string): RgbaColor | null {
  const value = raw.trim().toLowerCase()
  if (!value) return null
  if (value === 'transparent') return { r: 0, g: 0, b: 0, a: 0 }

  if (value.startsWith('#')) {
    const hex = value.slice(1)
    if (/^[0-9a-f]{3}$/i.test(hex)) {
      return {
        r: Number.parseInt(hex[0]! + hex[0]!, 16),
        g: Number.parseInt(hex[1]! + hex[1]!, 16),
        b: Number.parseInt(hex[2]! + hex[2]!, 16),
        a: 1,
      }
    }
    if (/^[0-9a-f]{4}$/i.test(hex)) {
      return {
        r: Number.parseInt(hex[0]! + hex[0]!, 16),
        g: Number.parseInt(hex[1]! + hex[1]!, 16),
        b: Number.parseInt(hex[2]! + hex[2]!, 16),
        a: Number.parseInt(hex[3]! + hex[3]!, 16) / 255,
      }
    }
    if (/^[0-9a-f]{6}$/i.test(hex)) {
      return {
        r: Number.parseInt(hex.slice(0, 2), 16),
        g: Number.parseInt(hex.slice(2, 4), 16),
        b: Number.parseInt(hex.slice(4, 6), 16),
        a: 1,
      }
    }
    if (/^[0-9a-f]{8}$/i.test(hex)) {
      return {
        r: Number.parseInt(hex.slice(0, 2), 16),
        g: Number.parseInt(hex.slice(2, 4), 16),
        b: Number.parseInt(hex.slice(4, 6), 16),
        a: Number.parseInt(hex.slice(6, 8), 16) / 255,
      }
    }
    return null
  }

  const rgbMatch = /^rgba?\(\s*([^)]+)\s*\)$/i.exec(value)
  if (!rgbMatch) return null
  const body = rgbMatch[1]!.trim()
  let channels: string[]
  let alphaPart: string | undefined
  if (body.includes(',')) {
    const parts = body.split(',').map((part) => part.trim())
    if (parts.length !== 3 && parts.length !== 4) return null
    channels = parts.slice(0, 3)
    alphaPart = parts[3]
  } else {
    const [rgbSide, alphaSide] = body.split('/')
    channels = (rgbSide ?? '').trim().split(/\s+/).filter(Boolean)
    if (channels.length !== 3) return null
    alphaPart = alphaSide?.trim()
  }
  const r = parseRgbChannel(channels[0]!)
  const g = parseRgbChannel(channels[1]!)
  const b = parseRgbChannel(channels[2]!)
  const a = parseAlphaChannel(alphaPart)
  if (r === null || g === null || b === null || a === null) return null
  return { r, g, b, a }
}

function parseCssColorToRgba(color: string | null | undefined): RgbaColor | null {
  if (!color) return null
  const direct = parseHexOrRgbColor(color)
  if (direct) return direct
  if (typeof window === 'undefined' || typeof document === 'undefined' || !document.body) {
    return null
  }
  const probe = document.createElement('span')
  probe.style.display = 'none'
  probe.style.color = color
  if (!probe.style.color) return null
  document.body.appendChild(probe)
  try {
    return parseHexOrRgbColor(window.getComputedStyle(probe).color)
  } finally {
    probe.remove()
  }
}

function srgbChannelToLinear(channel: number): number {
  const c = channel / 255
  return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
}

function relativeLuminance(r: number, g: number, b: number): number {
  return (
    0.2126 * srgbChannelToLinear(r)
    + 0.7152 * srgbChannelToLinear(g)
    + 0.0722 * srgbChannelToLinear(b)
  )
}

function contrastRatio(lum1: number, lum2: number): number {
  const lighter = Math.max(lum1, lum2)
  const darker = Math.min(lum1, lum2)
  return (lighter + 0.05) / (darker + 0.05)
}

function blendColorOver(fg: RgbaColor, bg: { r: number; g: number; b: number }): { r: number; g: number; b: number } {
  const alpha = Math.max(0, Math.min(1, fg.a))
  return {
    r: Math.round(fg.r * alpha + bg.r * (1 - alpha)),
    g: Math.round(fg.g * alpha + bg.g * (1 - alpha)),
    b: Math.round(fg.b * alpha + bg.b * (1 - alpha)),
  }
}

function isDarkThemeSurfaceColor(rgba: RgbaColor): boolean {
  if (rgba.a <= 0.01) return false
  return DARK_THEME_SURFACE_RGB_KEYS.has(`${rgba.r},${rgba.g},${rgba.b}`)
}

function stripCssColorKeywords(root: ParentNode) {
  if (!(root instanceof Element || root instanceof Document || root instanceof DocumentFragment)) {
    return
  }
  root.querySelectorAll<HTMLElement>('[style]').forEach((node) => {
    const cssomColor = node.style.getPropertyValue('color').trim()
    if (cssomColor && isCssColorKeyword(cssomColor)) {
      node.style.removeProperty('color')
    }
    const rawStyle = node.getAttribute('style')
    if (rawStyle && /color\s*:/i.test(rawStyle)) {
      const declarations = splitCssDeclarations(rawStyle)
      if (!declarations) return
      let changed = false
      const kept = declarations.filter((declaration) => {
        const colon = declaration.indexOf(':')
        if (colon <= 0) return true
        const prop = declaration.slice(0, colon).trim().toLowerCase()
        if (prop !== 'color') return true
        const val = declaration.slice(colon + 1).trim()
        if (isCssColorKeyword(val)) {
          changed = true
          return false
        }
        return true
      })
      if (changed) {
        if (kept.length) node.setAttribute('style', kept.join('; '))
        else node.removeAttribute('style')
      }
    }
  })
  root.querySelectorAll<HTMLElement>('font[color]').forEach((node) => {
    const attrColor = node.getAttribute('color')?.trim() ?? ''
    if (!attrColor || isCssColorKeyword(attrColor)) {
      node.removeAttribute('color')
    }
  })
}

function normalizeClipboardUrl(raw: string): string {
  return raw.replace(/[\u0000-\u0020\u007f]+/gu, '')
}

function isSafeClipboardImageUrl(raw: string): boolean {
  const value = normalizeClipboardUrl(raw)
  if (!value) return false
  return SAFE_CLIPBOARD_IMAGE_URL.test(value)
}

function isSafeLegacyImageUrl(raw: string): boolean {
  const value = normalizeClipboardUrl(raw)
  if (!value) return false
  return SAFE_LEGACY_IMAGE_URL.test(value)
}

function isSafeClipboardLinkUrl(raw: string): boolean {
  const value = normalizeClipboardUrl(raw)
  if (!value) return false
  if (value.startsWith('//') || value.startsWith('\\') || value.startsWith('/\\')) return false
  return SAFE_CLIPBOARD_LINK_URL.test(value)
}

interface ClipboardHtmlSanitizeStats {
  skippedImageCount: number
}

/** 净化 HTML DOM 树，移除高危标签、事件属性、危险协议与危险 CSS；legacy 模式保留待 prepareHtmlImage 解析的受管图片节点 */
function sanitizeHtmlDom(
  root: HTMLElement,
  mode: 'clipboard' | 'legacy',
  stats?: ClipboardHtmlSanitizeStats,
) {
  root.querySelectorAll(DANGEROUS_HTML_TAG_SELECTOR).forEach((node) => node.remove())
  const elements = Array.from(root.querySelectorAll('*'))
  for (const el of elements) {
    if (!el.isConnected && !root.contains(el)) continue
    const tag = el.tagName.toLowerCase()
    for (const attr of Array.from(el.attributes)) {
      const name = attr.name.toLowerCase()
      if (name.startsWith('on') || DANGEROUS_HTML_ATTRS.has(name)) {
        el.removeAttribute(attr.name)
        continue
      }
      if (name === 'href') {
        if (!isSafeClipboardLinkUrl(attr.value)) {
          el.removeAttribute(attr.name)
        }
        continue
      }
      if (name === 'src') {
        const safeImage = mode === 'legacy'
          ? isSafeLegacyImageUrl(attr.value)
          : isSafeClipboardImageUrl(attr.value)
        if (tag !== 'img' || !safeImage) {
          if (mode === 'clipboard' && tag === 'img' && stats) {
            const normalized = normalizeClipboardUrl(attr.value)
            if (
              CLIPBOARD_EXTERNAL_IMAGE_URL.test(normalized)
              || CLIPBOARD_UNSUPPORTED_DATA_IMAGE_URL.test(normalized)
            ) {
              stats.skippedImageCount += 1
            }
          }
          el.removeAttribute(attr.name)
        }
        continue
      }
      if (name === 'style') {
        const cleanStyle = sanitizeClipboardStyleAttribute(attr.value)
        if (cleanStyle) el.setAttribute('style', cleanStyle)
        else el.removeAttribute('style')
      }
    }
    if (mode === 'clipboard' && tag === 'img' && !el.getAttribute('src')) {
      el.remove()
      continue
    }
    if (tag === 'a' && !el.getAttribute('href')) {
      el.replaceWith(...Array.from(el.childNodes))
    }
  }
  // clipboard 与 legacy 统一清理不含任何 td/th 单元格的空壳表：
  // 若表内存在非空 <caption>（含可见文字、图片或非空公式），先包装进 <p> 插到表前保留内容，再移除空壳 <table>
  const ownerDoc = root.ownerDocument
  const hasVisibleCaptionContent = (caption: Element): boolean => (
    Boolean((caption.textContent ?? '').trim())
    || Boolean(caption.querySelector('img'))
    || Array.from(caption.querySelectorAll('[data-latex]')).some(
      (node) => Boolean(node.getAttribute('data-latex')?.trim()),
    )
  )
  for (const table of Array.from(root.querySelectorAll('table')).reverse()) {
    if (table.querySelector('td, th')) continue
    for (const caption of Array.from(table.querySelectorAll('caption'))) {
      if (!hasVisibleCaptionContent(caption)) continue
      const paragraph = ownerDoc.createElement('p')
      const captionStyle = caption.getAttribute('style')
      if (captionStyle) paragraph.setAttribute('style', captionStyle)
      while (caption.firstChild) {
        paragraph.appendChild(caption.firstChild)
      }
      table.parentNode?.insertBefore(paragraph, table)
    }
    table.remove()
  }
}

/** 净化剪贴板 HTML DOM 树，移除高危标签、事件属性、外链图与危险协议，防止活体 Shadow DOM XSS 与 BLOCK 注入 */
function sanitizeClipboardHtmlDom(root: HTMLElement, stats?: ClipboardHtmlSanitizeStats) {
  sanitizeHtmlDom(root, 'clipboard', stats)
}

/** 查找节点自身或 root 内部最近祖先显式声明的 color（绝不向上越界到 document.body） */
function findNearestExplicitColor(el: HTMLElement, root: HTMLElement): string | null {
  let current: HTMLElement | null = el
  while (current && current !== root) {
    const inlineColor = current.style.getPropertyValue('color').trim()
    if (inlineColor && !isCssColorKeyword(inlineColor)) {
      return inlineColor
    }
    if (current.tagName === 'FONT') {
      const attrColor = current.getAttribute('color')?.trim()
      if (attrColor && !isCssColorKeyword(attrColor)) {
        return attrColor
      }
    }
    current = current.parentElement
  }
  return null
}

/**
 * 为待送入 canvas-editor getElementListByHTML 的净化 HTML 挂载哨兵基准色容器，
 * 同时覆盖 td/th/li/h1-h6 等会触发递归重建 Shadow DOM 的块级子容器，彻底阻断暗色 document.body 字色继承。
 */
function applySentinelBaseColorToHtmlRoot(doc: Document, root: HTMLElement): string {
  // h1-h6 会由 canvas-editor 通过 outerHTML 转为 div 递归解析，未显式设色时直接补挂显式继承色或哨兵色
  root.querySelectorAll<HTMLElement>('h1, h2, h3, h4, h5, h6').forEach((heading) => {
    const ownColor = heading.style.getPropertyValue('color').trim()
    if (ownColor && !isCssColorKeyword(ownColor)) return
    const inherited = findNearestExplicitColor(heading, root)
    heading.style.color = inherited ?? SENTINEL_INHERITED_COLOR
  })

  // td/th/li 会由 canvas-editor 通过 innerHTML 递归重建 Shadow DOM，必须将内部子节点包裹于基准色容器
  const recursiveContainers = Array.from(root.querySelectorAll<HTMLElement>('td, th, li')).reverse()
  for (const container of recursiveContainers) {
    if (!container.childNodes.length) continue
    const inherited = findNearestExplicitColor(container, root)
    const wrapper = doc.createElement('div')
    wrapper.style.color = inherited ?? SENTINEL_INHERITED_COLOR
    wrapper.style.backgroundColor = 'transparent'
    while (container.firstChild) {
      wrapper.appendChild(container.firstChild)
    }
    container.appendChild(wrapper)
  }

  return `<div style="color: ${SENTINEL_INHERITED_COLOR}; background-color: transparent;">${root.innerHTML}</div>`
}

/** 探测当前文档挂入 body / Shadow DOM 后未显式设色节点会继承到的默认计算字色 */
function probeInheritedHtmlColors(): Set<string> {
  const colors = new Set<string>()
  if (typeof window === 'undefined' || typeof document === 'undefined' || !document.body) {
    return colors
  }
  const bodyColor = normalizeCssColor(window.getComputedStyle(document.body).color)
  if (bodyColor) colors.add(bodyColor)
  // 与 canvas-editor 内部 getElementListByHTML 保持一致的 Shadow DOM 探测方式，
  // 捕获未设色文本节点通过继承链拿到的默认字色。
  const host = document.createElement('div')
  document.body.appendChild(host)
  try {
    const shadow = typeof host.attachShadow === 'function'
      ? host.attachShadow({ mode: 'open' })
      : host
    const probe = document.createElement('div')
    shadow.appendChild(probe)
    const computed = normalizeCssColor(window.getComputedStyle(probe).color)
    if (computed) colors.add(computed)
  } finally {
    host.remove()
  }
  return colors
}

/** 收集源 HTML 中显式声明的非关键字颜色集合，用于区分显式彩色字与默认继承字色 */
function collectExplicitHtmlColors(root: ParentNode): { hasExplicitColor: boolean; colors: Set<string> } {
  const explicitValues: string[] = []
  let hasStyleElement = false
  if (root instanceof Element || root instanceof Document || root instanceof DocumentFragment) {
    hasStyleElement = Boolean(root.querySelector('style'))
    root.querySelectorAll<HTMLElement>('[style], font[color]').forEach((node) => {
      const inlineColor = node.style.getPropertyValue('color').trim()
      if (inlineColor && !isCssColorKeyword(inlineColor)) {
        explicitValues.push(inlineColor)
      }
      if (node.tagName === 'FONT') {
        const attrColor = node.getAttribute('color')?.trim()
        if (attrColor && !isCssColorKeyword(attrColor)) {
          explicitValues.push(attrColor)
        }
      }
    })
  }
  const colors = new Set<string>()
  if (!explicitValues.length) {
    return { hasExplicitColor: hasStyleElement, colors }
  }
  if (typeof window === 'undefined' || typeof document === 'undefined' || !document.body) {
    explicitValues.forEach((value) => {
      const normalized = normalizeCssColor(value)
      if (normalized) colors.add(normalized)
    })
    return { hasExplicitColor: true, colors }
  }
  const probe = document.createElement('span')
  probe.style.display = 'none'
  document.body.appendChild(probe)
  try {
    for (const value of explicitValues) {
      const raw = normalizeCssColor(value)
      if (raw) colors.add(raw)
      probe.style.color = ''
      probe.style.color = value
      if (probe.style.color) {
        const computed = normalizeCssColor(window.getComputedStyle(probe).color)
        if (computed) colors.add(computed)
      }
    }
  } finally {
    probe.remove()
  }
  return { hasExplicitColor: true, colors }
}

export interface StripInheritedColorOptions {
  inheritedColors?: ReadonlySet<string>
  explicitColors?: ReadonlySet<string>
  hasExplicitColor?: boolean
  preserveExplicitMatchingInherited?: boolean
  sentinelColor?: string
  /** 剪贴板粘贴场景开启：同步剥离暗色主题表面深底高亮与白纸低对比浅灰/浅白字色 */
  sanitizeClipboardColors?: boolean
}

/** 递归清洗 canvas-editor 元素树中从 document.body 继承来的主题默认字色，剪贴板模式同步剥离暗色脏底与隐形浅字 */
export function stripInheritedCanvasElementColors(
  elements: readonly IElement[],
  options: StripInheritedColorOptions = {},
): IElement[] {
  const inheritedColors = options.inheritedColors ?? probeInheritedHtmlColors()
  const explicitColors = options.explicitColors
  const hasExplicitColor = options.hasExplicitColor ?? true
  const preserveExplicitMatchingInherited = options.preserveExplicitMatchingInherited ?? false
  const sentinelColor = normalizeCssColor(options.sentinelColor ?? NORMALIZED_SENTINEL_COLOR)
  const sanitizeClipboardColors = options.sanitizeClipboardColors ?? false

  const shouldStripInheritedTextColor = (color: string | undefined): boolean => {
    if (!color) return false
    const normalized = normalizeCssColor(color)
    if (!normalized) return true
    if (sentinelColor && normalized === sentinelColor) return true
    if (!hasExplicitColor) return true
    if (!inheritedColors.has(normalized)) return false
    if (preserveExplicitMatchingInherited && explicitColors?.has(normalized)) return false
    return true
  }

  const sanitizeClipboardColorsOnElement = (element: IElement) => {
    const white = { r: 255, g: 255, b: 255 }
    let keptBg: { r: number; g: number; b: number; lum: number } | null = null

    if (element.highlight) {
      const highlightRgba = parseCssColorToRgba(element.highlight)
      if (!highlightRgba || highlightRgba.a <= 0.01) {
        delete element.highlight
      } else if (isDarkThemeSurfaceColor(highlightRgba)) {
        // 暗色主题编辑器/卡片表面背景色一律剥离，避免把黑底贴到白纸上
        delete element.highlight
      } else {
        const blendedBg = blendColorOver(highlightRgba, white)
        const bgLum = relativeLuminance(blendedBg.r, blendedBg.g, blendedBg.b)
        if (bgLum < 0.25) {
          // 低亮度深色背景仅在配有显式高对比浅色字时保留，否则剥离防止黑底黑字块
          const textRgba = parseCssColorToRgba(element.color)
          const hasExplicitLightText = Boolean(
            textRgba
            && textRgba.a > 0.2
            && (() => {
              const blendedText = blendColorOver(textRgba, blendedBg)
              const textLum = relativeLuminance(blendedText.r, blendedText.g, blendedText.b)
              return textLum > 0.5 && contrastRatio(textLum, bgLum) >= 3.0
            })(),
          )
          if (!hasExplicitLightText) {
            delete element.highlight
          } else {
            keptBg = { ...blendedBg, lum: bgLum }
          }
        } else {
          keptBg = { ...blendedBg, lum: bgLum }
        }
      }
    }

    if (element.color && (!keptBg || keptBg.lum >= 0.25)) {
      const textRgba = parseCssColorToRgba(element.color)
      if (textRgba) {
        const bgRgb = keptBg ? { r: keptBg.r, g: keptBg.g, b: keptBg.b } : white
        const bgLum = keptBg ? keptBg.lum : 1
        const blendedText = blendColorOver(textRgba, bgRgb)
        const textLum = relativeLuminance(blendedText.r, blendedText.g, blendedText.b)
        // 在白纸或浅色底上对比度低于 3.0 的浅灰/浅白字色剥离，恢复纸面默认深色印刷字
        if (contrastRatio(textLum, bgLum) < 3.0) {
          delete element.color
        }
      }
    }
  }

  function visit(list: readonly IElement[]): IElement[] {
    return list.map((source) => {
      const element: IElement = { ...source }
      if (shouldStripInheritedTextColor(element.color)) {
        delete element.color
      }
      if (sanitizeClipboardColors) {
        sanitizeClipboardColorsOnElement(element)
      }
      if (Array.isArray(element.valueList)) {
        element.valueList = visit(element.valueList)
      }
      if (Array.isArray(element.trList)) {
        element.trList = element.trList.map((row) => ({
          ...row,
          tdList: row.tdList.map((cell) => {
            const nextCell = {
              ...cell,
              value: visit(cell.value ?? []),
            }
            if (sanitizeClipboardColors && nextCell.backgroundColor) {
              const bgRgba = parseCssColorToRgba(nextCell.backgroundColor)
              if (!bgRgba || bgRgba.a <= 0.01 || isDarkThemeSurfaceColor(bgRgba)) {
                delete nextCell.backgroundColor
              } else {
                const blended = blendColorOver(bgRgba, { r: 255, g: 255, b: 255 })
                if (relativeLuminance(blended.r, blended.g, blended.b) < 0.25) {
                  delete nextCell.backgroundColor
                }
              }
            }
            return nextCell
          }),
        }))
      }
      if (element.control && Array.isArray(element.control.value)) {
        element.control = {
          ...element.control,
          value: visit(element.control.value),
        }
      }
      return element
    })
  }

  return visit(elements)
}

export interface SanitizedCanvasHtmlResult {
  elements: IElement[]
  skippedImageCount: number
}

/** 将剪贴板等外部 HTML 净化后转换为 canvas-editor 元素列表，并返回被跳过的不可导出图片张数 */
export function htmlToSanitizedCanvasElementsWithReport(
  html: string,
  innerWidth = LEGACY_HTML_INNER_WIDTH,
): SanitizedCanvasHtmlResult {
  if (!html.trim() || typeof DOMParser === 'undefined') {
    return { elements: [], skippedImageCount: 0 }
  }
  const inheritedColors = probeInheritedHtmlColors()
  const parsed = parseHtmlFragmentIntoRoot(html)
  if (!parsed) return { elements: [], skippedImageCount: 0 }
  const { doc, root } = parsed

  const stats: ClipboardHtmlSanitizeStats = { skippedImageCount: 0 }
  sanitizeClipboardHtmlDom(root, stats)
  stripCssColorKeywords(root)
  if (!root.innerHTML.trim()) {
    return { elements: [], skippedImageCount: stats.skippedImageCount }
  }

  const wrappedHtml = applySentinelBaseColorToHtmlRoot(doc, root)
  const elements = getElementListByHTML(wrappedHtml, { innerWidth })
  return {
    elements: stripInheritedCanvasElementColors(elements, {
      sentinelColor: NORMALIZED_SENTINEL_COLOR,
      inheritedColors,
      hasExplicitColor: true,
      preserveExplicitMatchingInherited: false,
      sanitizeClipboardColors: true,
    }),
    skippedImageCount: stats.skippedImageCount,
  }
}

/** 将剪贴板等外部 HTML 净化后转换为 canvas-editor 元素列表，阻断 XSS、外链图、暗色继承色与暗色脏底/浅灰字 */
export function htmlToSanitizedCanvasElements(
  html: string,
  innerWidth = LEGACY_HTML_INNER_WIDTH,
): IElement[] {
  return htmlToSanitizedCanvasElementsWithReport(html, innerWidth).elements
}

function legacyHtmlElements(
  value: string,
  imageSources?: PaperCanvasImageSources,
  formulaContext?: FormulaContext,
): IElement[] {
  if (!value.trim() || typeof DOMParser === 'undefined') return []
  const parsed = parseHtmlFragmentIntoRoot(value)
  if (!parsed) return []
  const { doc: document, root } = parsed

  sanitizeHtmlDom(root, 'legacy')
  stripCssColorKeywords(root)
  if (!root.innerHTML.trim()) return []
  const inheritedColors = probeInheritedHtmlColors()
  const explicitColors = collectExplicitHtmlColors(root)
  const managedResourceIds = new Map<string, string>()
  root.querySelectorAll<HTMLImageElement>('img').forEach((image) => {
    prepareHtmlImage(document, image, imageSources, managedResourceIds)
  })
  root.querySelectorAll<HTMLTableElement>('table').forEach((table) => {
    const columns = Array.from(table.querySelectorAll<HTMLTableColElement>(':scope > colgroup > col'))
    const widths = columns.map((col) => tablePixelSize(col.getAttribute('width'))
      ?? (/px$/.test(col.style.width) ? tablePixelSize(Number.parseFloat(col.style.width)) : null))
    const width = tablePixelSize(table.dataset.tableWidth)
      ?? (/px$/.test(table.style.width) ? tablePixelSize(Number.parseFloat(table.style.width)) : null)
      ?? (widths.length && widths.every(Boolean) ? widths.reduce<number>((total, value) => total + (value ?? 0), 0) : null)
    if (!width || !columns.length) return
    // canvas-editor reads the width attribute, whereas Tiptap serializes col styles.
    const fitted = fitTableColumns(widths.map((value) => value ?? width / columns.length), Math.min(width, LEGACY_HTML_INNER_WIDTH))
    columns.forEach((col, index) => {
      col.setAttribute('width', String(fitted[index]))
      col.style.width = `${fitted[index]}px`
    })
  })
  root.querySelectorAll<HTMLTableRowElement>('table tr').forEach((row) => {
    const height = tablePixelSize(row.dataset.rowMinHeight)
    if (height) row.style.height = `${height}px`
    if (!positiveNumber(row.style.height)) row.style.height = '32px'
  })
  const formulas: FormulaToken[] = []
  const formulaState: FormulaTraversalState = { context: formulaContext, ordinal: 0 }
  root.querySelectorAll<HTMLElement>('.math-node[data-latex]').forEach((node) => {
    const latex = node.getAttribute('data-latex')?.trim() ?? ''
    if (!latex) {
      node.replaceWith(document.createTextNode(node.textContent ?? ''))
      return
    }
    const token = `${LEGACY_MATH_TOKEN_PREFIX}${formulas.length}${LEGACY_MATH_TOKEN_SUFFIX}`
    formulas.push({
      latex,
      reference: createFormulaReference(formulaState, latex, node.dataset.nodeId),
    })
    node.replaceWith(document.createTextNode(token))
  })

  const wrappedHtml = applySentinelBaseColorToHtmlRoot(document, root)
  const elements = getElementListByHTML(wrappedHtml, {
    innerWidth: LEGACY_HTML_INNER_WIDTH,
  })
  const sanitized = stripInheritedCanvasElementColors(elements, {
    sentinelColor: NORMALIZED_SENTINEL_COLOR,
    inheritedColors,
    explicitColors: explicitColors.colors,
    hasExplicitColor: explicitColors.hasExplicitColor,
    preserveExplicitMatchingInherited: true,
    sanitizeClipboardColors: false,
  })
  return attachManagedImageExtensions(
    restoreLegacyMathElements(sanitized, formulas),
    managedResourceIds,
  )
}

function plainTextMathElements(value: string, formulaContext?: FormulaContext): IElement[] {
  if (!value) return []
  const result: IElement[] = []
  const formulaState: FormulaTraversalState = { context: formulaContext, ordinal: 0 }
  let offset = 0
  INLINE_MATH_PATTERN.lastIndex = 0
  for (
    let match = INLINE_MATH_PATTERN.exec(value);
    match;
    match = INLINE_MATH_PATTERN.exec(value)
  ) {
    result.push(...plainTextElement(value.slice(offset, match.index)))
    const latex = match[1]?.trim() ?? ''
    if (latex) result.push(paperFormulaElement(
      latex,
      createFormulaReference(formulaState, latex),
    ))
    offset = match.index + match[0].length
  }
  result.push(...plainTextElement(value.slice(offset)))
  return result
}

const LIST_STYLE_KEYWORD_MAP: Record<string, string> = {
  disc: 'disc',
  '•': 'disc',
  circle: 'circle',
  '◦': 'circle',
  square: 'square',
  '▪': 'square',
  '■': 'square',
  none: 'none',
  decimal: '1',
  'decimal-leading-zero': '01',
  'upper-alpha': 'A',
  'upper-latin': 'A',
  'lower-alpha': 'a',
  'lower-latin': 'a',
  'upper-roman': 'I',
  'upper-roman-numeral': 'I',
  'lower-roman': 'i',
  'lower-roman-numeral': 'i',
}

function normalizeListMarkerToken(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed) return undefined
  if (['1', '01', 'A', 'a', 'I', 'i'].includes(trimmed)) return trimmed
  return LIST_STYLE_KEYWORD_MAP[trimmed.toLowerCase()]
}

function extractListMarkerFromStyleAttr(rawStyle: unknown): string | undefined {
  if (typeof rawStyle !== 'string' || !rawStyle.trim()) return undefined
  const declarations = splitCssDeclarations(rawStyle) ?? rawStyle.split(';')
  let resolved: string | undefined
  let resolvedImportant = false
  for (const declaration of declarations) {
    const match = /^\s*(list-style(?:-type)?)\s*:\s*([^!;]+?)\s*(!\s*important)?\s*$/iu.exec(declaration)
    if (!match) continue
    const isShorthand = match[1]!.toLowerCase() === 'list-style'
    const words = match[2]!.trim().toLowerCase().split(/[ \t\n\r\f]+/).filter(Boolean)
    const candidates = isShorthand
      ? words.filter((word) => word !== 'inside' && word !== 'outside')
      : words
    let token: string | undefined
    if (isShorthand && candidates.length === 0 && words.length > 0) {
      token = 'disc'
    } else if (candidates.length === 1) {
      token = LIST_STYLE_KEYWORD_MAP[candidates[0]!]
    } else if (isShorthand && candidates.length === 2 && (candidates[0] === 'none' || candidates[1] === 'none')) {
      const other = candidates[0] === 'none' ? candidates[1]! : candidates[0]!
      token = LIST_STYLE_KEYWORD_MAP[other]
    }
    if (token && (!resolvedImportant || Boolean(match[3]))) {
      resolved = token
      resolvedImportant = Boolean(match[3])
    }
  }
  return resolved
}

/** 提取 Tiptap 列表或列表项节点上的标记样式（兼容 style / listStyleType / bulletStyle / type） */
function resolveNodeListMarker(attrs: unknown): string | undefined {
  if (!attrs || typeof attrs !== 'object') return undefined
  const fromStyle = extractListMarkerFromStyleAttr(Reflect.get(attrs, 'style'))
  if (fromStyle) return fromStyle
  for (const key of ['listStyleType', 'bulletStyle', 'type'] as const) {
    const normalized = normalizeListMarkerToken(Reflect.get(attrs, key))
    if (normalized) return normalized
  }
  return undefined
}

function formatListMarkerPrefix(
  listType: 'bulletList' | 'orderedList',
  marker: string | undefined,
  ordinal: number,
): string {
  if (marker === 'none') return ''
  if (marker === 'disc') return '• '
  if (marker === 'circle') return '◦ '
  if (marker === 'square') return '▪ '
  if (marker && ['1', '01', 'A', 'a', 'I', 'i'].includes(marker)) {
    return `${orderedLabel(ordinal, marker)}. `
  }
  return listType === 'bulletList' ? '• ' : `${ordinal}. `
}

const MIN_LIST_ORDINAL = -2147483648
const MAX_LIST_ORDINAL = 2147483647

function ensureTrailingLineBreak(elements: IElement[]) {
  if (!elements.length || !elements[elements.length - 1]!.value.endsWith('\n')) {
    elements.push({ value: '\n' })
  }
}

/** 渲染单个 listItem 节点，在首段前置序号/项目符号，兼容多段落与嵌套列表且不产生双倍空行 */
function renderListItemElements(
  listItemNode: object,
  prefix: string,
  formulaState: FormulaTraversalState,
): IElement[] {
  const rawContent = Reflect.get(listItemNode, 'content')
  const itemChildren = Array.isArray(rawContent) ? rawContent : []
  const result: IElement[] = []
  let prefixInjected = !prefix

  for (const child of itemChildren) {
    if (result.length > 0 && !result[result.length - 1]!.value.endsWith('\n')) {
      result.push({ value: '\n' })
    }
    const childType = child && typeof child === 'object' ? Reflect.get(child, 'type') : undefined
    const childElements = documentElements(child, formulaState)
    if (!prefixInjected) {
      prefixInjected = true
      // 首个子节点为分隔线或直接嵌套的子列表时，将父级标记独立成行，防止与子列表前缀粘连在同一行
      if (childType === 'horizontalRule' || childType === 'bulletList' || childType === 'orderedList') {
        result.push({ value: `${prefix}\n` })
      } else {
        result.push({ value: prefix })
      }
    }
    result.push(...childElements)
  }

  if (!prefixInjected) {
    result.push({ value: prefix })
  }
  ensureTrailingLineBreak(result)
  return result
}

function documentElements(node: unknown, formulaState: FormulaTraversalState): IElement[] {
  if (!node || typeof node !== 'object') return []
  const type = Reflect.get(node, 'type')
  const attrs = Reflect.get(node, 'attrs')
  const content = Reflect.get(node, 'content')
  if (type === 'text') {
    return plainTextElement(String(Reflect.get(node, 'text') ?? ''), marksToStyle(Reflect.get(node, 'marks')))
  }
  if (type === 'hardBreak') return [{ value: '\n' }]
  if (type === 'horizontalRule') return [{ type: ElementType.SEPARATOR, value: '\n' }]
  if (type === 'mathNode') {
    const latex = attrs && typeof attrs === 'object' ? String(Reflect.get(attrs, 'latex') ?? '').trim() : ''
    const nodeId = attrs && typeof attrs === 'object' ? String(Reflect.get(attrs, 'nodeId') ?? '') : ''
    return latex ? [paperFormulaElement(
      latex,
      createFormulaReference(formulaState, latex, nodeId),
    )] : []
  }
  if (type === 'image') {
    const src = attrs && typeof attrs === 'object' ? Reflect.get(attrs, 'src') : null
    if (typeof src === 'string' && src) {
      return [{ type: ElementType.IMAGE, value: src, width: 240, height: 160 }]
    }
    return [{ value: '[图片]' }]
  }

  const children = Array.isArray(content) ? content : []
  if (type === 'bulletList' || type === 'orderedList') {
    const listMarker = resolveNodeListMarker(attrs)
    const isReversed = type === 'orderedList' && Boolean(
      attrs
      && typeof attrs === 'object'
      && (Reflect.get(attrs, 'reversed') === true || typeof Reflect.get(attrs, 'reversed') === 'string'),
    )
    const rawStart = type === 'orderedList' && attrs && typeof attrs === 'object'
      ? Reflect.get(attrs, 'start')
      : null
    const parsedStart = rawStart != null ? parseListOrdinal(String(rawStart)) : undefined
    const listItemCount = children.filter(
      (child) => child && typeof child === 'object' && Reflect.get(child, 'type') === 'listItem',
    ).length
    let nextOrdinal = parsedStart !== undefined ? parsedStart : (isReversed ? listItemCount : 1)
    const step = isReversed ? -1 : 1

    return children.flatMap((child) => {
      if (!child || typeof child !== 'object' || Reflect.get(child, 'type') !== 'listItem') {
        return documentElements(child, formulaState)
      }
      const childAttrs = Reflect.get(child, 'attrs')
      const rawValue = childAttrs && typeof childAttrs === 'object'
        ? Reflect.get(childAttrs, 'value')
        : null
      const explicitValue = rawValue != null ? parseListOrdinal(String(rawValue)) : undefined
      const currentOrdinal = explicitValue !== undefined ? explicitValue : nextOrdinal
      // 对齐后端 i32::saturating_add，将递增/递减后的列表序号饱和夹紧在 32 位有符号整数范围内
      nextOrdinal = Math.max(MIN_LIST_ORDINAL, Math.min(MAX_LIST_ORDINAL, currentOrdinal + step))

      const effectiveMarker = resolveNodeListMarker(childAttrs) ?? listMarker
      const prefix = formatListMarkerPrefix(type, effectiveMarker, currentOrdinal)
      return renderListItemElements(child, prefix, formulaState)
    })
  }
  if (type === 'table') {
    const rows = children.flatMap((row) => {
      const cells = row && typeof row === 'object' && Array.isArray(Reflect.get(row, 'content'))
        ? Reflect.get(row, 'content') as unknown[]
        : []
      return [
        ...cells.flatMap((cell, index) => [
          ...documentElements(cell, formulaState),
          ...plainTextElement(index === cells.length - 1 ? '' : '\t'),
        ]),
        { value: '\n' },
      ]
    })
    return rows
  }

  const result = children.flatMap((child) => documentElements(child, formulaState))
  if (type === 'paragraph' || type === 'heading') {
    result.push({ value: '\n' })
  } else if (type === 'codeBlock') {
    ensureTrailingLineBreak(result)
  } else if (type === 'listItem' || type === 'blockquote') {
    if (result.length > 0 && !result[result.length - 1]!.value.endsWith('\n')) {
      result.push({ value: '\n' })
    }
  }
  return result
}

function hasHtmlTableOrImage(html: string): boolean {
  if (!html.trim()) return false
  if (typeof DOMParser !== 'undefined') {
    const parsed = parseHtmlFragmentIntoRoot(html)
    return Boolean(parsed?.root.querySelector('table, img'))
  }
  return /<(?:table|img)\b/i.test(html)
}

export function richContentToCanvasElements(
  content: RichContent,
  imageSources?: PaperCanvasImageSources,
  formulaContext?: FormulaContext,
): IElement[] {
  if (hasHtmlTableOrImage(content.html)) {
    const structuredElements = legacyHtmlElements(content.html, imageSources, formulaContext)
    if (structuredElements.length) return structuredElements
  }
  if (content.schemaVersion === 2 && content.editor === 'tiptap' && content.document) {
    const elements = documentElements(content.document, { context: formulaContext, ordinal: 0 })
    if (elements.length) return elements
  }
  const htmlElements = legacyHtmlElements(content.html, imageSources, formulaContext)
  if (htmlElements.length) return htmlElements
  return plainTextMathElements(content.plainText, formulaContext)
}

function collectRichContentImageIds(content: RichContent, target: Set<string>) {
  if (content.html.trim() && typeof DOMParser !== 'undefined') {
    const parsed = parseHtmlFragmentIntoRoot(content.html)
    if (parsed) {
      for (const img of parsed.root.querySelectorAll('img[data-resource-id]')) {
        const id = normalizeManagedResourceId(img.getAttribute('data-resource-id'))
        if (id) target.add(id)
      }
    }
  } else {
    const pattern = /<img\b[^>]*\bdata-resource-id\s*=\s*["']([^"']+)["'][^>]*>/gi
    for (let match = pattern.exec(content.html); match; match = pattern.exec(content.html)) {
      const resourceId = normalizeManagedResourceId(match[1])
      if (resourceId) target.add(resourceId)
    }
  }
  function visit(node: unknown) {
    if (Array.isArray(node)) {
      node.forEach(visit)
      return
    }
    if (!node || typeof node !== 'object') return
    const attrs = Reflect.get(node, 'attrs')
    if (Reflect.get(node, 'type') === 'image' && attrs && typeof attrs === 'object') {
      const rawResourceId = Reflect.get(attrs, 'resourceId') ?? Reflect.get(attrs, 'data-resource-id')
      const resourceId = typeof rawResourceId === 'string' ? normalizeManagedResourceId(rawResourceId) : ''
      if (resourceId) target.add(resourceId)
    }
    visit(Reflect.get(node, 'content'))
  }
  visit(content.document)
}

export function paperManagedImageResourceIds(paper: Paper) {
  const ids = new Set<string>()
  for (const item of paper.items) {
    collectRichContentImageIds(item.snapshot.stem, ids)
    item.snapshot.options.forEach((option) => collectRichContentImageIds(option.content, ids))
    collectRichContentImageIds(item.snapshot.answer, ids)
    collectRichContentImageIds(item.snapshot.explanation, ids)
  }
  return [...ids]
}

function appendRichLine(
  target: IElement[],
  prefix: string,
  content: RichContent,
  style: Partial<IElement> = {},
  boldPrefix = true,
  imageSources?: PaperCanvasImageSources,
  formulaContext?: FormulaContext,
) {
  target.push(mergeElementStyle(style, { value: prefix, bold: boldPrefix || style.bold }))
  target.push(...richContentToCanvasElements(content, imageSources, formulaContext)
    .map((element) => mergeElementStyle(style, element)))
  if (!target[target.length - 1]?.value.endsWith('\n')) {
    target.push(mergeElementStyle(style, { value: '\n' }))
  }
}

function appendPaperBody(
  main: IElement[],
  paper: Paper,
  styles: Partial<Record<'sectionHeading' | 'question' | 'option' | 'answer' | 'explanation', Partial<IElement>>> = {},
  templateMode = false,
  imageSources?: PaperCanvasImageSources,
  questionTypes?: readonly QuestionTypeDefinition[],
) {
  const showQuestions = paper.exportContentMode !== 'answers_only'
  const showAnswers = paper.exportContentMode !== 'paper_only'
  const showExplanations = paper.exportContentMode === 'paper_answers_explanations'

  if (showQuestions) {
    if (!templateMode) {
      main.push({ value: '姓名：__________　班级：__________　日期：__________\n\n', rowFlex: RowFlex.CENTER })
    }
    let sectionIndex = 0
    const itemsByType = new Map<QuestionType, PaperItem[]>()
    for (const item of paper.items) {
      const items = itemsByType.get(item.snapshot.type)
      if (items) items.push(item)
      else itemsByType.set(item.snapshot.type, [item])
    }
    const orderedTypes = [...new Set([
      ...effectiveQuestionTypes(questionTypes).map((definition) => definition.code),
      ...itemsByType.keys(),
    ])]
    for (const questionType of orderedTypes) {
      const items = itemsByType.get(questionType) ?? []
      if (!items.length) continue
      sectionIndex += 1
      const headingStyle = styles.sectionHeading ?? { bold: true, size: 20 }
      main.push(mergeElementStyle(headingStyle, {
        value: `${questionSectionHeading(sectionIndex, questionType, items.length, questionTypes)}\n`,
        bold: headingStyle.bold ?? true,
      }))
      for (const item of items) {
        appendRichLine(
          main,
          `${item.position + 1}. `,
          item.snapshot.stem,
          styles.question,
          !templateMode,
          imageSources,
          { paperItemId: item.id, contentSlot: 'stem' },
        )
        item.snapshot.options.forEach((option, index) => {
          const optionStyle = styles.option ?? {}
          main.push(mergeElementStyle(optionStyle, { value: `    ${String.fromCharCode(65 + index)}. ` }))
          main.push(...richContentToCanvasElements(option.content, imageSources, {
            paperItemId: item.id,
            contentSlot: 'option',
            optionId: option.id,
          })
            .map((element) => mergeElementStyle(optionStyle, element)))
          if (!main[main.length - 1]?.value.endsWith('\n')) {
            main.push(mergeElementStyle(optionStyle, { value: '\n' }))
          }
        })
      }
    }
  }

  if (showAnswers) {
    const answerHeadingStyle = styles.sectionHeading ?? { bold: true, size: 20 }
    main.push(mergeElementStyle(answerHeadingStyle, {
      value: '参考答案\n',
      bold: answerHeadingStyle.bold ?? true,
    }))
    paper.items.forEach((item) => appendRichLine(
      main,
      `${item.position + 1}. `,
      hasMeaningfulRichContent(item.snapshot.answer)
        ? item.snapshot.answer
        : { schemaVersion: 1, html: '', plainText: '（未填写）' },
      styles.answer,
      !templateMode,
      imageSources,
      { paperItemId: item.id, contentSlot: 'answer' },
    ))
  }

  if (showExplanations) {
    const explanationHeadingStyle = styles.sectionHeading ?? { bold: true, size: 20 }
    main.push(mergeElementStyle(explanationHeadingStyle, {
      value: '\n题目解析\n',
      bold: explanationHeadingStyle.bold ?? true,
    }))
    paper.items.forEach((item) => appendRichLine(
      main,
      `${item.position + 1}. `,
      hasMeaningfulRichContent(item.snapshot.explanation)
        ? item.snapshot.explanation
        : { schemaVersion: 1, html: '', plainText: '（未填写）' },
      styles.explanation,
      !templateMode,
      imageSources,
      { paperItemId: item.id, contentSlot: 'explanation' },
    ))
  }
}

function chineseSectionNumber(index: number) {
  const digits = ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九']
  if (index <= 9) return digits[index] ?? String(index)
  if (index === 10) return '十'
  if (index < 20) return `十${digits[index % 10]}`
  if (index < 100 && index % 10 === 0) return `${digits[Math.floor(index / 10)]}十`
  if (index < 100) return `${digits[Math.floor(index / 10)]}十${digits[index % 10]}`
  return String(index)
}

const PAPER_SECTION_LABELS: Record<string, string> = {
  ...QUESTION_TYPE_LABELS,
  single_choice: '选择题',
  multiple_choice: '多项选择题',
}

function questionSectionHeading(
  sectionIndex: number,
  questionType: QuestionType,
  questionCount: number,
  definitions?: readonly QuestionTypeDefinition[],
) {
  const label = PAPER_SECTION_LABELS[questionType] ?? questionTypeLabel(questionType, definitions)
  return `${chineseSectionNumber(sectionIndex)}、${label}：本题共${questionCount}个小题，每小题      分。共      分。`
}

function escapeSvgText(value: string) {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
}

function sideSealTspans(
  runs: NonNullable<TemplateLayoutPreview['blocks'][number]['sideSeal']>['lines'][number]['runs'],
) {
  if (!runs.length) return ''
  return runs.map((run) => {
    const size = run.sizeHalfPoints && run.sizeHalfPoints > 0
      ? (run.sizeHalfPoints / 2) * (96 / 72)
      : 16
    const decoration = run.underline ? ' text-decoration="underline"' : ''
    return `<tspan font-size="${size.toFixed(2)}"${decoration}>${escapeSvgText(run.text)}</tspan>`
  }).join('')
}

function sideSealTextPlacement(
  alignment: string | null | undefined,
  vertical270: boolean,
  height: number,
) {
  const normalized = alignment?.toLowerCase()
  if (normalized === 'center') {
    return {
      anchor: 'middle',
      y: height / 2,
    }
  }
  if (normalized === 'right' || normalized === 'end') {
    return {
      anchor: 'end',
      y: vertical270 ? 24 : height - 24,
    }
  }
  return {
    anchor: 'start',
    y: vertical270 ? height - 24 : 24,
  }
}

function normalizeParagraphBreakStyles(elements: IElement[]) {
  const normalized: IElement[] = []
  for (const element of elements) {
    // 仅对普通文本流元素切分换行，防止将多行 LaTeX 公式、分隔线等特殊元素切碎
    if (element.type && element.type !== ElementType.TEXT) {
      normalized.push(element)
      continue
    }
    const parts = element.value.split(/(\n)/).filter(Boolean)
    if (parts.length <= 1) {
      normalized.push(element)
      continue
    }
    normalized.push(...parts.map((value) => ({ ...element, value })))
  }

  let nextRowFlex: RowFlex | undefined
  let nextRowMargin: number | undefined
  for (let index = normalized.length - 1; index >= 0; index -= 1) {
    const element = normalized[index]!
    // 仅普通文本换行元素视作段落断行符，避免把 value 同为 '\n' 的 SEPARATOR 误判为普通换行
    const isParagraphBreak = (!element.type || element.type === ElementType.TEXT) && element.value === '\n'
    if (!isParagraphBreak) {
      nextRowFlex = element.rowFlex
      nextRowMargin = element.rowMargin
      continue
    }
    element.rowFlex = nextRowFlex ?? RowFlex.LEFT
    if (nextRowMargin != null) element.rowMargin = nextRowMargin
    else delete element.rowMargin
  }
  return normalized
}

function sideSealElement(
  template: TemplateLayoutPreview,
  block: TemplateLayoutPreview['blocks'][number],
): IElement | null {
  if (block.kind !== 'sideSeal') return null
  const pageHeight = Math.max(300, Math.round(twipsToPixels(template.page.heightTwips)))
  const pageWidth = Math.max(300, Math.round(twipsToPixels(template.page.widthTwips)))
  const geometry = block.sideSeal
  const sourceWidth = geometry?.widthEmu ? emuToPixels(geometry.widthEmu) : 102
  const sourceHeight = geometry?.heightEmu ? emuToPixels(geometry.heightEmu) : pageHeight
  const width = Math.min(Math.max(sourceWidth, 24), pageWidth * 0.4)
  const height = Math.min(Math.max(sourceHeight, 100), pageHeight * 1.5)
  const lineRatio = geometry?.lineXEmu != null && geometry.widthEmu > 0
    ? geometry.lineXEmu / geometry.widthEmu
    : 0.64
  const lineX = Math.min(width - 2, Math.max(2, width * lineRatio))
  const lineWidth = geometry?.lineWidthEmu
    ? Math.min(6, Math.max(0.75, emuToPixels(geometry.lineWidthEmu)))
    : 1
  const lineDash = geometry?.lineDash && geometry.lineDash !== 'solid'
    ? '8 7'
    : undefined
  const lines = geometry?.lines ?? []
  const vertical270 = geometry?.textDirection?.toLowerCase() === 'vert270'
  const identityRuns = lines[0]?.runs?.length
    ? sideSealTspans(lines[0].runs)
    : '<tspan>班级：____________　姓名：____________　考号：____________</tspan>'
  const warningRuns = lines[1]?.runs?.length
    ? sideSealTspans(lines[1].runs)
    : '<tspan>密              封              线              内              不              准              答              题</tspan>'
  const identityX = Math.max(12, lineX * 0.45)
  const warningX = Math.max(identityX + 18, lineX - Math.max(3, width * 0.06))
  const identityPlacement = sideSealTextPlacement(lines[0]?.alignment, vertical270, height)
  const warningPlacement = sideSealTextPlacement(lines[1]?.alignment, vertical270, height)
  const rotation = vertical270 ? -90 : 90
  const identityTransform = `translate(${identityX.toFixed(2)} ${identityPlacement.y.toFixed(2)}) rotate(${rotation})`
  const warningTransform = `translate(${warningX.toFixed(2)} ${warningPlacement.y.toFixed(2)}) rotate(${rotation})`
  const svg = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<line x1="${lineX.toFixed(2)}" y1="2" x2="${lineX.toFixed(2)}" y2="${(height - 2).toFixed(2)}" stroke="#111827" stroke-width="${lineWidth.toFixed(2)}"${lineDash ? ` stroke-dasharray="${lineDash}"` : ''}/>`,
    '<g fill="#111827" font-family="SimSun,宋体,serif" font-size="16">',
    `<text xml:space="preserve" text-anchor="${identityPlacement.anchor}" transform="${identityTransform}">${identityRuns}</text>`,
    `<text xml:space="preserve" text-anchor="${warningPlacement.anchor}" transform="${warningTransform}">${warningRuns}</text>`,
    '</g></svg>',
  ].join('')
  const x = geometry?.pageXEmu != null ? emuToPixels(geometry.pageXEmu) : 0
  const y = geometry?.pageYEmu != null ? emuToPixels(geometry.pageYEmu) : 0
  return {
    type: ElementType.IMAGE,
    value: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`,
    width,
    height,
    imgDisplay: ImageDisplay.FLOAT_TOP,
    imgFloatPosition: {
      x: Math.min(pageWidth, Math.max(-width, x)),
      y: Math.min(pageHeight, Math.max(-height, y)),
      pageNo: 0,
    },
    imgToolDisabled: true,
    imgPreviewDisabled: true,
    extension: { kind: 'template-side-seal' },
  }
}

export function createPaperCanvasData(
  paper: Paper,
  template?: TemplateLayoutPreview | null,
  imageSources?: PaperCanvasImageSources,
  questionTypes?: readonly QuestionTypeDefinition[],
): IEditorData {
  if (!template) {
    const main: IElement[] = [
      { value: `${paper.title.trim() || '未命名试卷'}\n`, bold: true, size: 26, rowFlex: RowFlex.CENTER },
    ]
    appendPaperBody(main, paper, {}, false, imageSources, questionTypes)
    return { main: normalizeParagraphBreakStyles(main) }
  }

  const roleStyles = {
    sectionHeading: templateStyle(
      template.styleProfile?.roles.sectionHeading,
      template.fontTheme,
      template.page,
    ),
    question: templateStyle(template.styleProfile?.roles.question, template.fontTheme, template.page),
    option: templateStyle(template.styleProfile?.roles.option, template.fontTheme, template.page),
    answer: templateStyle(template.styleProfile?.roles.answer, template.fontTheme, template.page),
    explanation: templateStyle(
      template.styleProfile?.roles.explanation,
      template.fontTheme,
      template.page,
    ),
  }
  const titleStyle = templateStyle(
    template.styleProfile?.roles.title,
    template.fontTheme,
    template.page,
  )
  const main: IElement[] = []
  const seals = template.blocks
    .map((block) => sideSealElement(template, block))
    .filter((element): element is IElement => Boolean(element))
  if (seals.length) {
    main.push(...seals)
    // Word keeps the drawing in a collapsed anchor paragraph. Give the canvas
    // float its own minimal row so it cannot consume the title's alignment.
    main.push({ value: '\n', size: 1, rowMargin: 0 })
  }
  let insertedPaperBody = false
  for (const block of template.blocks) {
    if (block.kind === 'static') {
      const style = templateStyle(block.style, template.fontTheme, template.page)
      main.push(mergeElementStyle(style, { value: `${block.text}\n` }))
    } else if (block.kind === 'title') {
      main.push(mergeElementStyle(titleStyle, {
        value: `${paper.title.trim() || '未命名试卷'}\n`,
        bold: titleStyle.bold ?? true,
        rowFlex: titleStyle.rowFlex ?? RowFlex.CENTER,
      }))
    } else if (block.kind === 'questions') {
      appendPaperBody(main, paper, roleStyles, true, imageSources, questionTypes)
      insertedPaperBody = true
    }
  }
  if (!insertedPaperBody) appendPaperBody(main, paper, roleStyles, true, imageSources, questionTypes)
  return { main: normalizeParagraphBreakStyles(main) }
}

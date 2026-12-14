import type { Paper, RichContent } from '../types/domain'
import { clonePlain } from './clonePlain'
import type { PaperCanvasFormulaChange, PaperCanvasFormulaReference } from './paperLayout'
import { htmlVisibleText, richContentSearchText } from './richContent'

const INLINE_MATH_PATTERN = /\\\(([\s\S]*?)\\\)/g

function updateFormulaHtml(
  html: string,
  reference: PaperCanvasFormulaReference,
  latex: string,
) {
  if (!html.trim() || typeof DOMParser === 'undefined') {
    return { value: html, changed: false, ordinal: undefined as number | undefined }
  }
  const document = new DOMParser().parseFromString(html, 'text/html')
  const root = document.body
  if (!root) return { value: html, changed: false, ordinal: undefined as number | undefined }
  const formulas = [...root.querySelectorAll<HTMLElement>('.math-node[data-latex]')]
  const matchedNode = reference.nodeId
    ? formulas.find((node) => node.dataset.nodeId === reference.nodeId)
    : undefined
  // 回退按 ordinal 索引时仅在有效非空公式中计数，与 paperLayout.ts 的 ordinal 分配严格一致
  const nonEmptyFormulas = formulas.filter((node) => (node.getAttribute('data-latex')?.trim() ?? '') !== '')
  const target = matchedNode ?? nonEmptyFormulas[reference.ordinal]
  if (!target) return { value: html, changed: false, ordinal: undefined as number | undefined }
  const resolvedOrdinal = nonEmptyFormulas.indexOf(target)
  target.dataset.latex = latex
  target.title = latex
  target.textContent = latex
  return { value: root.innerHTML, changed: true, ordinal: resolvedOrdinal >= 0 ? resolvedOrdinal : reference.ordinal }
}

function updateFormulaDocument(
  source: Record<string, unknown> | undefined,
  reference: PaperCanvasFormulaReference,
  latex: string,
) {
  if (!source) return { value: source, changed: false, ordinal: undefined as number | undefined }
  const document = clonePlain(source)
  const formulas: Record<string, unknown>[] = []
  function visit(node: unknown) {
    if (Array.isArray(node)) {
      node.forEach(visit)
      return
    }
    if (!node || typeof node !== 'object') return
    if (Reflect.get(node, 'type') === 'mathNode') formulas.push(node as Record<string, unknown>)
    visit(Reflect.get(node, 'content'))
  }
  visit(document)
  const matchedNode = reference.nodeId
    ? formulas.find((node) => {
        const attrs = Reflect.get(node, 'attrs')
        return attrs && typeof attrs === 'object' && Reflect.get(attrs, 'nodeId') === reference.nodeId
      })
    : undefined
  // 回退按 ordinal 索引时仅在有效非空公式中计数，与 paperLayout.ts 的 ordinal 分配严格一致
  const nonEmptyFormulas = formulas.filter((node) => {
    const attrs = Reflect.get(node, 'attrs')
    return attrs && typeof attrs === 'object' && String(Reflect.get(attrs, 'latex') ?? '').trim() !== ''
  })
  const target = matchedNode ?? nonEmptyFormulas[reference.ordinal]
  if (!target) return { value: source, changed: false, ordinal: undefined as number | undefined }
  const resolvedOrdinal = nonEmptyFormulas.indexOf(target)
  const attrs = Reflect.get(target, 'attrs')
  Reflect.set(target, 'attrs', {
    ...(attrs && typeof attrs === 'object' ? attrs : {}),
    latex,
  })
  return { value: document, changed: true, ordinal: resolvedOrdinal >= 0 ? resolvedOrdinal : reference.ordinal }
}

function deriveDelimitedPlainText(content: RichContent): string | null {
  if (content.html.trim() && typeof DOMParser !== 'undefined') {
    const doc = new DOMParser().parseFromString(content.html, 'text/html')
    const root = doc.body
    if (!root) return null
    for (const node of root.querySelectorAll<HTMLElement>('.math-node[data-latex]')) {
      const latex = node.dataset.latex ?? ''
      node.replaceWith(doc.createTextNode(`\\(${latex}\\)`))
    }
    return htmlVisibleText(root)
  }
  return null
}

function updateFormulaPlainTextFallback(
  value: string,
  ordinal: number,
  latex: string,
) {
  let index = 0
  let changed = false
  const updated = value.replace(INLINE_MATH_PATTERN, (match, inner: string) => {
    if (!inner.trim()) return match
    if (index !== ordinal) {
      index += 1
      return match
    }
    index += 1
    changed = true
    return `\\(${latex}\\)`
  })
  return { value: updated, changed }
}

export function updateRichContentFormula(
  content: RichContent,
  reference: PaperCanvasFormulaReference,
  latex: string,
): RichContent | null {
  const html = updateFormulaHtml(content.html, reference, latex)
  const document = updateFormulaDocument(content.document, reference, latex)
  let plainText: { value: string; changed: boolean }
  if (html.changed || document.changed) {
    // 结构化节点已更新时，直接从更新后的结构化树重算 plainText（按原字段是否使用 `\(...\)` 定界符保持一致），
    // 彻底避免用正则按序号盲扫旧 plainText 导致误篡改前导正文字面量 `\(...\)` 或改错前序同名公式。
    const updatedBase: RichContent = {
      ...content,
      html: html.value,
      document: document.value,
      plainText: '',
    }
    const previousDelimited = deriveDelimitedPlainText(content)
    const preserveDelimiters = previousDelimited !== null && previousDelimited === content.plainText
    const nextValue = (preserveDelimiters ? deriveDelimitedPlainText(updatedBase) : null)
      ?? richContentSearchText(updatedBase)
    plainText = { value: nextValue, changed: true }
  } else {
    plainText = updateFormulaPlainTextFallback(content.plainText, reference.ordinal, latex)
  }
  if (!html.changed && !document.changed && !plainText.changed) return null
  const { sourceOoxml: _discardStaleSourceOoxml, ...rest } = content
  return {
    ...rest,
    html: html.value,
    plainText: plainText.value,
    document: document.value,
  }
}

/**
 * Updates only the paper snapshot. The source question in the question bank is
 * deliberately left untouched, so a layout-time edit belongs to this paper.
 */
export function applyPaperFormulaChange(paper: Paper, change: PaperCanvasFormulaChange) {
  const itemIndex = paper.items.findIndex((item) => item.id === change.reference.paperItemId)
  if (itemIndex < 0) return false
  const sourceItem = paper.items[itemIndex]
  if (!sourceItem) return false
  const snapshot = clonePlain(sourceItem.snapshot)
  let updated: RichContent | null = null
  if (change.reference.contentSlot === 'stem') {
    updated = updateRichContentFormula(snapshot.stem, change.reference, change.latex)
    if (updated) snapshot.stem = updated
  } else if (change.reference.contentSlot === 'answer') {
    updated = updateRichContentFormula(snapshot.answer, change.reference, change.latex)
    if (updated) snapshot.answer = updated
  } else if (change.reference.contentSlot === 'explanation') {
    updated = updateRichContentFormula(snapshot.explanation, change.reference, change.latex)
    if (updated) snapshot.explanation = updated
  } else {
    const optionIndex = snapshot.options.findIndex((option) => option.id === change.reference.optionId)
    const option = snapshot.options[optionIndex]
    if (!option) return false
    updated = updateRichContentFormula(option.content, change.reference, change.latex)
    if (updated) snapshot.options[optionIndex] = { ...option, content: updated }
  }
  if (!updated) return false

  const timestamp = Date.now()
  snapshot.updatedAt = timestamp
  snapshot.contentVersion += 1
  paper.items = paper.items.map((item, index) => (
    index === itemIndex ? { ...item, snapshot } : item
  ))
  paper.updatedAt = timestamp
  return true
}

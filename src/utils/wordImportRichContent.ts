import { underlineAttributes } from './underline'
import type {
  DocxFormulaOccurrence,
  DocxImageOccurrence,
  QuestionResourceRef,
  RichContent,
} from '../types/domain'
import type { WordAnalysisLine, WordAnalysisTable } from './wordImportRecognition'
import { splitWordImportFormulaSegments, wordImportFormulaPlainText } from './wordImportFormula'
import { escapeHtml } from './formatters'
import { fitTableColumns, tablePixelSize } from './tableGeometry'

function managedImageHtml(image: DocxImageOccurrence) {
  const alt = escapeHtml(image.originalFilename?.trim() || 'Word 图片')
  return `<img data-resource-id="${image.resourceId}" data-node-id="${image.nodeId}" alt="${alt}">`
}

function managedFormulaHtml(formula: DocxFormulaOccurrence) {
  const latex = escapeHtml(formula.latex)
  return `<span class="math-node" data-latex="${latex}" data-node-id="${formula.nodeId}">${latex}</span>`
}

function formulaRichHtml(
  text: string,
  formulasByNodeId: ReadonlyMap<string, DocxFormulaOccurrence>,
  replaceBlankUnderscores = false,
) {
  return splitWordImportFormulaSegments(text, formulasByNodeId)
    .map((segment) => {
      if (segment.kind === 'formula') return managedFormulaHtml(segment.formula)
      const escaped = escapeHtml(segment.text)
      return replaceBlankUnderscores ? escaped.replace(/_/gu, '&nbsp;') : escaped
    })
    .join('')
}

function analysisTableHtml(
  table: WordAnalysisTable,
  formulasByNodeId: ReadonlyMap<string, DocxFormulaOccurrence>,
) {
  const width = tablePixelSize(table.widthPx)
  const sourceWidths = (table.columnWidthsPx ?? []).map(tablePixelSize)
  const widths = width && sourceWidths.length && sourceWidths.every((value): value is number => value !== null)
    ? fitTableColumns(sourceWidths, width)
    : sourceWidths
  const rows = table.rows.map((row, rowIndex) => {
    const cells = row.map((cell, columnIndex) => {
      const content = cell.lines
        .map((line) => analysisLineHtml(line, formulasByNodeId))
        .join('')
      const column = cell.gridColumn ?? columnIndex
      const span = cell.colSpan ?? 1
      const columnWidth = widths.slice(column, column + span).join(',')
      const colAttr = span > 1 ? ' colspan="' + span + '"' : ''
      const rowAttr = (cell.rowSpan ?? 1) > 1 ? ' rowspan="' + cell.rowSpan + '"' : ''
      return `<td${colAttr}${rowAttr}${columnWidth ? ` colwidth="${columnWidth}"` : ''}>${content || '<p><br></p>'}</td>`
    }).join('')
    const height = tablePixelSize(table.rowMinHeightsPx?.[rowIndex])
    return `<tr${height ? ` data-row-min-height="${height}" style="height: ${height}px"` : ''}>${cells}</tr>`
  }).join('')
  const columns = widths.length && widths.every(Boolean)
    ? `<colgroup>${widths.map((columnWidth) => `<col width="${columnWidth}" style="width: ${columnWidth}px">`).join('')}</colgroup>`
    : ''
  const dimensions = width ? ` data-table-width="${width}" style="width: ${width}px; max-width: 100%; table-layout: fixed"` : ''
  return `<table${dimensions}>${columns}<tbody>${rows}</tbody></table>`
}

function interleaveImages(line: WordAnalysisLine, text: (value: string, offset: number) => string,
  image: (occurrence: DocxImageOccurrence) => string) {
  let start = 0
  let result = ''
  for (const occurrence of [...line.images].sort((a, b) => a.textCharOffset - b.textCharOffset)) {
    const end = Math.max(start, Math.min(line.text.length, occurrence.textCharOffset))
    result += text(line.text.slice(start, end), start) + image(occurrence)
    start = end
  }
  return result + text(line.text.slice(start), start)
}

function analysisLineHtml(
  line: WordAnalysisLine,
  formulasByNodeId: ReadonlyMap<string, DocxFormulaOccurrence>,
): string {
  const content = interleaveImages(line, (value, offset) => {
    const underlines = line.underlineRanges ?? []
    const emphasis = line.emphasisRanges ?? []
    const end = offset + value.length
    const boundaries = new Set([offset, end])
    for (const [from, to] of [...underlines, ...emphasis]) {
      if (from > offset && from < end) boundaries.add(from)
      if (to > offset && to < end) boundaries.add(to)
    }
    const positions = [...boundaries].sort((a, b) => a - b)
    let html = '', underlineIndex = 0, emphasisIndex = 0
    for (let i = 1; i < positions.length; i++) {
      const from = positions[i - 1]!, to = positions[i]!
      while (underlines[underlineIndex] && underlines[underlineIndex]![1] <= from) underlineIndex++
      while (emphasis[emphasisIndex] && emphasis[emphasisIndex]![1] <= from) emphasisIndex++
      const underline = underlines[underlineIndex], mark = emphasis[emphasisIndex]
      const isBlankUnderline = Boolean(underline && underline[0] <= from && (underline[2] ?? 'solid').startsWith('blank '))
      let part = formulaRichHtml(value.slice(from - offset, to - offset), formulasByNodeId, isBlankUnderline)
      if (underline && underline[0] <= from) {
        const lineStyle = underline[2] ?? 'solid'
        part = '<u' + underlineAttributes(lineStyle.replace(/^blank /u, '')) + '>' + part + '</u>'
      }
      if (mark && mark[0] <= from) {
        if (mark[2]?.includes('italic')) part = '<em>' + part + '</em>'
        if (mark[2]?.includes('strike')) part = '<s>' + part + '</s>'
        if (mark[2]?.includes('bold')) part = '<strong>' + part + '</strong>'
      }
      html += part
    }
    return html
  }, managedImageHtml)
  const paragraphHtml = content ? '<p>' + content + '</p>' : line.tables?.length ? '' : '<p><br></p>'
  const tableHtml = (line.tables ?? [])
    .map((table) => analysisTableHtml(table, formulasByNodeId))
    .join('')
  return `${paragraphHtml}${tableHtml}`
}

function analysisLineImages(line: WordAnalysisLine): DocxImageOccurrence[] {
  return [
    ...line.images,
    ...(line.tables ?? []).flatMap((table) => table.rows.flatMap(
      (row) => row.flatMap((cell) => cell.lines.flatMap(analysisLineImages)),
    )),
  ]
}

function analysisLinePlainText(
  line: WordAnalysisLine,
  formulasByNodeId: ReadonlyMap<string, DocxFormulaOccurrence>,
): string {
  const text = interleaveImages(line, value => wordImportFormulaPlainText(value, formulasByNodeId), () => '[图片]')
  const tableText = (line.tables ?? []).map((table) => {
    const cells = table.rows.map((row) => row.map((cell) => cell.lines
      .map((cellLine) => analysisLinePlainText(cellLine, formulasByNodeId))
      .filter(Boolean)
      .join(' ')).join(' | ')).join('\n')
    return `[表格]\n${cells}`
  }).join('\n')
  return [text, tableText].filter(Boolean).join(' ')
}

export function buildWordImportRichContent(
  lines: WordAnalysisLine[],
  formulas: readonly DocxFormulaOccurrence[],
  resourceRefs: QuestionResourceRef[],
  contentSlot: QuestionResourceRef['contentSlot'],
  optionId?: string,
): RichContent {
  const formulasByNodeId = new Map(formulas.map((formula) => [formula.nodeId, formula]))
  const html = lines.map((line) => {
    for (const image of analysisLineImages(line)) {
      resourceRefs.push({
        nodeId: image.nodeId,
        resourceId: image.resourceId,
        contentSlot,
        optionId: contentSlot === 'option' ? optionId ?? null : null,
      })
    }
    return analysisLineHtml(line, formulasByNodeId)
  }).join('')
  const plainText = lines
    .map((line) => analysisLinePlainText(line, formulasByNodeId))
    .join('\n')
  return { schemaVersion: 1, html, plainText }
}

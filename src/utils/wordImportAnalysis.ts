import type {
  DocxAnalysis,
  DocxFormulaOccurrence,
  DocxImageOccurrence,
  DocxTableOccurrence,
} from '../types/domain'
import { injectWordImportFormulaTokens } from './wordImportFormula'
import type { WordAnalysisLine, WordAnalysisTable } from './wordImportRecognition'

/**
 * Builds the exact logical lines consumed by Word question recognition.
 *
 * Keeping this conversion outside the Vue page lets real DOCX regression
 * fixtures exercise the same formula, image and table placement used by the
 * application instead of maintaining a second test-only parser.
 */
export function buildWordAnalysisLines(
  analysis: DocxAnalysis,
  images: readonly DocxImageOccurrence[],
  formulas: readonly DocxFormulaOccurrence[],
  tables: readonly DocxTableOccurrence[],
): WordAnalysisLine[] {
  const imagesByParagraph = new Map<number, DocxImageOccurrence[]>()
  for (const image of images) {
    const entries = imagesByParagraph.get(image.paragraphIndex) ?? []
    entries.push(image)
    imagesByParagraph.set(image.paragraphIndex, entries)
  }

  const formulasByParagraph = new Map<number, DocxFormulaOccurrence[]>()
  for (const formula of formulas) {
    const entries = formulasByParagraph.get(formula.paragraphIndex) ?? []
    entries.push(formula)
    formulasByParagraph.set(formula.paragraphIndex, entries)
  }

  const emptyFields = new Set(analysis.emptyFieldParagraphs)
  const baseLines = new Map<number, WordAnalysisLine>(analysis.paragraphs
    .map((paragraph) => {
      const paragraphFormulas = formulasByParagraph.get(paragraph.index) ?? []
      const originalCharacters = [...paragraph.text]
      const injected = injectWordImportFormulaTokens(paragraph.text, paragraphFormulas)
      const characters = [...injected]
      const utf16Offset = (offset: number) => {
        const precedingFormulaLength = paragraphFormulas
          .filter((formula) => formula.textCharOffset < offset)
          .reduce((total, formula) => {
            const tokenLength = [...`\uE000${formula.nodeId}\uE001`].length
            const replacedLength = originalCharacters[formula.textCharOffset] === '\uFFFC' ? 1 : 0
            return total + tokenLength - replacedLength
          }, 0)
        const charOffset = Math.max(0, offset + precedingFormulaLength)
        return characters.slice(0, charOffset).join('').length
      }
      const paragraphImages = (imagesByParagraph.get(paragraph.index) ?? []).map(image => ({
        ...image, textCharOffset:utf16Offset(image.textCharOffset),
      }))
      return [paragraph.index, {
        paragraphIndex: paragraph.index,
        text: injected,
        ...(analysis.markedExportFields ? { markedExport:true, generatedEmpty:emptyFields.has(paragraph.index) } : {}),
        ...(paragraph.underlineRanges?.length ? {underlineRanges:paragraph.underlineRanges.map(([a,b],i): [number,number,string?] => [utf16Offset(a),utf16Offset(b),paragraph.underlineStyles?.[i]])} : {}),
        ...(paragraph.emphasisRanges?.length ? {emphasisRanges:paragraph.emphasisRanges.map(([a,b],i): [number,number,string?] => [utf16Offset(a),utf16Offset(b),paragraph.emphasisStyles?.[i]])} : {}),
        images: paragraphImages,
        tables: [],
      }] as const
    }))

  const tableParagraphIndices = new Set<number>()
  const tablesByFirstParagraph = new Map<number, WordAnalysisTable[]>()
  for (const table of tables) {
    table.hiddenParagraphs?.forEach(index => tableParagraphIndices.add(index))
    const paragraphIndices = table.rows
      .flatMap((row) => row.flatMap((cell) => cell.paragraphIndices))
    const firstParagraphIndex = paragraphIndices[0]
    if (firstParagraphIndex === undefined) continue
    paragraphIndices.forEach((index) => tableParagraphIndices.add(index))
    const analysisTable: WordAnalysisTable = {
      ...(table.widthPx ? { widthPx: table.widthPx } : {}),
      ...(table.columnWidthsPx?.length ? { columnWidthsPx: table.columnWidthsPx } : {}),
      ...(table.rowMinHeightsPx?.some(Boolean) ? { rowMinHeightsPx: table.rowMinHeightsPx } : {}),
      rows: table.rows.map((row) => row.map((cell) => ({
        gridColumn:cell.gridColumn, colSpan:cell.colSpan, rowSpan:cell.rowSpan,
        lines: cell.paragraphIndices
          .map((index) => baseLines.get(index))
          .filter((line): line is WordAnalysisLine => Boolean(line)),
      }))),
    }
    const entries = tablesByFirstParagraph.get(firstParagraphIndex) ?? []
    entries.push(analysisTable)
    tablesByFirstParagraph.set(firstParagraphIndex, entries)
  }

  return analysis.paragraphs
    .flatMap((paragraph) => {
      if (!tableParagraphIndices.has(paragraph.index)) {
        const line = baseLines.get(paragraph.index)
        return line ? [line] : []
      }
      const nestedTables = tablesByFirstParagraph.get(paragraph.index)
      return nestedTables?.length
        ? [{
            paragraphIndex: paragraph.index,
            text: '',
            images: [],
            tables: nestedTables,
          }]
        : []
    })

}

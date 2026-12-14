import { reactive } from 'vue'
import { describe, expect, it, vi } from 'vitest'
import type { Paper, Question, RichContent } from '../types/domain'
import type { PaperCanvasFormulaChange } from './paperLayout'
import { applyPaperFormulaChange, updateRichContentFormula } from './paperFormula'

function rich(latex: string): RichContent {
  return {
    schemaVersion: 2,
    editor: 'tiptap',
    editorVersion: '3.28.0',
    document: {
      type: 'doc',
      content: [{
        type: 'paragraph',
        content: [{ type: 'text', text: '范围：' }, { type: 'mathNode', attrs: { latex } }],
      }],
    },
    html: `<p>范围：<span class="math-node" data-latex="${latex}">${latex}</span></p>`,
    plainText: `范围：\\(${latex}\\)`,
    sourceOoxml: '<m:oMath />',
  }
}

function paper(): Paper {
  const question: Question = {
    id: 'question-1',
    type: 'single_choice',
    stem: rich('x^2'),
    options: [{ id: 'option-a', position: 0, content: rich('-2\\le m\\le -1') }],
    answer: rich('A'),
    explanation: rich('x'),
    subjectId: 'subject-1',
    chapterId: 'chapter-1',
    subjectName: '数学',
    chapterName: '函数',
    tags: [],
    createdAt: 1,
    updatedAt: 1,
    contentVersion: 1,
  }
  return {
    id: 'paper-1',
    title: '测试卷',
    compositionMode: 'manual',
    generationConfig: null,
    status: 'draft',
    items: [{ id: 'paper-item-1', sourceQuestionId: question.id, position: 0, snapshot: question }],
    exportContentMode: 'paper_only',
    subjectSummaryText: '数学',
    rowVersion: 1,
    createdAt: 1,
    updatedAt: 1,
  }
}

describe('paper formula editing', () => {
  it('updates HTML, Tiptap JSON and plain text while discarding stale source OOXML', () => {
    const result = updateRichContentFormula(rich('-2\\le m\\le -1'), {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'option',
      optionId: 'option-a',
      ordinal: 0,
      sourceLatex: '-2\\le m\\le -1',
    }, '-3\\le m\\le 0')

    expect(result?.html).toContain('data-latex="-3\\le m\\le 0"')
    expect(result?.plainText).toBe('范围：\\(-3\\le m\\le 0\\)')
    expect(result?.document).toMatchObject({
      content: [{ content: [{}, { attrs: { latex: '-3\\le m\\le 0' } }] }],
    })
    expect(result).not.toHaveProperty('sourceOoxml')
  })

  it('changes only the current paper snapshot and not its source question object', () => {
    vi.spyOn(Date, 'now').mockReturnValue(100)
    const source = paper()
    const originalQuestion = structuredClone(source.items[0]!.snapshot)
    const change: PaperCanvasFormulaChange = {
      reference: {
        kind: 'paper-formula',
        paperItemId: 'paper-item-1',
        contentSlot: 'option',
        optionId: 'option-a',
        ordinal: 0,
        sourceLatex: '-2\\le m\\le -1',
      },
      latex: '-3\\le m\\le 0',
    }

    expect(applyPaperFormulaChange(source, change)).toBe(true)
    expect(source.items[0]?.snapshot.options[0]?.content.plainText).toContain('-3\\le m\\le 0')
    expect(source.items[0]?.snapshot.contentVersion).toBe(2)
    expect(source.items[0]?.snapshot.updatedAt).toBe(100)
    expect(originalQuestion.options[0]?.content.plainText).toContain('-2\\le m\\le -1')
  })

  it('works on Vue reactive Proxy papers without throwing DataCloneError', () => {
    const reactivePaper = reactive(paper())
    const change: PaperCanvasFormulaChange = {
      reference: {
        kind: 'paper-formula',
        paperItemId: 'paper-item-1',
        contentSlot: 'stem',
        ordinal: 0,
        sourceLatex: 'x^2',
      },
      latex: 'x^3',
    }
    expect(applyPaperFormulaChange(reactivePaper, change)).toBe(true)
    expect(reactivePaper.items[0]?.snapshot.stem.plainText).toContain('x^3')
    expect(reactivePaper.items[0]?.snapshot.stem.html).toContain('data-latex="x^3"')
  })

  it('recomputes plainText without inline delimiters when rich editor content lacks \\(...\\)', () => {
    const content = { ...rich('x^2'), plainText: '范围：x^2' }
    const result = updateRichContentFormula(content, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      ordinal: 0,
      sourceLatex: 'x^2',
    }, 'x^3+1')

    expect(result?.html).toContain('data-latex="x^3+1"')
    expect(result?.plainText).toBe('范围：x^3+1')
  })

  it('does not overwrite literal \\(...\\) plain text when editing a structured math node', () => {
    const content: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'text', text: '写法 \\(a\\) 与公式 ' },
            { type: 'mathNode', attrs: { latex: 'x^2' } },
          ],
        }],
      },
      html: '<p>写法 \\(a\\) 与公式 <span class="math-node" data-latex="x^2">x^2</span></p>',
      plainText: '写法 \\(a\\) 与公式 x^2',
    }
    const result = updateRichContentFormula(content, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      ordinal: 0,
      sourceLatex: 'x^2',
    }, 'x^3')

    expect(result?.plainText).toContain('\\(a\\)')
    expect(result?.plainText).toContain('x^3')
    expect(result?.plainText).not.toContain('\\(x^3\\)')
  })

  it('preserves identical leading literal \\(x\\) and updates only the targeted structured formula', () => {
    const editorStyle: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'text', text: '记作 \\(x\\)，求 ' },
            { type: 'mathNode', attrs: { latex: 'x' } },
          ],
        }],
      },
      html: '<p>记作 \\(x\\)，求 <span class="math-node" data-latex="x">x</span></p>',
      plainText: '记作 \\(x\\)，求 x',
    }
    const updatedEditor = updateRichContentFormula(editorStyle, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      ordinal: 0,
      sourceLatex: 'x',
    }, 'y')
    expect(updatedEditor?.plainText).toBe('记作 \\(x\\)，求 y')

    const wordStyle: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'text', text: '见 \\(注\\)：当 ' },
            { type: 'mathNode', attrs: { latex: 'x' } },
            { type: 'text', text: ' 与 ' },
            { type: 'mathNode', attrs: { latex: 'x' } },
          ],
        }],
      },
      html: '<p>见 \\(注\\)：当 <span class="math-node" data-latex="x">x</span> 与 <span class="math-node" data-latex="x">x</span></p>',
      plainText: '见 \\(注\\)：当 \\(x\\) 与 \\(x\\)',
    }
    const updatedWord = updateRichContentFormula(wordStyle, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      ordinal: 1,
      sourceLatex: 'x',
    }, 'y')
    expect(updatedWord?.plainText).toBe('见 \\(注\\)：当 \\(x\\) 与 \\(y\\)')
  })

  it('indexes only non-empty formulas on ordinal fallback while still matching empty formulas by nodeId', () => {
    const content: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'mathNode', attrs: { latex: '   ', nodeId: 'empty-formula' } },
            { type: 'mathNode', attrs: { latex: 'x^2', nodeId: 'real-formula' } },
          ],
        }],
      },
      html: '<p><span class="math-node" data-node-id="empty-formula" data-latex="   "></span><span class="math-node" data-node-id="real-formula" data-latex="x^2">x^2</span></p>',
      plainText: 'x^2',
    }

    // 回退按 ordinal=0 索引时跳过前导空白公式，精准命中首个有效公式 x^2
    const byOrdinal = updateRichContentFormula(content, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      ordinal: 0,
      sourceLatex: 'x^2',
    }, 'y^2')
    expect(byOrdinal?.html).toContain('data-node-id="empty-formula" data-latex="   "')
    expect(byOrdinal?.html).toContain('data-node-id="real-formula" data-latex="y^2"')
    expect(byOrdinal?.document).toMatchObject({
      content: [{
        content: [
          { attrs: { latex: '   ', nodeId: 'empty-formula' } },
          { attrs: { latex: 'y^2', nodeId: 'real-formula' } },
        ],
      }],
    })

    // 按 nodeId 精确匹配时仍可在全部公式（含空公式）中命中
    const byNodeId = updateRichContentFormula(content, {
      kind: 'paper-formula',
      paperItemId: 'paper-item-1',
      contentSlot: 'stem',
      nodeId: 'empty-formula',
      ordinal: 0,
      sourceLatex: '',
    }, 'z')
    expect(byNodeId?.html).toContain('data-node-id="empty-formula" data-latex="z"')
    expect(byNodeId?.html).toContain('data-node-id="real-formula" data-latex="x^2"')
  })
})

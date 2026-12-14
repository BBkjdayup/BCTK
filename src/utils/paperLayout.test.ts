import { describe, expect, it } from 'vitest'
import type { Paper, Question, QuestionTypeDefinition, RichContent, TemplateLayoutPreview } from '../types/domain'
import {
  createPaperCanvasData,
  createPaperCanvasOptions,
  htmlToSanitizedCanvasElements,
  htmlToSanitizedCanvasElementsWithReport,
  isImageOnlyWrapperHtml,
  normalizeCanvasLatex,
  paperManagedImageResourceIds,
  paperLayoutSourceSignature,
  richContentToCanvasElements,
  stripInheritedCanvasElementColors,
  withCanvasFooterSpacing,
} from './paperLayout'

function paper(): Paper {
  const content = (plainText: string) => ({
    schemaVersion: 2 as const,
    editor: 'tiptap' as const,
    editorVersion: '3.28.0',
    document: {
      type: 'doc',
      content: [{
        type: 'paragraph',
        content: [
          { type: 'text', text: plainText, marks: [{ type: 'bold' }] },
          { type: 'mathNode', attrs: { latex: 'x^2' } },
        ],
      }],
    },
    html: `<p><strong>${plainText}</strong></p>`,
    plainText,
  })
  const question: Question = {
    id: '019f7d00-0000-7000-8000-000000000001',
    type: 'single_choice',
    stem: content('题干'),
    options: [{ id: '019f7d00-0000-7000-8000-000000000002', position: 0, content: content('选项') }],
    answer: content('A'),
    explanation: content('解析'),
    subjectId: '019f7d00-0000-7000-8000-000000000003',
    chapterId: '019f7d00-0000-7000-8000-000000000004',
    subjectName: '数学',
    chapterName: '代数',
    tags: [],
    createdAt: 1,
    updatedAt: 2,
    contentVersion: 3,
  }
  return {
    id: '019f7d00-0000-7000-8000-000000000005',
    title: '测试卷',
    compositionMode: 'manual',
    generationConfig: null,
    status: 'draft',
    items: [{ id: '019f7d00-0000-7000-8000-000000000006', sourceQuestionId: question.id, position: 0, snapshot: question }],
    exportContentMode: 'paper_answers_explanations',
    subjectSummaryText: '数学',
    layout: null,
    rowVersion: 0,
    createdAt: 1,
    updatedAt: 2,
  }
}

describe('paper layout adapter', () => {
  it('maps short inequality aliases to symbols supported by canvas-editor', () => {
    expect(normalizeCanvasLatex('-2\\le m\\le -1')).toBe('-2\\leq m\\leq -1')
    expect(normalizeCanvasLatex('m\\ge 1')).toBe('m\\geq 1')
    expect(normalizeCanvasLatex('m\\leq 2')).toBe('m\\leq 2')
  })

  it('creates editable canvas data with questions, answers, explanations and formulas', () => {
    const data = createPaperCanvasData(paper())
    const text = data.main.map((element) => element.value).join('')

    expect(text).toContain('测试卷')
    expect(text).toContain('一、选择题：本题共1个小题，每小题      分。共      分。')
    expect(text).toContain('参考答案')
    expect(text).toContain('题目解析')
    expect(data.main.some((element) => element.type === 'latex' && element.value === 'x^2')).toBe(true)
    expect(data.main).toEqual(expect.arrayContaining([
      expect.objectContaining({
        type: 'latex',
        imgPreviewDisabled: true,
        imgToolDisabled: true,
        extension: expect.objectContaining({
          kind: 'paper-formula',
          paperItemId: '019f7d00-0000-7000-8000-000000000006',
          contentSlot: 'stem',
          ordinal: 0,
        }),
      }),
    ]))
  })

  it('converts legacy HTML formulas and tables without exposing LaTeX source text', () => {
    const elements = richContentToCanvasElements({
      schemaVersion: 1,
      html: [
        '<p>角度<span class="math-node" data-latex="675^{\\circ}">675^{\\circ}</span>的值</p>',
        '<table><tbody><tr><td>选项</td><td><span class="math-node" data-latex="\\frac{11}{4}\\pi">\\frac{11}{4}\\pi</span></td></tr></tbody></table>',
      ].join(''),
      plainText: '\\(675^{\\circ}\\)的值',
    })
    const nestedElements = elements.flatMap((element) => [
      element,
      ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => cell.value ?? [])),
    ])

    expect(elements.some((element) => element.type === 'table')).toBe(true)
    expect(nestedElements).toEqual(expect.arrayContaining([
      expect.objectContaining({ type: 'latex', value: '675^{\\circ}' }),
      expect.objectContaining({ type: 'latex', value: '\\frac{11}{4}\\pi' }),
    ]))
    expect(nestedElements.map((element) => element.value).join('')).not.toContain('\\(')
  })

  it('keeps Tiptap tables and managed images as real canvas elements', () => {
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
    const content = {
      schemaVersion: 2 as const,
      editor: 'tiptap' as const,
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [
          {
            type: 'table',
            content: [
              {
                type: 'tableRow',
                content: [
                  { type: 'tableCell', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'x' }] }] },
                  { type: 'tableCell', content: [{ type: 'paragraph', content: [{ type: 'mathNode', attrs: { latex: '\\pi' } }] }] },
                ],
              },
              {
                type: 'tableRow',
                content: [
                  { type: 'tableCell', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'y' }] }] },
                  { type: 'tableCell', content: [{ type: 'paragraph' }] },
                ],
              },
            ],
          },
          { type: 'paragraph', content: [{ type: 'image', attrs: { resourceId, width: 458 } }] },
        ],
      },
      html: [
        '<table><tbody>',
        '<tr><td><p>x</p></td><td><p><span class="math-node" data-latex="\\pi">\\pi</span></p></td></tr>',
        '<tr><td><p>y</p></td><td><p></p></td></tr>',
        '</tbody></table>',
        `<p><img data-resource-id="${resourceId}" width="458"></p>`,
      ].join(''),
      plainText: 'x y',
    }
    const source = 'data:image/png;base64,AA=='
    const elements = richContentToCanvasElements(content, new Map([
      [resourceId, { src: source, widthPx: 1839, heightPx: 1339 }],
    ]))
    const table = elements.find((element) => element.type === 'table')
    const image = elements.find((element) => element.type === 'image')
    const nestedElements = table?.trList?.flatMap((row) => row.tdList.flatMap((cell) => cell.value)) ?? []

    expect(table?.trList).toHaveLength(2)
    expect(table?.trList?.[0]?.tdList).toHaveLength(2)
    expect(nestedElements).toEqual(expect.arrayContaining([
      expect.objectContaining({ type: 'latex', value: '\\pi' }),
    ]))
    expect(image).toEqual(expect.objectContaining({
      type: 'image',
      value: source,
      width: 458,
      height: 333,
    }))
  })

  it('fits saved column proportions to a paper page without reducing row minimum heights', () => {
    const elements = richContentToCanvasElements({ schemaVersion: 1, plainText: 'A B', html:
      '<table data-table-width="1200"><colgroup><col style="width: 400px"><col style="width: 800px"></colgroup><tr data-row-min-height="80"><td><p>A</p></td><td><p>B</p></td></tr></table>' })
    const table = elements.find((element) => element.type === 'table')!
    const widths = table.colgroup!.map((column) => column.width)
    expect(widths.reduce((a, b) => a + b)).toBe(650)
    expect(Math.abs(widths[1]! - 2 * widths[0]!)).toBeLessThanOrEqual(2)
    expect(table.trList?.[0]).toMatchObject({ height: 80, minHeight: 80 })
  })

  it('collects managed image identifiers from paper rich content without duplicates', () => {
    const source = paper()
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
    source.items[0]!.snapshot.stem.html = `<p><img data-resource-id="${resourceId}"></p>`
    source.items[0]!.snapshot.stem.document = {
      type: 'doc',
      content: [{ type: 'paragraph', content: [{ type: 'image', attrs: { resourceId } }] }],
    }

    expect(paperManagedImageResourceIds(source)).toEqual([resourceId])
  })

  it('recognizes inline formulas from legacy plain text when HTML is unavailable', () => {
    const elements = richContentToCanvasElements({
      schemaVersion: 1,
      html: '',
      plainText: '已知\\(x^2+y^2=1\\)，求半径',
    })

    expect(elements).toEqual([
      expect.objectContaining({ value: '已知' }),
      expect.objectContaining({ type: 'latex', value: 'x^2+y^2=1' }),
      expect.objectContaining({ value: '，求半径' }),
    ])
  })

  it('changes the source signature when the title or question revision changes', () => {
    const source = paper()
    const initial = paperLayoutSourceSignature(source)
    source.title = '新标题'
    expect(paperLayoutSourceSignature(source)).not.toBe(initial)
  })

  it('applies template page settings, static body blocks and saved role styles', () => {
    const hex = (value: string) => [...new TextEncoder().encode(value)]
      .map((byte) => byte.toString(16).padStart(2, '0'))
      .join('')
    const template: TemplateLayoutPreview = {
      templateId: '019f7d00-0000-7000-8000-000000000007',
      templateName: '横向测试模板',
      rowVersion: 1,
      page: {
        widthTwips: 23811,
        heightTwips: 16838,
        marginTopTwips: 720,
        marginRightTwips: 900,
        marginBottomTwips: 1080,
        marginLeftTwips: 1260,
        headerTwips: 560,
        footerTwips: 680,
        columnCount: 2,
        columnGapTwips: 425,
        columnSeparator: true,
        documentGridType: 'lines',
        documentGridLinePitchTwips: 312,
      },
      blocks: [
        {
          kind: 'sideSeal',
          text: '班级 姓名 考号 密封线内不准答题',
          style: null,
          sideSeal: {
            horizontalRelativeFrom: 'column',
            verticalRelativeFrom: 'paragraph',
            horizontalOffsetEmu: -907415,
            verticalOffsetEmu: -862965,
            pageXEmu: -7620,
            pageYEmu: 36830,
            widthEmu: 961390,
            heightEmu: 11428095,
            textDirection: 'vert270',
            lineXEmu: 611741,
            lineWidthEmu: 19050,
            lineDash: 'dash',
            lines: [
              {
                alignment: 'center',
                runs: [
                  { text: 'CLASS', underline: false, sizeHalfPoints: 24 },
                  { text: '              ', underline: true, sizeHalfPoints: 24 },
                  { text: '    NAME', underline: false, sizeHalfPoints: 24 },
                  { text: '                 ', underline: true, sizeHalfPoints: 24 },
                  { text: '    EXAM', underline: false, sizeHalfPoints: 24 },
                  { text: '                   .', underline: true, sizeHalfPoints: 24 },
                ],
              },
              {
                alignment: 'center',
                runs: [
                  {
                    text: 'A              B              C              D              E              F              G              H',
                    underline: false,
                    sizeHalfPoints: null,
                  },
                ],
              },
            ],
          },
        },
        { kind: 'static', text: '学校：第一中学', style: null },
        { kind: 'title', text: '', style: null },
        { kind: 'questions', text: '', style: null },
      ],
      fontTheme: {
        majorLatin: 'Calibri Light',
        majorEastAsia: '宋体',
        minorLatin: 'Calibri',
        minorEastAsia: '宋体',
      },
      pageNumberFormat: '第 {pageNo} 页，共 {pageCount} 页',
      styleProfile: {
        schemaVersion: 1,
        sourceRange: null,
        roles: {
          title: {
            sourceParagraphIndex: 1,
            paragraphProperties: hex('<w:pPr><w:jc w:val="center"/></w:pPr>'),
            runProperties: hex('<w:rPr><w:rFonts w:eastAsia="宋体"/><w:b/><w:sz w:val="40"/></w:rPr>'),
          },
          sectionHeading: {
            sourceParagraphIndex: 2,
            paragraphProperties: hex('<w:pPr><w:spacing w:line="360" w:lineRule="auto"/><w:ind w:left="422" w:hanging="482"/><w:jc w:val="left"/></w:pPr>'),
            runProperties: hex('<w:rPr><w:rFonts w:eastAsiaTheme="minorEastAsia"/><w:b/><w:sz w:val="24"/></w:rPr>'),
          },
          question: {
            sourceParagraphIndex: 3,
            paragraphProperties: hex('<w:pPr><w:spacing w:line="240" w:lineRule="auto"/></w:pPr>'),
            runProperties: hex('<w:rPr><w:rFonts w:eastAsiaTheme="minorEastAsia"/><w:sz w:val="21"/></w:rPr>'),
          },
          option: {
            sourceParagraphIndex: 4,
            paragraphProperties: hex('<w:pPr><w:spacing w:line="240" w:lineRule="auto"/></w:pPr>'),
            runProperties: hex('<w:rPr><w:rFonts w:eastAsiaTheme="minorEastAsia"/><w:sz w:val="24"/></w:rPr>'),
          },
        },
      },
    }
    const source = paper()
    source.preferredTemplateId = template.templateId
    source.exportContentMode = 'paper_only'
    source.items.push({
      ...source.items[0]!,
      id: '019f7d00-0000-7000-8000-000000000008',
      position: 1,
    })
    const data = createPaperCanvasData(source, template)
    const options = createPaperCanvasOptions(template)
    const text = data.main.map((element) => element.value).join('')

    expect(text.indexOf('学校：第一中学')).toBeLessThan(text.indexOf('测试卷'))
    expect(text.indexOf('测试卷')).toBeLessThan(text.indexOf('一、选择题'))
    const sideSeal = data.main.find((element) => (
      element.type === 'image'
      && element.imgDisplay === 'float-top'
      && element.imgFloatPosition?.pageNo === 0
    ))
    expect(sideSeal).toBeDefined()
    const sideSealSvg = decodeURIComponent(sideSeal?.value ?? '')
    expect(sideSealSvg).not.toContain('fill="white"')
    expect(sideSealSvg).toContain('rotate(-90)')
    expect(sideSealSvg).toContain('text-anchor="middle"')
    expect(sideSealSvg).toContain('599.90) rotate(-90)')
    expect(sideSealSvg).toContain('text-decoration="underline"')
    // rotate(-90) paints the first run from the bottom upward, matching Word:
    // CLASS is at the bottom, NAME in the middle and EXAM at the top.
    expect(sideSealSvg.indexOf('CLASS')).toBeLessThan(sideSealSvg.indexOf('NAME'))
    expect(sideSealSvg.indexOf('NAME')).toBeLessThan(sideSealSvg.indexOf('EXAM'))
    expect(sideSealSvg).toContain('A              B              C')
    expect(sideSeal?.width).toBeCloseTo(100.93, 1)
    expect(sideSeal?.height).toBeCloseTo(1199.8, 1)
    expect(sideSeal?.imgFloatPosition?.x).toBeCloseTo(-0.8, 1)
    expect(sideSeal?.imgFloatPosition?.y).toBeCloseTo(3.87, 1)
    const sealIndex = data.main.indexOf(sideSeal!)
    // 密封线后的占位换行符归属下一段（学校：第一中学，无显式行距），不应残留 rowMargin: 0（R-16）
    expect(data.main[sealIndex + 1]).toMatchObject({ value: '\n', size: 1, rowFlex: 'left' })
    expect(data.main[sealIndex + 1]?.rowMargin).toBeUndefined()
    expect(data.main.some((element) => (
      element.value === '测试卷'
      && element.font === '宋体'
      && element.size === 27
      && element.rowFlex === 'center'
    ))).toBe(true)
    const headingIndex = data.main.findIndex((element) => element.value.startsWith('一、选择题'))
    expect(data.main[headingIndex]).toMatchObject({
      rowFlex: 'left',
      bold: true,
      size: 16,
      rowMargin: 0.5,
    })
    expect(data.main[headingIndex - 1]).toMatchObject({
      value: '\n',
      rowFlex: 'left',
      rowMargin: 0.5,
    })
    expect(text).toContain('2. 题干')
    expect(text).not.toContain('\n\n')
    expect(data.main.some((element) => (
      element.value === '1. '
      && element.font === '宋体'
      && Math.abs((element.rowMargin ?? 0) - 0.425) < 0.001
    ))).toBe(true)
    expect(data.main.some((element) => (
      element.value.startsWith('    A. ')
      && Math.abs((element.rowMargin ?? 0) - 0.3) < 0.001
    ))).toBe(true)
    expect(options.width).toBeLessThan(options.height as number)
    expect(options.defaultFont).toBe('宋体')
    expect(options.defaultSize).toBe(14)
    expect(options.defaultRowMargin).toBeCloseTo(0.425)
    expect(options.paperDirection).toBe('horizontal')
    expect(options.column?.count).toBe(2)
    expect(options.column?.gap).toBe(28)
    expect(options.pageNumber?.format).toBe('第 {pageNo} 页，共 {pageCount} 页')
    expect(options.pageNumber).toMatchObject({ disabled: false, size: 12, bottom: 45 })
    expect(options.footer?.bottom).toBe(45)
    const withFooter = withCanvasFooterSpacing(options, [{ value: '班级\n姓名' }])
    expect(withFooter.footer?.bottom).toBe(61)
    expect(withCanvasFooterSpacing(withFooter, [{ value: '考号' }])).toBe(withFooter)
    expect(withCanvasFooterSpacing(withFooter, [{ value: '\n\u200b' }])).toEqual(options)

    const countOnly = createPaperCanvasOptions({
      ...template,
      page: { ...template.page, footerTwips: 0 },
      pageNumberFormat: '共 {pageCount} 页',
    })
    expect(countOnly.pageNumber).toMatchObject({ bottom: 12, format: '共 {pageCount} 页' })
    expect(withCanvasFooterSpacing(countOnly, [{ value: '班级' }]).footer?.bottom).toBe(28)

    const unnumbered = createPaperCanvasOptions({ ...template, pageNumberFormat: null })
    expect(unnumbered.pageNumber?.disabled).toBe(true)
    expect(unnumbered.footer?.bottom).toBe(45)
    expect(withCanvasFooterSpacing(unnumbered, [{ value: '班级' }])).toBe(unnumbered)
  })

  it('changes the source signature when the selected template changes', () => {
    const source = paper()
    const initial = paperLayoutSourceSignature(source)
    source.preferredTemplateId = '019f7d00-0000-7000-8000-000000000007'
    expect(paperLayoutSourceSignature(source)).not.toBe(initial)
  })

  it('uses a user-created type name in the editable paper preview', () => {
    const source = paper()
    const customCode = 'custom_0123456789abcdef0123456789abcdef'
    source.items[0]!.snapshot.type = customCode
    const definition: QuestionTypeDefinition = {
      code: customCode,
      name: '判断题',
      behavior: 'open_response',
      aliases: ['是非题'],
      defaultOptions: [],
      isBuiltin: false,
      isEnabled: true,
      sortOrder: 70,
      questionCount: 1,
      paperItemCount: 1,
      createdAt: 1,
      updatedAt: 1,
    }
    const text = createPaperCanvasData(source, null, undefined, [definition])
      .main.map((element) => element.value).join('')
    expect(text).toContain('一、判断题：本题共1个小题')
  })

  it('builds one canonical layout for a 200-question paper', () => {
    const source = paper()
    const item = source.items[0]!
    source.exportContentMode = 'paper_only'
    source.items = Array.from({ length: 200 }, (_, index) => ({
      ...item,
      id: `paper-item-${index + 1}`,
      position: index,
    }))

    const data = createPaperCanvasData(source)
    const text = data.main.map((element) => element.value).join('')

    expect(text).toContain('本题共200个小题')
    expect(text).toContain('200. 题干')
  })

  it('strips inherited dark-theme body color across images, tables, lists, and schemaVersion 1 HTML while keeping explicit colors', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    try {
      const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bd'
      const collectAllElements = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
        list.flatMap((element) => [
          element,
          ...(element.valueList ? collectAllElements(element.valueList) : []),
          ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAllElements(cell.value ?? []))),
          ...(element.control?.value ? collectAllElements(element.control.value) : []),
        ])
      )

      const schemaV1Elements = richContentToCanvasElements({
        schemaVersion: 1,
        html: [
          '<p>默认段落文字<span style="color:#dc2626">红色标注</span></p>',
          '<ul><li>无序列表项</li><li><span style="color:#dc2626">列表红字</span></li></ul>',
          '<table><tbody><tr><td><p>单元格默认字</p></td><td><p><span style="color:#dc2626">单元格红字</span></p></td></tr></tbody></table>',
        ].join(''),
        plainText: '默认段落文字红色标注',
      })

      const schemaV2WithImageElements = richContentToCanvasElements({
        schemaVersion: 2,
        editor: 'tiptap',
        editorVersion: '3.28.0',
        document: { type: 'doc', content: [] },
        html: `<p>含图片题干<span style="color:#dc2626">重点</span></p><p><img data-resource-id="${resourceId}" width="120"></p>`,
        plainText: '含图片题干重点',
      }, new Map([[resourceId, { src: 'data:image/png;base64,AA==', widthPx: 120, heightPx: 80 }]]))

      const allElements = [
        ...collectAllElements(schemaV1Elements),
        ...collectAllElements(schemaV2WithImageElements),
      ]

      const textElements = allElements.filter((item) => item.value.trim().length > 0 && item.type !== 'image')
      expect(textElements.some((item) => item.value.includes('默认段落文字'))).toBe(true)
      expect(textElements.some((item) => item.value.includes('无序列表项'))).toBe(true)
      expect(textElements.some((item) => item.value.includes('单元格默认字'))).toBe(true)
      expect(textElements.some((item) => item.value.includes('含图片题干'))).toBe(true)

      for (const item of allElements) {
        expect(item.color?.replace(/\s+/g, '')).not.toBe('rgb(238,242,249)')
      }
      expect(textElements.find((item) => item.value.includes('默认段落文字'))?.color).toBeUndefined()
      expect(textElements.find((item) => item.value.includes('无序列表项'))?.color).toBeUndefined()
      expect(textElements.find((item) => item.value.includes('单元格默认字'))?.color).toBeUndefined()
      expect(textElements.find((item) => item.value.includes('含图片题干'))?.color).toBeUndefined()

      const redElements = textElements.filter((item) => (
        item.value.includes('红色标注')
        || item.value.includes('列表红字')
        || item.value.includes('单元格红字')
        || item.value.includes('重点')
      ))
      expect(redElements).toHaveLength(4)
      for (const item of redElements) {
        expect(item.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      }

      const controlSanitized = stripInheritedCanvasElementColors([{
        value: '',
        control: {
          type: 'text' as never,
          value: [
            { value: '控件默认文字', color: 'rgb(238, 242, 249)' },
            { value: '控件红字', color: '#dc2626' },
          ],
        },
      }])
      expect(controlSanitized[0]?.control?.value?.[0]?.color).toBeUndefined()
      expect(controlSanitized[0]?.control?.value?.[1]?.color).toBe('#dc2626')

      const pasted = htmlToSanitizedCanvasElements(
        '<p><span style="color: rgb(238, 242, 249)">暗色复制文字</span><span style="color:#dc2626">保留红色</span></p>',
      )
      expect(pasted.find((item) => item.value.includes('暗色复制文字'))?.color).toBeUndefined()
      expect(pasted.find((item) => item.value.includes('保留红色'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('sanitizes malicious clipboard HTML to block XSS handlers, dangerous protocols, and BLOCK injection', () => {
    const xssFlag = '__tkupClipboardXssTriggered'
    Reflect.deleteProperty(window, xssFlag)
    const anchorInnerTextDescriptor = Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, 'innerText')
    // jsdom 默认未实现 innerText，临时补充以完整覆盖 canvas-editor 的 <a href> 转换分支
    if (!anchorInnerTextDescriptor) {
      Object.defineProperty(HTMLAnchorElement.prototype, 'innerText', {
        configurable: true,
        get() { return this.textContent ?? '' },
      })
    }
    try {
      const elements = htmlToSanitizedCanvasElements([
        `<img src="x" onerror="window.${xssFlag}=true" width="120" height="80">`,
        `<img src="javascript:alert(1)" onload="window.${xssFlag}=true" width="120" height="80">`,
        `<img src="data:image/svg+xml;base64,PHN2Zy8+" width="120" height="80">`,
        `<svg onload="window.${xssFlag}=true"><circle r="10"/></svg>`,
        '<iframe src="https://evil.example/embed" width="320" height="200"></iframe>',
        '<video src="https://evil.example/video.mp4" width="320" height="200"></video>',
        '<script>window.__tkupClipboardXssTriggered=true</script>',
        '<p onclick="window.__tkupClipboardXssTriggered=true"><a href="javascript:alert(1)">恶意链接</a><a href="vbscript:msgbox(1)">脚本链接</a><a href="data:text/html,<script>alert(1)</script>">数据链接</a><a href="https://example.com">安全链接</a></p>',
        '<p><img src="data:image/png;base64,AA==" width="80" height="40"></p>',
      ].join(''))

      expect(Reflect.get(window, xssFlag)).toBeUndefined()
      expect(elements.some((item) => item.type === 'block')).toBe(false)
      expect(elements.some((item) => item.type === 'image' && item.value !== 'data:image/png;base64,AA==')).toBe(false)
      expect(elements.some((item) => item.type === 'image' && item.value === 'data:image/png;base64,AA==')).toBe(true)

      const hyperlinks = elements.filter((item) => item.type === 'hyperlink')
      expect(hyperlinks).toHaveLength(1)
      expect(hyperlinks[0]?.url).toBe('https://example.com/')
      expect(hyperlinks[0]?.valueList?.map((item) => item.value).join('')).toBe('安全链接')
      const plain = elements.map((item) => item.value).join('')
      expect(plain).toContain('恶意链接')
      expect(plain).toContain('脚本链接')
      expect(plain).toContain('数据链接')
    } finally {
      if (!anchorInnerTextDescriptor) {
        Reflect.deleteProperty(HTMLAnchorElement.prototype, 'innerText')
      }
      Reflect.deleteProperty(window, xssFlag)
    }
  })

  it('strips dark surface highlights and low-contrast light text on clipboard paste while keeping readable colors', () => {
    const pasted = htmlToSanitizedCanvasElements([
      '<p><span style="background-color:#131a27;color:#eef2f9">暗色编辑器复制</span></p>',
      '<p><span style="background-color:#111827">深底默认字</span></p>',
      '<p><span style="color:#c2cde0">浅灰次级字</span><span style="color:#8c9bb3">暗色弱字</span></p>',
      '<p><span style="background-color:#ffff00;color:#dc2626">黄底红字标注</span></p>',
    ].join(''))

    const fromDarkEditor = pasted.find((item) => item.value.includes('暗色编辑器复制'))
    expect(fromDarkEditor?.highlight).toBeUndefined()
    expect(fromDarkEditor?.color).toBeUndefined()

    const darkBgDefaultText = pasted.find((item) => item.value.includes('深底默认字'))
    expect(darkBgDefaultText?.highlight).toBeUndefined()
    expect(darkBgDefaultText?.color).toBeUndefined()

    expect(pasted.find((item) => item.value.includes('浅灰次级字'))?.color).toBeUndefined()
    expect(pasted.find((item) => item.value.includes('暗色弱字'))?.color).toBeUndefined()

    const highlightedRed = pasted.find((item) => item.value.includes('黄底红字标注'))
    expect(highlightedRed?.highlight?.replace(/\s+/g, '')).toBe('rgb(255,255,0)')
    expect(highlightedRed?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
  })

  it('blocks color keyword inheritance (inherit/currentColor/unset) and dark body leaks inside headings, lists, and table cells', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    try {
      const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
        list.flatMap((element) => [
          element,
          ...(element.valueList ? collectAll(element.valueList) : []),
          ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
          ...(element.control?.value ? collectAll(element.control.value) : []),
        ])
      )

      const keywordHtml = [
        '<p><span style="color:inherit">A</span><span style="color:currentColor">B</span><span style="color:unset">C</span> 普通正文</p>',
        '<h1><span style="color:inherit">标题</span></h1>',
        '<ul><li>列表单元</li></ul>',
        '<table><tbody><tr><th>表头</th><td>单元</td></tr></tbody></table>',
      ].join('')

      const legacyAll = collectAll(richContentToCanvasElements({
        schemaVersion: 1,
        html: keywordHtml,
        plainText: 'ABC 普通正文',
      }))
      const pasteAll = collectAll(htmlToSanitizedCanvasElements(keywordHtml))

      for (const item of [...legacyAll, ...pasteAll]) {
        expect(item.color).toBeUndefined()
      }
      expect(legacyAll.some((item) => item.value.includes('单元'))).toBe(true)
      expect(pasteAll.some((item) => item.value.includes('单元'))).toBe(true)

      // 题库历史内容若显式指定与 body 同值的亮色，哨兵基准色仍能精确隔离默认正文并保留显式颜色
      const explicitSameAsBody = collectAll(richContentToCanvasElements({
        schemaVersion: 1,
        html: '<p><span style="color: rgb(238, 242, 249)">显式亮字</span>默认正文</p>',
        plainText: '显式亮字默认正文',
      }))
      expect(explicitSameAsBody.find((item) => item.value.includes('默认正文'))?.color).toBeUndefined()
      expect(explicitSameAsBody.find((item) => item.value.includes('显式亮字'))?.color?.replace(/\s+/g, '')).toBe('rgb(238,242,249)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('detects image-only wrapper HTML versus mixed text and image HTML', () => {
    expect(isImageOnlyWrapperHtml('<meta charset="utf-8"><img src="https://example.com/a.png">')).toBe(true)
    expect(isImageOnlyWrapperHtml('<div>  <img src="file:///tmp/a.png"> </div>')).toBe(true)
    expect(isImageOnlyWrapperHtml('<p>题目正文：<img src="https://example.com/a.png"></p>')).toBe(false)
    expect(isImageOnlyWrapperHtml('<p>纯正文</p>')).toBe(false)
    expect(isImageOnlyWrapperHtml('第一段</div><div>第二段</div>')).toBe(false)
    expect(isImageOnlyWrapperHtml('</div><div>后段正文</div>')).toBe(false)
  })

  it('does not truncate text, images, or tables when external HTML contains stray closing div tags', () => {
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943be'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )

    const splitText = htmlToSanitizedCanvasElements('第一段</div><div>第二段</div>')
    const joinedText = splitText.map((item) => item.value).join('')
    expect(joinedText).toContain('第一段')
    expect(joinedText).toContain('第二段')

    const strayBeforeImage = htmlToSanitizedCanvasElements(
      '</div><p>正文</p><img src="data:image/png;base64,AA==" width="80" height="40">',
    )
    expect(strayBeforeImage.map((item) => item.value).join('')).toContain('正文')
    expect(strayBeforeImage.some((item) => item.type === 'image' && item.value === 'data:image/png;base64,AA==')).toBe(true)

    const strayBeforeTablePaste = collectAll(htmlToSanitizedCanvasElements('</div><table><tr><td>表格</td></tr></table>'))
    expect(strayBeforeTablePaste.some((item) => item.type === 'table')).toBe(true)
    expect(strayBeforeTablePaste.some((item) => item.value.includes('表格'))).toBe(true)

    const strayBeforeTableRich = collectAll(richContentToCanvasElements({
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: { type: 'doc', content: [] },
      html: '</div><table><tr><td>表格内容</td></tr></table>',
      plainText: '表格内容',
    }))
    expect(strayBeforeTableRich.some((item) => item.type === 'table')).toBe(true)
    expect(strayBeforeTableRich.some((item) => item.value.includes('表格内容'))).toBe(true)

    const strayBeforeManagedImage = collectAll(richContentToCanvasElements({
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: { type: 'doc', content: [] },
      html: `</div><p>题干正文</p><img data-resource-id="${resourceId}" width="90">`,
      plainText: '题干正文',
    }, new Map([[resourceId, { src: 'data:image/png;base64,AA==', widthPx: 90, heightPx: 60 }]])))
    expect(strayBeforeManagedImage.some((item) => item.value.includes('题干正文'))).toBe(true)
    expect(strayBeforeManagedImage.some((item) => item.type === 'image' && item.value === 'data:image/png;base64,AA==')).toBe(true)
  })

  it('blocks obfuscated CSS escapes, unclosed comments, dangerous attributes/tags, malformed links, and sanitizes legacyHtmlElements safely', () => {
    const xssFlag = '__tkupLegacyAndCssXss'
    Reflect.deleteProperty(window, xssFlag)
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const anchorInnerTextDescriptor = Object.getOwnPropertyDescriptor(HTMLAnchorElement.prototype, 'innerText')
    if (!anchorInnerTextDescriptor) {
      Object.defineProperty(HTMLAnchorElement.prototype, 'innerText', {
        configurable: true,
        get() { return this.textContent ?? '' },
      })
    }
    try {
      // 1. 剪贴板 CSS 转义（\75rl / u\72l / c\6flor: inherit）、未闭合 /*、裸 \、危险标签与危险属性及 http:javascript: 链接拦截
      const pasted = htmlToSanitizedCanvasElements([
        '<p><span style="c\\6flor: inherit; background: \\75rl(https://evil.test/a.png)">转义继承字</span></p>',
        '<p><span style="background: u\\72l(https://evil.test/b.png); color: #dc2626">保留红字</span></p>',
        '<p><span style="color: #dc2626; /* unclosed comment">未闭合注释字</span></p>',
        '<p><span style="color: #dc2626\\">裸反斜杠字</span></p>',
        '<picture><source srcset="https://evil.test/track.webp"><img src="https://evil.test/fallback.png"></picture>',
        '<form action="https://evil.test/post"><p>表单内文本</p></form>',
        '<p background="https://evil.test/bg.png"><img src="data:image/png;base64,AA==" srcset="https://evil.test/high.png 2x" width="60" height="40"></p>',
        '<p><a href="http:javascript:alert(1)" ping="https://evil.test/ping" xlink:href="javascript:alert(1)">畸形协议链</a><a href="https://safe.example/doc">合法链接</a></p>',
      ].join(''))

      expect(pasted.find((item) => item.value.includes('转义继承字'))?.color).toBeUndefined()
      expect(pasted.find((item) => item.value.includes('保留红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      expect(pasted.find((item) => item.value.includes('未闭合注释字'))?.color).toBeUndefined()
      expect(pasted.find((item) => item.value.includes('裸反斜杠字'))?.color).toBeUndefined()
      expect(pasted.some((item) => item.value.includes('表单内文本'))).toBe(false)
      expect(pasted.some((item) => item.type === 'image' && item.value.includes('evil.test'))).toBe(false)
      expect(pasted.some((item) => item.type === 'image' && item.value === 'data:image/png;base64,AA==')).toBe(true)

      const pastedLinks = pasted.filter((item) => item.type === 'hyperlink')
      expect(pastedLinks).toHaveLength(1)
      expect(pastedLinks[0]?.url).toBe('https://safe.example/doc')
      expect(pasted.map((item) => item.value).join('')).toContain('畸形协议链')

      // 2. legacyHtmlElements（richContentToCanvasElements）同步剥离 onerror/javascript:/危险 CSS/危险标签与属性，同时保留受管图片和表格列宽
      const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bf'
      const legacyElements = richContentToCanvasElements({
        schemaVersion: 1,
        html: [
          `<p onclick="window.${xssFlag}=true"><a href="javascript:alert(1)">危险旧链</a><a href="http:javascript:alert(1)">伪协议旧链</a><a href="https://safe.example/legacy">安全旧链</a></p>`,
          `<p><span style="c\\6flor: inherit; background: u\\72l(https://evil.test/legacy.png)">旧转义字</span><span style="color:#dc2626">旧显式红字</span></p>`,
          `<p><img src="x" onerror="window.${xssFlag}=true" srcset="https://evil.test/s.png"><img data-resource-id="${resourceId}" onerror="window.${xssFlag}=true" width="120"></p>`,
          '<picture><source srcset="https://evil.test/p.png"><img src="https://evil.test/p2.png"></picture>',
          '<table data-table-width="320" background="https://evil.test/t.png"><colgroup><col style="width:120px"><col style="width:200px"></colgroup><tbody><tr><td style="text-align:center; background: \\75rl(https://evil.test/td.png)">左列</td><td>右列</td></tr></tbody></table>',
        ].join(''),
        plainText: '旧内容',
      }, new Map([[resourceId, { src: 'data:image/png;base64,BB==', widthPx: 120, heightPx: 60 }]]))

      expect(Reflect.get(window, xssFlag)).toBeUndefined()
      expect(legacyElements.find((item) => item.value.includes('旧转义字'))?.color).toBeUndefined()
      expect(legacyElements.find((item) => item.value.includes('旧显式红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      expect(legacyElements.some((item) => item.type === 'image' && item.value === 'data:image/png;base64,BB==')).toBe(true)
      expect(legacyElements.some((item) => item.type === 'image' && item.value.includes('evil.test'))).toBe(false)

      const legacyLinks = legacyElements.filter((item) => item.type === 'hyperlink')
      expect(legacyLinks).toHaveLength(1)
      expect(legacyLinks[0]?.url).toBe('https://safe.example/legacy')
      const legacyTable = legacyElements.find((item) => item.type === 'table')
      expect(legacyTable?.colgroup).toEqual([{ width: 120 }, { width: 200 }])
    } finally {
      document.body.style.color = previousColor
      if (!anchorInnerTextDescriptor) {
        Reflect.deleteProperty(HTMLAnchorElement.prototype, 'innerText')
      }
      Reflect.deleteProperty(window, xssFlag)
    }
  })

  it('preserves bare table fragments, full-document body styles, strips title/form tags, and hardens CSS parsing', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    try {
      // 1. 裸表格片段：<tr>、<td>、带 StartFragment 注释的 <tr> 均完整保留为表格结构
      for (const [fragment, expectedCells] of [
        ['<tr><td>A</td><td>B</td></tr>', ['A', 'B']],
        ['<td>A</td><td>B</td>', ['A', 'B']],
        ['<!--StartFragment--><tr><td>X</td><td>Y</td></tr><!--EndFragment-->', ['X', 'Y']],
        ['</div><tr><td>逃逸后表格</td><td>第二列</td></tr>', ['逃逸后表格', '第二列']],
      ] as const) {
        const pasted = htmlToSanitizedCanvasElements(fragment)
        const table = pasted.find((item) => item.type === 'table')
        expect(table, `clipboard fragment should produce table: ${fragment}`).toBeDefined()
        const all = collectAll(pasted)
        for (const text of expectedCells) {
          expect(all.some((item) => item.value.includes(text))).toBe(true)
        }
        expect(isImageOnlyWrapperHtml(fragment)).toBe(false)

        const legacy = richContentToCanvasElements({
          schemaVersion: 1,
          html: fragment,
          plainText: expectedCells.join(' '),
        })
        expect(legacy.some((item) => item.type === 'table')).toBe(true)
      }

      // 2. 完整文档 <body style="color: #dc2626"> 安全继承字色到正文；危险样式与关键字被拦截
      const bodyColored = htmlToSanitizedCanvasElements('<body style="color: #dc2626"><p>红字正文</p></body>')
      expect(bodyColored.find((item) => item.value.includes('红字正文'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')

      const bodyKeyword = htmlToSanitizedCanvasElements(
        '<body style="color: inherit ! important; background: url(https://evil.test/bg.png)"><p>默认印刷正文</p></body>',
      )
      expect(bodyKeyword.find((item) => item.value.includes('默认印刷正文'))?.color).toBeUndefined()

      // 3. 剥离 title、textarea、select、button、input、xmp 等危险/表单标签，仅保留正文
      const strippedTags = htmlToSanitizedCanvasElements(
        '<p>题干</p><title>隐藏标题</title><textarea>草稿</textarea><select><option>下拉项</option></select><button>提交</button><input value="x"><xmp>旧块</xmp>',
      )
      const joinedText = strippedTags.map((item) => item.value).join('')
      expect(joinedText).toContain('题干')
      expect(joinedText).not.toContain('隐藏标题')
      expect(joinedText).not.toContain('草稿')
      expect(joinedText).not.toContain('下拉项')
      expect(joinedText).not.toContain('提交')
      expect(joinedText).not.toContain('旧块')

      // 4. CSS 净化：引号内分号不截断后续 color；image()/-moz-element() 被拦截；inherit ! important 被剥离；非白名单属性剔除
      const cssCases = htmlToSanitizedCanvasElements([
        `<p><span style="font-family: 'A; B'; color: #dc2626">带分号字体红字</span></p>`,
        `<p><span style="font-family: '未闭合引号; color: #dc2626">未闭合引号默认字</span></p>`,
        '<p><span style="color: inherit ! important">空格感叹号继承字</span></p>',
        '<p><span style="background: image(https://evil.test/a.png); color: #dc2626">拦截图函数</span></p>',
        '<p><span style="background: -moz-element(#x); position: fixed; z-index: 9999; color: #16a34a">拦截元素函数</span></p>',
      ].join(''))
      expect(cssCases.find((item) => item.value.includes('带分号字体红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      expect(cssCases.find((item) => item.value.includes('未闭合引号默认字'))?.color).toBeUndefined()
      expect(cssCases.find((item) => item.value.includes('空格感叹号继承字'))?.color).toBeUndefined()
      expect(cssCases.find((item) => item.value.includes('拦截图函数'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      expect(cssCases.find((item) => item.value.includes('拦截元素函数'))?.color?.replace(/\s+/g, '')).toBe('rgb(22,163,74)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('uses lexical <body> detection and detached table auto-wrapping across all 7 real-world table fragment edge cases', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    try {
      // 反例 1-4：注释、属性值、<style> 中的假 <body>，以及真实 <html><body><!--StartFragment--> 内的裸 <tr>
      for (const html of [
        '<!-- <body> --><tr><td>A</td><td>B</td></tr>',
        '<td title="<body>">A</td><td>B</td>',
        '<style>/* <body> */</style><tr><td>A</td><td>B</td></tr>',
        '<html><body><!--StartFragment--><tr><td>A</td><td>B</td></tr><!--EndFragment--></body></html>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const table = pasted.find((item) => item.type === 'table')
        expect(table, `should preserve table for: ${html}`).toBeDefined()
        expect(rowTexts(table)).toEqual([['A', 'B']])
        expect(isImageOnlyWrapperHtml(html)).toBe(false)

        const legacy = richContentToCanvasElements({ schemaVersion: 1, html, plainText: 'A B' })
        expect(rowTexts(legacy.find((item) => item.type === 'table'))).toEqual([['A', 'B']])
      }

      // 反例 5：非表格前置段落 + 裸 <tr>
      const headingThenRow = htmlToSanitizedCanvasElements('<p>标题</p><tr><td>A</td><td>B</td></tr>')
      expect(headingThenRow.some((item) => item.value.includes('标题'))).toBe(true)
      expect(rowTexts(headingThenRow.find((item) => item.type === 'table'))).toEqual([['A', 'B']])

      // 反例 6：裸 <td> 后接裸 <tr> 必须保持 2 行，绝不合并为 1 行
      const cellThenRow = htmlToSanitizedCanvasElements('<td>A</td><tr><td>B</td></tr>')
      const twoRowTable = cellThenRow.find((item) => item.type === 'table')
      expect(twoRowTable?.trList).toHaveLength(2)
      expect(rowTexts(twoRowTable)).toEqual([['A'], ['B']])

      // 反例 7：裸 <col> 后接裸 <tr>，正文 A 不蒸发且保留表格
      const colThenRow = htmlToSanitizedCanvasElements('<col width="100"><tr><td>A</td></tr>')
      const colTable = colThenRow.find((item) => item.type === 'table')
      expect(colTable).toBeDefined()
      expect(rowTexts(colTable)).toEqual([['A']])

      // 真实 <body style="color: #dc2626"> 含裸表格与游离 </div> 时同时保留样式迁移与表格结构
      const styledBodyTable = htmlToSanitizedCanvasElements(
        '<html><body style="color: #dc2626"></div><tr><td>红字单元格</td></tr></body></html>',
      )
      const styledTable = styledBodyTable.find((item) => item.type === 'table')
      expect(rowTexts(styledTable)).toEqual([['红字单元格']])
      const redCellItem = collectAll(styledBodyTable).find((item) => item.value.includes('红字单元格'))
      expect(redCellItem?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('blocks decoded unbalanced CSS parentheses and square brackets while preserving rgb/rgba/calc in clipboard HTML', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    try {
      const elements = htmlToSanitizedCanvasElements([
        '<p><span style="color: rgb\\28 255, 0, 0">转义未闭合rgb</span></p>',
        '<p><span style="color: red\\28">转义尾部括号</span></p>',
        '<p><span style="color: [a">方括号非法值</span></p>',
        '<p><span style="color: #dc2626; background-color: [a">混入方括号整串丢弃</span></p>',
        '<p><span style="color: rgb(220, 38, 38)">合法rgb红字</span></p>',
        '<p><span style="color: rgba(37, 99, 235, 0.9); background-color: rgba(255, 255, 0, 0.8); text-indent: calc(1em + 4px)">合法rgba与calc</span></p>',
      ].join(''))

      expect(elements.find((item) => item.value.includes('转义未闭合rgb'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('转义尾部括号'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('方括号非法值'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('混入方括号整串丢弃'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('合法rgb红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      const rgbaAndCalc = elements.find((item) => item.value.includes('合法rgba与calc'))
      expect(rgbaAndCalc?.color?.replace(/\s+/g, '')).toMatch(/^rgba?\(37,99,235/)
      expect(rgbaAndCalc?.highlight?.replace(/\s+/g, '')).toMatch(/^rgba?\(255,255,0/)
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('closes synthetic detached tables before trailing content when tbody/tr/colgroup closing tags are omitted', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )
    const topLevelOrder = (list: ReturnType<typeof richContentToCanvasElements>) => (
      list.map((item) => (item.type === 'table' ? '[TABLE]' : item.value)).join('')
    )

    try {
      // 反例 1：省略 </tbody> 后接块级段落，正文顺序不得因 Foster Parenting 倒置
      const omitTbody = htmlToSanitizedCanvasElements('<tbody><tr><td>A</td></tr><p>后续段落</p>')
      const omitTbodyTableIdx = omitTbody.findIndex((item) => item.type === 'table')
      const omitTbodyParaIdx = omitTbody.findIndex((item) => item.value.includes('后续段落'))
      expect(omitTbodyTableIdx).toBeGreaterThanOrEqual(0)
      expect(omitTbodyParaIdx).toBeGreaterThan(omitTbodyTableIdx)
      expect(rowTexts(omitTbody[omitTbodyTableIdx])).toEqual([['A']])

      // 反例 2：省略 </tr> 后接块级段落
      const omitTr = htmlToSanitizedCanvasElements('<tr><td>A</td><td>B</td><p>后续段落</p>')
      const omitTrTableIdx = omitTr.findIndex((item) => item.type === 'table')
      const omitTrParaIdx = omitTr.findIndex((item) => item.value.includes('后续段落'))
      expect(omitTrTableIdx).toBeGreaterThanOrEqual(0)
      expect(omitTrParaIdx).toBeGreaterThan(omitTrTableIdx)
      expect(rowTexts(omitTr[omitTrTableIdx])).toEqual([['A', 'B']])

      // 反例 3：表间说明两侧的独立裸表格不得被合并，顺序保持 表1 -> 表间说明 -> 表2
      const twoTables = htmlToSanitizedCanvasElements(
        '<tbody><tr><td>表1</td></tr><p>表间说明</p><tr><td>表2</td></tr>',
      )
      const tableIndices = twoTables
        .map((item, index) => (item.type === 'table' ? index : -1))
        .filter((index) => index >= 0)
      const middleTextIdx = twoTables.findIndex((item) => item.value.includes('表间说明'))
      expect(tableIndices).toHaveLength(2)
      expect(middleTextIdx).toBeGreaterThan(tableIndices[0]!)
      expect(tableIndices[1]!).toBeGreaterThan(middleTextIdx)
      expect(rowTexts(twoTables[tableIndices[0]!])).toEqual([['表1']])
      expect(rowTexts(twoTables[tableIndices[1]!])).toEqual([['表2']])

      // 反例 4：带样式的完整 <body> 内省略 </tbody>，顺序不倒置且继承字色正确保留
      const styledBodyOmitTbody = htmlToSanitizedCanvasElements(
        '<body style="color: #dc2626"><tbody><tr><td>A</td></tr><p>后段</p></body>',
      )
      const styledTableIdx = styledBodyOmitTbody.findIndex((item) => item.type === 'table')
      const styledAfterIdx = styledBodyOmitTbody.findIndex((item) => item.value.includes('后段'))
      expect(styledTableIdx).toBeGreaterThanOrEqual(0)
      expect(styledAfterIdx).toBeGreaterThan(styledTableIdx)
      expect(rowTexts(styledBodyOmitTbody[styledTableIdx])).toEqual([['A']])
      expect(styledBodyOmitTbody[styledAfterIdx]?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')

      // 反例 5：省略 </tbody> 后接行内 <span>，顺序不倒置
      const omitTbodySpan = htmlToSanitizedCanvasElements('<tbody><tr><td>A</td></tr><span>后续行内文本</span>')
      expect(topLevelOrder(omitTbodySpan)).toMatch(/\[TABLE\][\s\S]*后续行内文本/u)
      expect(rowTexts(omitTbodySpan.find((item) => item.type === 'table'))).toEqual([['A']])

      // 正向保障：<td>/<caption> 内部的块级与行内元素不被劈碎，仅在离开单元格后闭合合成包装
      const cellInnerBlock = htmlToSanitizedCanvasElements(
        '<tbody><tr><td><p>单元格段1</p><span>单元行内</span></td></tr><p>表外段</p>',
      )
      const cellTableIdx = cellInnerBlock.findIndex((item) => item.type === 'table')
      const outsideParaIdx = cellInnerBlock.findIndex((item) => item.value.includes('表外段'))
      expect(cellTableIdx).toBeGreaterThanOrEqual(0)
      expect(outsideParaIdx).toBeGreaterThan(cellTableIdx)
      expect(rowTexts(cellInnerBlock[cellTableIdx])[0]?.[0]).toContain('单元格段1')
      expect(rowTexts(cellInnerBlock[cellTableIdx])[0]?.[0]).toContain('单元行内')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('treats iframe/noembed/noframes/plaintext as rawtext during lexical table wrapping and strips them safely', () => {
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    for (const html of [
      '<body><iframe><table></iframe><tr><td>A</td></tr></body>',
      '<iframe><table></iframe><tr><td>A</td></tr>',
      '<noembed><table></noembed><tr><td>A</td></tr>',
      '<noframes><table></noframes><tr><td>A</td></tr>',
    ]) {
      const pasted = htmlToSanitizedCanvasElements(html)
      const table = pasted.find((item) => item.type === 'table')
      expect(table, `should preserve table after rawtext tag for: ${html}`).toBeDefined()
      expect(rowTexts(table)).toEqual([['A']])

      const legacy = richContentToCanvasElements({ schemaVersion: 1, html, plainText: 'A' })
      expect(rowTexts(legacy.find((item) => item.type === 'table'))).toEqual([['A']])
    }

    // <iframe> 内的伪 <body> 不触发完整文档分支，且 iframe 整棵被清除
    expect(htmlToSanitizedCanvasElements('<iframe><body></iframe>')).toEqual([])
    const afterFakeBodyIframe = htmlToSanitizedCanvasElements('<iframe><body></iframe><tr><td>A</td></tr>')
    expect(rowTexts(afterFakeBodyIframe.find((item) => item.type === 'table'))).toEqual([['A']])

    // <plaintext> 剩余内容至 EOF 合并为 rawtext 并被危险标签净化器移除
    const withPlaintext = htmlToSanitizedCanvasElements('<p>前段正文</p><plaintext><table><tr><td>隐匿</td></tr>')
    const joined = withPlaintext.map((item) => item.value).join('')
    expect(joined).toContain('前段正文')
    expect(joined).not.toContain('隐匿')
    expect(withPlaintext.some((item) => item.type === 'table')).toBe(false)
  })

  it('blocks CSS brace block smuggling and quote-breaking escapes in clipboard style sanitization', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    try {
      const elements = htmlToSanitizedCanvasElements([
        '<p><span style="color: #dc2626; } .x { background: red">花括号逃逸块</span></p>',
        '<p><span style="color: #dc2626; a { color: blue }">花括号规则块</span></p>',
        `<p><span style='font-family: "A\\"B\\"C"; color: #dc2626'>双引号转义破坏仍留红字</span></p>`,
        `<p><span style='font-family: "A\\22 B\\22 C"; color: #16a34a'>十六进制引号转义仍留绿字</span></p>`,
        `<p><span style='font-family: "Times New Roman", serif; color: #2563eb'>合法双引号字体蓝字</span></p>`,
      ].join(''))

      expect(elements.find((item) => item.value.includes('花括号逃逸块'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('花括号规则块'))?.color).toBeUndefined()
      expect(elements.find((item) => item.value.includes('双引号转义破坏仍留红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      expect(elements.find((item) => item.value.includes('十六进制引号转义仍留绿字'))?.color?.replace(/\s+/g, '')).toBe('rgb(22,163,74)')
      expect(elements.find((item) => item.value.includes('合法双引号字体蓝字'))?.color?.replace(/\s+/g, '')).toBe('rgb(37,99,235)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('closes rawtext tags accurately when İstanbul / İ expands under Unicode lowercasing', () => {
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    // 前置或内部包含 İ（U+0130）时，rawtext 结束标签不得因索引偏移而匹配失败并吞噬后续裸表格或正文
    for (const html of [
      '<p>İstanbul</p><style>/* İstanbul İİ <body> */</STYLE><tr><td>表格甲</td><td>表格乙</td></tr>',
      '<p>İstanbul</p><script>const s = "İstanbul İİ <body>";</ScRiPt><tr><td>表格甲</td><td>表格乙</td></tr>',
      '<title>İstanbul İİ <body></title><tr><td>表格甲</td><td>表格乙</td></tr>',
      '<p>İstanbul</p><textarea>İİ <body> </textareaFake></textarea ><tr><td>表格甲</td><td>表格乙</td></tr>',
    ]) {
      const pasted = htmlToSanitizedCanvasElements(html)
      const table = pasted.find((item) => item.type === 'table')
      expect(table, `clipboard should preserve table after İ rawtext: ${html}`).toBeDefined()
      expect(rowTexts(table)).toEqual([['表格甲', '表格乙']])
      expect(isImageOnlyWrapperHtml(html)).toBe(false)

      const legacy = richContentToCanvasElements({ schemaVersion: 1, html, plainText: '表格甲 表格乙' })
      expect(rowTexts(legacy.find((item) => item.type === 'table'))).toEqual([['表格甲', '表格乙']])
    }

    // 确认前置 İ + <style> 不会吞噬紧邻段落文字
    const afterStyle = htmlToSanitizedCanvasElements('<p>İstanbul</p><style>.a{content:"İ"}</style><p>紧邻后续正文</p>')
    const joined = afterStyle.map((item) => item.value).join('')
    expect(joined).toContain('İstanbul')
    expect(joined).toContain('紧邻后续正文')
  })

  it('aligns tag-end lexing, bogus comments, HTML CDATA, and implicit table closing with HTML5', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    try {
      // 1. 无属性名 `=` 不得进入假引号吞噬后续 <body> 或裸表格
      for (const [html, expectedText] of [
        ['<div ="><body style="color:#dc2626"><p>等号后红字</p></body>', '等号后红字'],
        ['<div/="><body style="color:#dc2626"><p>斜杠后红字</p></body>', '斜杠后红字'],
        ['<div a="1"="><body style="color:#dc2626"><p>引号后红字</p></body>', '引号后红字'],
        ['<div>前文</div ="><body style="color:#dc2626"><p>闭标后红字</p></body>', '闭标后红字'],
      ] as const) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const target = pasted.find((item) => item.value.includes(expectedText))
        expect(target, `should keep red body text for: ${html}`).toBeDefined()
        expect(target?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')
      }

      for (const html of [
        '<div ="><tr><td>格甲</td><td>格乙</td></tr>',
        '<style>/* x */</style ="><tr><td>格甲</td><td>格乙</td></tr>',
        '<textarea>x</textarea ="><tr><td>格甲</td><td>格乙</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        expect(rowTexts(pasted.find((item) => item.type === 'table'))).toEqual([['格甲', '格乙']])
      }

      // 2. HTML5 伪注释（`</1 ...>`、`</>`）不退化为文本泄露内部伪 <body> / <table>
      const bogusBody = htmlToSanitizedCanvasElements('</1 <body style="color:#dc2626">><p>普通正文</p>')
      const bogusBodyText = bogusBody.find((item) => item.value.includes('普通正文'))
      expect(bogusBodyText).toBeDefined()
      expect(bogusBodyText?.color).toBeUndefined()

      for (const html of [
        '</1 <table>><tr><td>伪注释后格</td></tr>',
        '</><tr><td>伪注释后格</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        expect(rowTexts(pasted.find((item) => item.type === 'table'))).toEqual([['伪注释后格']])
      }

      // 3. 普通 HTML 命名空间内 `<![CDATA[...>` 按伪注释停在首个 `>`，不吞噬后续 <body> 与裸表格
      const cdataBody = htmlToSanitizedCanvasElements('<![CDATA[x><body style="color:#dc2626"><p>CDATA后红字</p></body>')
      expect(cdataBody.find((item) => item.value.includes('CDATA后红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')

      const cdataTable = htmlToSanitizedCanvasElements('<![CDATA[x><tr><td>CDATA格1</td><td>CDATA格2</td></tr>')
      expect(rowTexts(cdataTable.find((item) => item.type === 'table'))).toEqual([['CDATA格1', 'CDATA格2']])

      // 4. 显式 <table> 隐式闭合与嵌套栈：省略 </table>、</tr>、</tbody>、</caption>、</th> 后接裸单元格均完整保留
      for (const [html, expectedTables] of [
        [
          '<body><table><tr><td>1</td></tr><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['1']], [['2']], [['3']]],
        ],
        [
          '<body><table><tr><td>1</td><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['1']], [['2']], [['3']]],
        ],
        [
          '<body><table><tr><td>1</tr><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['1']], [['2']], [['3']]],
        ],
        [
          '<body><table><tr><td>1</tbody><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['1']], [['2']], [['3']]],
        ],
        [
          '<body><table><caption>表题<tr><td>1</td></tr><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['1']], [['2']], [['3']]],
        ],
        [
          '<body><table><tr><th>表头</th><table><tr><td>2</td></tr></table><td>3</td></body>',
          [[['表头']], [['2']], [['3']]],
        ],
      ] as const) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const tables = pasted.filter((item) => item.type === 'table')
        expect(tables.map((table) => rowTexts(table)), `tables for ${html}`).toEqual(expectedTables)
      }

      // </caption> 闭合后遇新表按隐式闭合前表处理，后续裸 <td>3</td> 正常包装
      const afterCaptionClose = htmlToSanitizedCanvasElements(
        '<body><table><caption>表题</caption><table><tr><td>2</td></tr></table><td>3</td></body>',
      )
      const afterCaptionTables = afterCaptionClose
        .filter((item) => item.type === 'table')
        .map((table) => rowTexts(table))
      expect(afterCaptionTables).toContainEqual([['2']])
      expect(afterCaptionTables).toContainEqual([['3']])

      // 单元格内合法嵌表后接裸单元格：外层 </table> 后正确归零并包装裸 <td>；同表后续单元格不误拆包
      const nestedThenBare = htmlToSanitizedCanvasElements(
        '<body><table><tr><td><table><tr><td>内表</td></tr></table></td></tr></table><td>表外格</td></body>',
      )
      const nestedThenBareTables = nestedThenBare.filter((item) => item.type === 'table')
      expect(nestedThenBareTables.length).toBeGreaterThanOrEqual(2)
      expect(rowTexts(nestedThenBareTables[nestedThenBareTables.length - 1])).toEqual([['表外格']])

      // 单元格内合法嵌表后接同表后续单元格与表外裸单元格：同表右格留在第一张表内，表外格独立包装为第二张表
      for (const html of [
        '<body><table><tr><td><table><tr><td>内表</td></tr></table></td><td>同表右格</td></tr></table><td>表外格</td></body>',
        '<body><table><tr><td><table><tr><td>内表</td></tr></table><td>同表右格</td></tr></table><td>表外格</td></body>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const tables = pasted.filter((item) => item.type === 'table')
        expect(tables, `should keep 2 top-level tables for: ${html}`).toHaveLength(2)
        const firstTableCells = rowTexts(tables[0]).flat()
        expect(firstTableCells).toContain('同表右格')
        expect(firstTableCells).not.toContain('表外格')
        expect(rowTexts(tables[1])).toEqual([['表外格']])
      }

      // <th> 内错写 </td> 不提前退出内容槽位：嵌套表与外层表两层正确配对，离开后裸 <td> 正确包装
      const thMismatchedClose = htmlToSanitizedCanvasElements(
        '<body><table><tr><th>表头</td><table><tr><td>内表</td></tr></table></th></tr></table><td>表外格</td></body>',
      )
      const thTables = thMismatchedClose.filter((item) => item.type === 'table')
      expect(thTables).toHaveLength(2)
      expect(rowTexts(thTables[0]).flat().join('')).toContain('表头')
      expect(rowTexts(thTables[1])).toEqual([['表外格']])

      // <caption> 内嵌表受 </caption> 与外层 </table> 正确配对，离开外层表后裸 <td> 正确补包
      const captionNestedThenBare = htmlToSanitizedCanvasElements(
        '<body><table><caption>表题<table><tr><td>题内表</td></tr></table></caption><tr><td>主表格</td></tr></table><td>表外格</td></body>',
      )
      const captionNestedTables = captionNestedThenBare.filter((item) => item.type === 'table')
      expect(captionNestedTables).toHaveLength(2)
      expect(rowTexts(captionNestedTables[0])).toEqual([['题内表'], ['主表格']])
      expect(rowTexts(captionNestedTables[1])).toEqual([['表外格']])

      // 片段模式下省略 </table> 后接无 </tbody> 的裸表与尾段，顺序不因 Foster Parenting 倒置
      const fragmentImplicitThenPara = htmlToSanitizedCanvasElements(
        '<table><tr><td>1</td></tr><table><tr><td>2</td></tr></table><tbody><tr><td>3</td></tr><p>尾段</p>',
      )
      const fragTableIndices = fragmentImplicitThenPara
        .map((item, idx) => (item.type === 'table' ? idx : -1))
        .filter((idx) => idx >= 0)
      const fragParaIdx = fragmentImplicitThenPara.findIndex((item) => item.value.includes('尾段'))
      expect(fragTableIndices).toHaveLength(3)
      expect(fragParaIdx).toBeGreaterThan(fragTableIndices[2]!)
      expect(fragTableIndices.map((idx) => rowTexts(fragmentImplicitThenPara[idx]))).toEqual([
        [['1']],
        [['2']],
        [['3']],
      ])
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('inserts implicit tr in row-group synthetic wraps, isolates template subtrees, and handles foreign namespaces and script double-escape', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    try {
      // 1. 行组（tbody/thead/tfoot）内省略 <tr> 直接出现 <td>/<th>，遇 </tr> 时正确弹出隐式行，防止表后正文被 Foster Parenting 倒置
      for (const [html, expectedRows] of [
        ['<tbody><td>A</tr><p>After</p>', [['A']]],
        ['<thead><th>H</tr><p>After</p>', [['H']]],
        ['<tfoot><td>F</tr><p>After</p>', [['F']]],
        ['<tbody><td>A<td>B</tr><p>After</p>', [['A', 'B']]],
        ['<tbody><td>A</td><td>B</tr><p>After</p>', [['A', 'B']]],
      ] as const) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const tableIdx = pasted.findIndex((item) => item.type === 'table')
        const afterIdx = pasted.findIndex((item) => item.value.includes('After'))
        expect(tableIdx, `table should exist for ${html}`).toBeGreaterThanOrEqual(0)
        expect(afterIdx, `After paragraph should follow table for ${html}`).toBeGreaterThan(tableIdx)
        expect(rowTexts(pasted[tableIdx]), `row cells for ${html}`).toEqual(expectedRows)
      }

      // 2. <template> 惰性子树完全隔离：不触发 <body> 完整文档模式，也不污染 explicitTableStacks / synthWrap
      for (const html of [
        '<template><body><p>假正文</p></body></template><tr><td>隔离格</td></tr>',
        '<template><table></template><tr><td>隔离格</td></tr>',
        '<template><template><body></template><table></template><tr><td>隔离格</td></tr>',
        '<template><!-- </template> --><table></template><tr><td>隔离格</td></tr>',
        '<template><style>/* </template> */</style><body></template><tr><td>隔离格</td></tr>',
        '<template><script><!--<script></script></template></script><table></template><tr><td>隔离格</td></tr>',
        '<template><svg><title/></svg></template><tr><td>隔离格</td></tr>',
        '<template><svg><![CDATA[</template>]]></svg><table></template><tr><td>隔离格</td></tr>',
        '<template><math><annotation-xml encoding="text/html"><style></template></style></annotation-xml></math></template><tr><td>隔离格</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const table = pasted.find((item) => item.type === 'table')
        expect(table, `table should be wrapped cleanly after template for ${html}`).toBeDefined()
        expect(rowTexts(table), `cells after template for ${html}`).toEqual([['隔离格']])
      }

      // 显式 <table> 内的 <template></table></template> 不提前关闭外层表格栈，后续表外裸单元格仍正常独立包装
      const templateInsideExplicitTable = htmlToSanitizedCanvasElements(
        '<body><table><template></table></template><tr><td>表内格</td></tr></table><td>表外格</td></body>',
      )
      const explicitTables = templateInsideExplicitTable.filter((item) => item.type === 'table')
      expect(explicitTables).toHaveLength(2)
      expect(rowTexts(explicitTables[0])).toEqual([['表内格']])
      expect(rowTexts(explicitTables[1])).toEqual([['表外格']])

      // <template> 内包含外来命名空间自闭合标签后接真实带样式 <body>，仍正确识别 <body> 并保留字色
      const bodyAfterTemplateSvg = htmlToSanitizedCanvasElements(
        '<template><svg><title/></svg></template><body style="color:#dc2626"><p>模板后红字</p></body>',
      )
      expect(
        bodyAfterTemplateSvg.find((item) => item.value.includes('模板后红字'))?.color?.replace(/\s+/g, ''),
      ).toBe('rgb(220,38,38)')

      // 3. <svg>/<math> 外来命名空间：自闭合 <style/>/<title/>/<plaintext/> 不吞噬后续文档，CDATA 扫至 `]]>`
      for (const html of [
        '<svg><style/></svg><tr><td>外来后格</td></tr>',
        '<svg><title/></svg><tr><td>外来后格</td></tr>',
        '<svg><plaintext/></svg><tr><td>外来后格</td></tr>',
        '<svg><![CDATA[<body><table><tr><td>假格</td></tr>]]></svg><tr><td>外来后格</td></tr>',
        '<svg><foreignObject><style>/* <body> <table> */</style></foreignObject></svg><tr><td>外来后格</td></tr>',
        '<math><annotation-xml encoding="text/html"><style>/* <body> <table> */</style></annotation-xml></math><tr><td>外来后格</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const table = pasted.find((item) => item.type === 'table')
        expect(table, `table should survive foreign namespace for ${html}`).toBeDefined()
        expect(rowTexts(table), `cells after foreign namespace for ${html}`).toEqual([['外来后格']])
      }

      const bodyAfterSvgStyle = htmlToSanitizedCanvasElements(
        '<svg><style/></svg><body style="color:#dc2626"><p>SVG后红字</p></body>',
      )
      expect(
        bodyAfterSvgStyle.find((item) => item.value.includes('SVG后红字'))?.color?.replace(/\s+/g, ''),
      ).toBe('rgb(220,38,38)')

      // 4. <script> 双转义态（HTML5 §13.2.5.17–32）：防止伪 </script> 提前截断泄露内部 <table> 或 <body>
      for (const html of [
        '<script><!--<script></script><table></script><tr><td>脚本后格</td></tr>',
        '<script><!--<script></script><body></script><tr><td>脚本后格</td></tr>',
        '<script><!--<script/x></script/y><table></script><tr><td>脚本后格</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const table = pasted.find((item) => item.type === 'table')
        expect(table, `table should survive script double-escape for ${html}`).toBeDefined()
        expect(rowTexts(table), `cells after script double-escape for ${html}`).toEqual([['脚本后格']])
      }

      // `<script>` 内 `<!-->` 立即退出 escaped 回到 data，后续 `</script>` 正常闭合不吞掉真实 `<body>`
      const shortCommentInScript = htmlToSanitizedCanvasElements(
        '<script><!--><script></script><body style="color:#dc2626"><p>短注释后红字</p></body>',
      )
      expect(
        shortCommentInScript.find((item) => item.value.includes('短注释后红字'))?.color?.replace(/\s+/g, ''),
      ).toBe('rgb(220,38,38)')
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('prevents detached table wrapping inside foreign namespaces and aligns nsStack and entity decoding with HTML5', () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    try {
      // H4：表外裸表格自动补包绝不向 <svg>/<math> 外来命名空间内注入 <table> 触发命名空间逃逸
      expect(htmlToSanitizedCanvasElements('<math><td>逃逸MathML内容</td></math>')).toEqual([])
      expect(
        htmlToSanitizedCanvasElements('<svg><script>/* <td><a href="https://evil.example">逃逸链接</a></td> */</script></svg>'),
      ).toEqual([])
      expect(isImageOnlyWrapperHtml('<svg><style><td>x</td></style></svg>')).toBe(true)
      expect(htmlToSanitizedCanvasElements('<svg><tbody><tr><td>外来表格</td></tr></tbody></svg>')).toEqual([])
      expect(htmlToSanitizedCanvasElements('<math><caption>外来表题</caption></math>')).toEqual([])

      // 显式表内 <svg> 里的外来 <td>/</td> 绝不污染外层 explicitTableStacks，表后裸 <td> 正常独立包装
      const explicitWithForeignTd = htmlToSanitizedCanvasElements(
        '<body><table><tr><td><svg><td>外来格</td></svg>表内格</td></tr></table><td>表外格</td></body>',
      )
      const explicitWithForeignTables = explicitWithForeignTd.filter((item) => item.type === 'table')
      expect(explicitWithForeignTables).toHaveLength(2)
      expect(rowTexts(explicitWithForeignTables[0])).toEqual([['表内格']])
      expect(rowTexts(explicitWithForeignTables[1])).toEqual([['表外格']])

      // M1-3a-1（常规分支）：<foreignObject> 内 <p> 被 <div> 隐式闭合后，后续 </p> 不得误弹 <div> 放行 </foreignObject>
      const pClosedByDiv = htmlToSanitizedCanvasElements(
        '<svg><foreignObject><p><div></p></foreignObject><style/></svg><tr><td>样式内伪格</td></tr>',
      )
      expect(pClosedByDiv).toEqual([])

      // M1-3a-2（inTemplate 分支）：<template> 内 <foreignObject><p><div></p></foreignObject><style/> 吞噬后续伪闭合至 EOF
      const templatePClosedByDiv = htmlToSanitizedCanvasElements(
        '<template><svg><foreignObject><p><div></p></foreignObject><style></template></style></foreignObject></svg></template><tr><td>模板后真格</td></tr>',
      )
      expect(rowTexts(templatePClosedByDiv.find((item) => item.type === 'table'))).toEqual([['模板后真格']])

      // M1-3b：MathML <annotation-xml> 内遇 <svg> 按 HTML 命名空间插入并切入 SVG，使 <title>/<foreignObject> 生效为 HTML 集成点
      for (const html of [
        '<math><annotation-xml><svg><title><style>/* <body> <table> */</style></title></svg></annotation-xml></math><tr><td>集成点后格</td></tr>',
        '<template><math><annotation-xml><svg><title><style></template></style></title></svg></annotation-xml></math></template><tr><td>集成点后格</td></tr>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        expect(rowTexts(pasted.find((item) => item.type === 'table')), `3b case: ${html}`).toEqual([['集成点后格']])
      }

      // M1-3c：外层表格容器遇 </table>/</tr>/</td>/</caption> 等同步弹出上方滞留 <svg>/<math>，绝不永久滞留外来模式
      for (const html of [
        '<body><table><tr><td><svg></table><td>滞留后格</td></body>',
        '<body><table><tr><td><svg></td><td>表内格2</td></tr></table><td>滞留后格</td></body>',
        '<body><table><tr><td><svg></tr><tr><td>表内格2</td></tr></table><td>滞留后格</td></body>',
        '<body><table><caption><svg></caption><tr><td>表内格2</td></tr></table><td>滞留后格</td></body>',
        '<body><table><tr><td><svg></tbody></table><td>滞留后格</td></body>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const tables = pasted.filter((item) => item.type === 'table')
        expect(tables.length, `3c table count for ${html}`).toBeGreaterThanOrEqual(2)
        expect(rowTexts(tables[tables.length - 1]), `3c last table for ${html}`).toEqual([['滞留后格']])
      }

      const templateTableSvgClose = htmlToSanitizedCanvasElements(
        '<template><table><tr><td><svg></table><style></template></style></template><tr><td>模板表后格</td></tr>',
      )
      expect(rowTexts(templateTableSvgClose.find((item) => item.type === 'table'))).toEqual([['模板表后格']])

      // M2：<annotation-xml encoding> 支持无分号数字字符引用（&#47 -> /），且严格区分大小写不解码小写 &tab;
      const encodingNoSemi = htmlToSanitizedCanvasElements(
        '<math><annotation-xml encoding="text&#47html"><style>/* <body> <table> */</style></annotation-xml></math><tr><td>无分号编码后格</td></tr>',
      )
      expect(rowTexts(encodingNoSemi.find((item) => item.type === 'table'))).toEqual([['无分号编码后格']])

      const encodingLowerTab = htmlToSanitizedCanvasElements(
        '<math><annotation-xml encoding="text/html&tab;"><style/></annotation-xml></math><body style="color:#dc2626"><p>大小写区分红字</p></body>',
      )
      expect(
        encodingLowerTab.find((item) => item.value.includes('大小写区分红字'))?.color?.replace(/\s+/g, ''),
      ).toBe('rgb(220,38,38)')

      // H3：colgroup/悬空表容器后接外来命名空间不得借闭合标签逃逸；外来集成点内裸表格标签不得合成跨界 <table> 吞噬后续正文
      expect(
        htmlToSanitizedCanvasElements('<colgroup><svg><g></colgroup><td>逃逸SVG文本</td></g></svg>'),
      ).toEqual([])
      expect(
        htmlToSanitizedCanvasElements('<tr><svg><g></tr><td>逃逸TR文本</td></g></svg>'),
      ).toEqual([])
      expect(
        htmlToSanitizedCanvasElements('<body><tr><svg><g></tr><td>逃逸BODY_TR</td></g></svg></body>'),
      ).toEqual([])

      for (const html of [
        '<svg><foreignObject><td>A</foreignObject></svg><p>后续重要题干</p>',
        '<math><mi><td>A</mi></math><p>后续重要题干</p>',
      ]) {
        const pasted = htmlToSanitizedCanvasElements(html)
        const text = collectAll(pasted).map((item) => item.value).join('')
        expect(text, `integration point should preserve trailing text for ${html}`).toContain('后续重要题干')
      }

      // 集成点内合法显式 <table> 与正常孤立表格片段均保持原功能
      const detachedCells = htmlToSanitizedCanvasElements('<td>A</td><tr><td>B</td></tr>')
      expect(rowTexts(detachedCells.find((item) => item.type === 'table'))).toEqual([['A'], ['B']])
      const detachedCol = htmlToSanitizedCanvasElements('<col width="100"><tr><td>A</td></tr>')
      expect(rowTexts(detachedCol.find((item) => item.type === 'table'))).toEqual([['A']])

      // M1-e：命名实体支持 &plus; 使 application/xhtml&plus;xml 正确识别为 MathML HTML 集成点
      const encodingPlusEntity = htmlToSanitizedCanvasElements(
        '<math><annotation-xml encoding="application/xhtml&plus;xml"><style>/* <body> <table> */</style></annotation-xml></math><tr><td>加号实体后格</td></tr>',
      )
      expect(rowTexts(encodingPlusEntity.find((item) => item.type === 'table'))).toEqual([['加号实体后格']])
    } finally {
      document.body.style.color = previousColor
    }
  })

  it('skips whitespace-only Tiptap mathNode entries so subsequent formula ordinals match HTML', () => {
    const content: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      document: {
        type: 'doc',
        content: [{
          type: 'paragraph',
          content: [
            { type: 'mathNode', attrs: { latex: '   ' } },
            { type: 'mathNode', attrs: { latex: 'x^2' } },
          ],
        }],
      },
      html: '',
      plainText: 'x^2',
    }
    const elements = richContentToCanvasElements(content, undefined, {
      paperItemId: 'item-1',
      contentSlot: 'stem',
    })
    const formulaElements = elements.filter((item) => item.type === 'latex')
    expect(formulaElements).toHaveLength(1)
    expect(formulaElements[0]?.value).toBe('x^2')
    expect(formulaElements[0]?.extension).toMatchObject({
      kind: 'paper-formula',
      ordinal: 0,
      sourceLatex: 'x^2',
    })
  })

  it('prevents trailing text inversion after table+svg close, keeps foreignObject inside table in sync, and cleans shell tables in clipboard and legacy modes', () => {
    const collectAll = (list: ReturnType<typeof richContentToCanvasElements>): ReturnType<typeof richContentToCanvasElements> => (
      list.flatMap((element) => [
        element,
        ...(element.valueList ? collectAll(element.valueList) : []),
        ...(element.trList ?? []).flatMap((row) => row.tdList.flatMap((cell) => collectAll(cell.value ?? []))),
        ...(element.control?.value ? collectAll(element.control.value) : []),
      ])
    )
    const rowTexts = (table: ReturnType<typeof richContentToCanvasElements>[number] | undefined) => (
      (table?.trList ?? []).map((row) => (
        row.tdList.map((cell) => collectAll(cell.value ?? []).map((item) => item.value).join('').trim())
      ))
    )

    // 1. 表外裸表遇滞留 <svg> 后被 </td> / </tr> 闭合，表外正文必须位于表格之后（不发生 Foster Parenting 倒置）
    for (const html of [
      '<td>A<svg></td><p>表外正文</p>',
      '<tr><td>A<svg></tr><p>表外正文</p>',
    ]) {
      const elements = htmlToSanitizedCanvasElements(html)
      const tableIndex = elements.findIndex((item) => item.type === 'table')
      const textIndex = elements.findIndex((item) => item.value.includes('表外正文'))
      expect(tableIndex, `table should exist for ${html}`).toBeGreaterThanOrEqual(0)
      expect(textIndex, `trailing text should exist for ${html}`).toBeGreaterThan(tableIndex)
      expect(rowTexts(elements[tableIndex]), `cell content for ${html}`).toEqual([['A']])
    }

    // 2. 表格作用域内的 <svg><foreignObject><td>B</foreignObject><script>... 同步弹出外来节点切入新单元格，不失步
    const detachedForeignCell = htmlToSanitizedCanvasElements(
      '<td>A<svg><foreignObject><td>B</foreignObject><script>/* </td></svg><td> */</script></svg></td><p>表外正文</p>',
    )
    const detachedTableIdx = detachedForeignCell.findIndex((item) => item.type === 'table')
    const detachedTextIdx = detachedForeignCell.findIndex((item) => item.value.includes('表外正文'))
    expect(detachedTableIdx).toBeGreaterThanOrEqual(0)
    expect(detachedTextIdx).toBeGreaterThan(detachedTableIdx)
    expect(rowTexts(detachedForeignCell[detachedTableIdx])).toEqual([['A', 'B']])

    const explicitForeignCell = htmlToSanitizedCanvasElements(
      '<body><table><tr><td>A<svg><foreignObject><td>B</foreignObject><script>/* </table> */</script></td></tr></table><td>表外格</td></body>',
    )
    const explicitTables = explicitForeignCell.filter((item) => item.type === 'table')
    expect(explicitTables).toHaveLength(2)
    expect(rowTexts(explicitTables[0])).toEqual([['A', 'B']])
    expect(rowTexts(explicitTables[1])).toEqual([['表外格']])

    // 3. clipboard 与 legacy 路径统一清理无 td/th 的空壳表，并保留非空 <caption>（文字与图片）为表前段落
    const pngDataUrl = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII='
    for (const emptyShellHtml of [
      '<table><tr></tr></table>',
      '<table><tbody></tbody></table>',
      '<table><caption>   </caption><tr></tr></table>',
    ]) {
      const clipResult = htmlToSanitizedCanvasElements(emptyShellHtml)
      expect(clipResult.filter((item) => item.type === 'table'), `clipboard shell ${emptyShellHtml}`).toEqual([])
      const legacyResult = richContentToCanvasElements({ schemaVersion: 1, html: emptyShellHtml, plainText: '' })
      expect(legacyResult.filter((item) => item.type === 'table'), `legacy shell ${emptyShellHtml}`).toEqual([])
    }

    const captionTextHtml = '<table><caption>表一说明</caption><tbody><tr></tr></tbody></table><p>表后段落</p>'
    for (const elements of [
      htmlToSanitizedCanvasElements(captionTextHtml),
      richContentToCanvasElements({ schemaVersion: 1, html: captionTextHtml, plainText: '' }),
    ]) {
      expect(elements.filter((item) => item.type === 'table')).toEqual([])
      const captionIdx = elements.findIndex((item) => item.value.includes('表一说明'))
      const afterIdx = elements.findIndex((item) => item.value.includes('表后段落'))
      expect(captionIdx).toBeGreaterThanOrEqual(0)
      expect(afterIdx).toBeGreaterThan(captionIdx)
    }

    const captionImgHtml = `<table><caption><img src="${pngDataUrl}" alt="表题图" width="80" height="40"></caption></table>`
    for (const elements of [
      htmlToSanitizedCanvasElements(captionImgHtml),
      richContentToCanvasElements({ schemaVersion: 1, html: captionImgHtml, plainText: '' }),
    ]) {
      expect(elements.filter((item) => item.type === 'table')).toEqual([])
      expect(elements.some((item) => item.type === 'image')).toBe(true)
    }
  })

  it('disables standalone canvas default pageNumber and tags managed images & side seals for high-fidelity Word export', () => {
    // 1. 不使用模板时必须显式关闭默认页码，避免纸底出现孤立数字 1
    const standaloneOptions = createPaperCanvasOptions(null)
    expect(standaloneOptions.pageNumber).toEqual({ disabled: true })

    // 2. 受管图片经 HTML 或 Tiptap 转换为画布元素时，均须携带 managed-image 扩展与 resourceId
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
    const pngSource = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII='
    const managedMap = new Map([[resourceId, { src: pngSource, widthPx: 300, heightPx: 200 }]])
    const htmlElements = richContentToCanvasElements(
      {
        schemaVersion: 1,
        html: `<p><img data-resource-id="${resourceId}" width="180"></p>`,
        plainText: '',
      },
      managedMap,
    )
    const htmlImg = htmlElements.find((item) => item.type === 'image')
    expect(htmlImg?.extension).toEqual({ kind: 'managed-image', resourceId })

    const tiptapElements = richContentToCanvasElements(
      {
        schemaVersion: 2,
        editor: 'tiptap',
        editorVersion: '3.28.0',
        document: {
          type: 'doc',
          content: [{ type: 'paragraph', content: [{ type: 'image', attrs: { resourceId, width: 180 } }] }],
        },
        html: `<p><img data-resource-id="${resourceId}" width="180"></p>`,
        plainText: '',
      },
      managedMap,
    )
    const tiptapImg = tiptapElements.find((item) => item.type === 'image')
    expect(tiptapImg?.extension).toEqual({ kind: 'managed-image', resourceId })

    // 3. 模板侧边密封线预览图必须携带 template-side-seal 扩展标记
    const sealTemplate: TemplateLayoutPreview = {
      templateId: '019f7d00-0000-7000-8000-000000000099',
      templateName: '带密封线模板',
      rowVersion: 1,
      page: {
        widthTwips: 11906,
        heightTwips: 16838,
        marginTopTwips: 720,
        marginRightTwips: 720,
        marginBottomTwips: 720,
        marginLeftTwips: 1440,
        headerTwips: 560,
        footerTwips: 560,
        columnCount: 1,
        columnGapTwips: 425,
        columnSeparator: false,
        documentGridType: null,
        documentGridLinePitchTwips: null,
      },
      blocks: [
        {
          kind: 'sideSeal',
          text: '密封线内不要答题',
          style: null,
          sideSeal: {
            horizontalRelativeFrom: 'page',
            verticalRelativeFrom: 'page',
            horizontalOffsetEmu: 0,
            verticalOffsetEmu: 0,
            pageXEmu: 0,
            pageYEmu: 0,
            widthEmu: 900000,
            heightEmu: 9000000,
            textDirection: 'vert270',
            lineXEmu: 600000,
            lineWidthEmu: 19050,
            lineDash: 'dash',
            lines: [{ alignment: 'center', runs: [{ text: '密封线', underline: false, sizeHalfPoints: 24 }] }],
          },
        },
        { kind: 'questions', text: '', style: null },
      ],
      fontTheme: { majorLatin: null, majorEastAsia: null, minorLatin: null, minorEastAsia: null },
      pageNumberFormat: null,
      styleProfile: null,
    }
    const sealData = createPaperCanvasData(paper(), sealTemplate)
    const sealImg = sealData.main.find((item) => item.type === 'image' && item.imgDisplay === 'float-top')
    expect(sealImg?.extension).toEqual({ kind: 'template-side-seal' })
  })

  it('strips non-exportable http(s) images in clipboard HTML sanitization while reporting skipped count (R-03)', () => {
    const report = htmlToSanitizedCanvasElementsWithReport([
      '<p>题干文字</p>',
      '<p><img src="https://example.com/a.png" width="120" height="60"></p>',
      '<p><img src="http://example.com/b.jpg" width="120" height="60"></p>',
      '<p><img src="data:image/webp;base64,UklGRh4=" width="80" height="40"></p>',
      '<p><img src="data:image/png;base64,AA==" width="60" height="30"></p>',
    ].join(''))

    expect(report.skippedImageCount).toBe(2)
    expect(report.elements.map((item) => item.value).join('')).toContain('题干文字')
    const images = report.elements.filter((item) => item.type === 'image')
    expect(images.map((item) => item.value)).toEqual([
      'data:image/webp;base64,UklGRh4=',
      'data:image/png;base64,AA==',
    ])
    expect(images.some((item) => item.value.startsWith('http'))).toBe(false)
  })

  it('clears stale rowMargin on paragraph breaks when the following paragraph defines no explicit rowMargin (R-16)', () => {
    const hex = (value: string) => [...new TextEncoder().encode(value)]
      .map((byte) => byte.toString(16).padStart(2, '0'))
      .join('')
    const template: TemplateLayoutPreview = {
      templateId: '019f7d00-0000-7000-8000-000000000116',
      templateName: '段距清理回归模板',
      rowVersion: 1,
      page: {
        widthTwips: 11906,
        heightTwips: 16838,
        marginTopTwips: 720,
        marginRightTwips: 720,
        marginBottomTwips: 720,
        marginLeftTwips: 720,
        headerTwips: 560,
        footerTwips: 560,
        columnCount: 1,
        columnGapTwips: 425,
        columnSeparator: false,
        documentGridType: null,
        documentGridLinePitchTwips: null,
      },
      blocks: [
        {
          kind: 'static',
          text: '高行距前段',
          style: {
            sourceParagraphIndex: 0,
            paragraphProperties: hex('<w:pPr><w:spacing w:line="480" w:lineRule="auto"/></w:pPr>'),
            runProperties: hex('<w:rPr><w:sz w:val="24"/></w:rPr>'),
          },
        },
        { kind: 'static', text: '默认行距后段', style: null },
        { kind: 'questions', text: '', style: null },
      ],
      fontTheme: { majorLatin: null, majorEastAsia: null, minorLatin: null, minorEastAsia: null },
      pageNumberFormat: null,
      styleProfile: null,
    }

    const data = createPaperCanvasData(paper(), template)
    const prevIdx = data.main.findIndex((item) => item.value === '高行距前段')
    const nextIdx = data.main.findIndex((item) => item.value === '默认行距后段')
    expect(prevIdx).toBeGreaterThanOrEqual(0)
    expect(nextIdx).toBeGreaterThan(prevIdx + 1)
    expect(data.main[prevIdx]?.rowMargin).toBeGreaterThan(0)
    // 高行距前段拆出的段间换行符归属后一段（默认行距后段），必须清除前段残留的 rowMargin
    const breakBetween = data.main[nextIdx - 1]
    expect(breakBetween?.value).toBe('\n')
    expect(breakBetween?.rowMargin).toBeUndefined()
  })

  it('converts schemaVersion 2 structured lists, blockquotes, codeBlocks, horizontalRules, and underline lineStyle without double blank lines or concatenation (A-10)', () => {
    const structuredContent: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '双下划线', marks: [{ type: 'underline', attrs: { lineStyle: 'double' } }] },
              { type: 'text', text: '波浪线', marks: [{ type: 'underline', attrs: { lineStyle: 'wavy-heavy' } }] },
              { type: 'text', text: '虚线', marks: [{ type: 'underline', attrs: { lineStyle: 'dashed' } }] },
              { type: 'text', text: '点线', marks: [{ type: 'underline', attrs: { lineStyle: 'dotted' } }] },
            ],
          },
          { type: 'horizontalRule' },
          {
            type: 'orderedList',
            attrs: { start: 3, type: 'A' },
            content: [
              {
                type: 'listItem',
                content: [
                  { type: 'paragraph', content: [{ type: 'text', text: '首项第一段' }] },
                  { type: 'paragraph', content: [{ type: 'text', text: '首项续段' }] },
                ],
              },
              {
                type: 'listItem',
                attrs: { value: 6 },
                content: [
                  { type: 'paragraph', content: [{ type: 'text', text: '跳号项' }] },
                ],
              },
            ],
          },
          {
            type: 'orderedList',
            attrs: { reversed: true },
            content: [
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '倒序一' }] }] },
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '倒序二' }] }] },
            ],
          },
          {
            type: 'bulletList',
            attrs: { bulletStyle: 'square' },
            content: [
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '方块条目' }] }] },
            ],
          },
          {
            type: 'blockquote',
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: '引用正文' }] },
            ],
          },
          {
            type: 'codeBlock',
            content: [{ type: 'text', text: 'const total = 42' }],
          },
          {
            type: 'paragraph',
            content: [{ type: 'text', text: '代码块后段落' }],
          },
        ],
      },
      html: '<p>占位纯文本 HTML（无图无表走 Tiptap JSON 分支）</p>',
      plainText: '测试内容',
    }

    const elements = richContentToCanvasElements(structuredContent)
    // 1. 下划线线型保留至 canvas-editor 的 textDecoration.style
    expect(elements.find((item) => item.value === '双下划线')).toMatchObject({
      underline: true,
      textDecoration: { style: 'double' },
    })
    expect(elements.find((item) => item.value === '波浪线')).toMatchObject({
      underline: true,
      textDecoration: { style: 'wavy' },
    })
    expect(elements.find((item) => item.value === '虚线')).toMatchObject({
      underline: true,
      textDecoration: { style: 'dashed' },
    })
    expect(elements.find((item) => item.value === '点线')).toMatchObject({
      underline: true,
      textDecoration: { style: 'dotted' },
    })

    // 2. horizontalRule 转换为标准 SEPARATOR 元素
    expect(elements.some((item) => item.type === 'separator' && item.value === '\n')).toBe(true)

    // 3. 列表、引用块无双倍空行，自定义起始字母序号、显式 value、reversed 与 bulletStyle 准确，代码块不与后段粘连
    const nonSeparatorText = elements
      .filter((item) => item.type !== 'separator')
      .map((item) => item.value)
      .join('')
    expect(nonSeparatorText).not.toContain('\n\n')
    expect(nonSeparatorText).toBe([
      '双下划线波浪线虚线点线',
      'C. 首项第一段',
      '首项续段',
      'F. 跳号项',
      '2. 倒序一',
      '1. 倒序二',
      '▪ 方块条目',
      '引用正文',
      'const total = 42',
      '代码块后段落',
      '',
    ].join('\n'))
  })

  it('keeps multiline LaTeX formulas intact with unique ids/extensions and preserves separator break boundaries in createPaperCanvasData (B-01)', () => {
    const multilineLatex = '\\begin{cases}\nx+1\\\\x-1\n\\end{cases}'
    const customPaper = paper()
    customPaper.exportContentMode = 'paper_only'
    customPaper.items[0]!.snapshot.options = []
    customPaper.items[0]!.snapshot.stem = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [
          {
            type: 'paragraph',
            content: [
              { type: 'text', text: '分段函数：' },
              { type: 'mathNode', attrs: { latex: multilineLatex, nodeId: 'cases-1' } },
            ],
          },
          { type: 'horizontalRule' },
          {
            type: 'paragraph',
            content: [{ type: 'text', text: '分隔线后正文' }],
          },
        ],
      },
      html: '<p>分段函数</p>',
      plainText: '分段函数',
    }

    const data = createPaperCanvasData(customPaper)
    const latexElements = data.main.filter((item) => item.type === 'latex')
    expect(latexElements).toHaveLength(1)
    expect(latexElements[0]?.value).toBe(multilineLatex)
    expect(latexElements[0]?.id).toBeTruthy()
    expect(latexElements[0]?.extension).toMatchObject({
      kind: 'paper-formula',
      paperItemId: customPaper.items[0]!.id,
      contentSlot: 'stem',
      nodeId: 'cases-1',
      ordinal: 0,
      sourceLatex: multilineLatex,
    })

    // 确认所有公式元素 id 唯一且无换行残片
    const formulaIds = latexElements.map((item) => item.id)
    expect(new Set(formulaIds).size).toBe(formulaIds.length)

    // 确认 horizontalRule 生成的 SEPARATOR 未被当作普通换行符覆写 rowFlex
    const separator = data.main.find((item) => item.type === 'separator')
    expect(separator).toBeDefined()
    expect(separator?.value).toBe('\n')
    expect(separator?.rowFlex).toBeUndefined()
  })

  it('places parent list prefix on its own line when first child is a nested list and saturates orderedList i32 bounds (B-07 & B-12)', () => {
    const nestedAndBoundedContent: RichContent = {
      schemaVersion: 2,
      editor: 'tiptap',
      editorVersion: '3.28.0',
      document: {
        type: 'doc',
        content: [
          {
            type: 'orderedList',
            content: [
              {
                type: 'listItem',
                content: [
                  {
                    type: 'bulletList',
                    content: [
                      { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '嵌套无序子项' }] }] },
                    ],
                  },
                ],
              },
            ],
          },
          {
            type: 'bulletList',
            content: [
              {
                type: 'listItem',
                content: [
                  {
                    type: 'orderedList',
                    content: [
                      { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '嵌套有序子项' }] }] },
                    ],
                  },
                ],
              },
            ],
          },
          {
            type: 'orderedList',
            attrs: { start: '2147483647' },
            content: [
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '上界首项' }] }] },
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '上界饱和项' }] }] },
            ],
          },
          {
            type: 'orderedList',
            attrs: { start: '-2147483648', reversed: true },
            content: [
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '下界首项' }] }] },
              { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '下界饱和项' }] }] },
            ],
          },
        ],
      },
      html: '<p>列表边界测试</p>',
      plainText: '列表边界测试',
    }

    const elements = richContentToCanvasElements(nestedAndBoundedContent)
    const renderedText = elements.map((item) => item.value).join('')
    expect(renderedText).toBe([
      '1. ',
      '• 嵌套无序子项',
      '• ',
      '1. 嵌套有序子项',
      '2147483647. 上界首项',
      '2147483647. 上界饱和项',
      '-2147483648. 下界首项',
      '-2147483648. 下界饱和项',
      '',
    ].join('\n'))
  })
})

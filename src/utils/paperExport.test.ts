import { describe, expect, it, vi } from 'vitest'
import type { Paper, WordTemplate } from '../types/domain'
import {
  inspectPaperExportContent,
  requiredTemplateAnchors,
  suggestedPaperDocxName,
  templateExportAvailability,
} from './paperExport'

function template(
  anchorNames: string[],
  packageKind: WordTemplate['packageKind'] = 'document',
): WordTemplate {
  return {
    id: 'template-1',
    name: '期末模板',
    fileName: '期末模板.docx',
    fileSha256Hex: '00'.repeat(32),
    fileByteSize: 1024,
    analysisStatus: 'ready',
    analysisSchemaVersion: 1,
    parserVersion: 'test',
    rowVersion: 1,
    createdAt: 1,
    updatedAt: 1,
    lastVerifiedAt: 1,
    isDefault: true,
    fileAvailable: true,
    regionConfigured: true,
    packageKind,
    anchors: anchorNames.map((name, index) => ({
      name,
      kind: 'paragraph_marker',
      partName: 'word/document.xml',
      replacementSpan: { start: index * 10, end: index * 10 + 1 },
      containerSpan: { start: index * 10, end: index * 10 + 2 },
      paragraphIndex: index,
    })),
    diagnostics: [],
  }
}

function paper(): Paper {
  return {
    id: 'paper-1',
    title: '测试试卷',
    compositionMode: 'manual',
    generationConfig: null,
    status: 'draft',
    exportContentMode: 'paper_only',
    subjectSummaryText: '数学',
    rowVersion: 1,
    createdAt: 1,
    updatedAt: 1,
    items: [{
      id: 'item-1',
      sourceQuestionId: 'question-1',
      position: 0,
      snapshot: {
        id: 'question-1',
        type: 'single_choice',
        stem: { schemaVersion: 1, html: '<p>题目</p>', plainText: '题目' },
        options: [{
          id: 'option-1',
          position: 0,
          content: { schemaVersion: 1, html: '<p>A</p>', plainText: 'A' },
        }],
        answer: { schemaVersion: 1, html: '<p>A</p>', plainText: 'A', sourceOoxml: '<m:oMath />' },
        explanation: { schemaVersion: 1, html: '', plainText: '' },
        subjectId: 'subject-1',
        chapterId: 'chapter-1',
        subjectName: '数学',
        chapterName: '第一章',
        tags: [],
        resourceRefs: [{
          nodeId: 'image-1',
          resourceId: 'resource-1',
          contentSlot: 'stem',
          optionId: null,
        }],
        createdAt: 1,
        updatedAt: 1,
        lastUsedAt: null,
        deletedAt: null,
        contentVersion: 1,
      },
    }],
  }
}

describe('paper export helpers', () => {
  it('maps each content mode to the required managed template regions', () => {
    expect(requiredTemplateAnchors('paper_only')).toEqual(['ZT_QUESTIONS'])
    expect(requiredTemplateAnchors('answers_only')).toEqual(['ZT_QUESTIONS'])
    expect(requiredTemplateAnchors('paper_answers_explanations')).toEqual(['ZT_QUESTIONS'])
  })

  it('rejects missing and duplicate required template regions', () => {
    expect(templateExportAvailability(template(['ZT_QUESTIONS']), 'paper_only').usable).toBe(true)
    expect(templateExportAvailability(template([]), 'paper_and_answers')).toMatchObject({
      usable: false,
      missingAnchors: ['ZT_QUESTIONS'],
    })
    expect(templateExportAvailability(template(['ZT_QUESTIONS', 'ZT_QUESTIONS']), 'paper_only').reason)
      .toContain('重复')
  })

  it('matches the backend document kind and supported-anchor rules', () => {
    expect(templateExportAvailability(template(['ZT_QUESTIONS'], 'template'), 'paper_only'))
      .toMatchObject({ usable: false, reason: expect.stringContaining('.docx') })
    expect(templateExportAvailability(template(['ZT_QUESTIONS', 'ZT_SCHOOL']), 'paper_only'))
      .toMatchObject({ usable: false, reason: expect.stringContaining('ZT_SCHOOL') })
    expect(templateExportAvailability(template(['ZT_QUESTIONS', 'ZT_TITLE', 'ZT_TITLE']), 'paper_only'))
      .toMatchObject({ usable: false, reason: expect.stringContaining('重复') })
  })

  it('builds a safe deterministic Windows docx filename', () => {
    const result = suggestedPaperDocxName(
      '  七年级:数学/期末?  ',
      '{title}_{date}.docx',
      new Date(2026, 6, 13),
    )
    expect(result).toBe('七年级_数学_期末__2026-07-13.docx')
  })

  it('checks only content slots included in the selected export mode', () => {
    const input = paper()
    expect(inspectPaperExportContent(input, 'paper_only')).toMatchObject({
      managedImageReferenceCount: 1,
      sourceOoxmlFragmentCount: 0,
      hasUnsupportedContent: false,
    })
    expect(inspectPaperExportContent(input, 'answers_only')).toMatchObject({
      managedImageReferenceCount: 0,
      sourceOoxmlFragmentCount: 1,
      hasUnsupportedContent: true,
    })
  })

  it('accepts managed HTML images, tables and editor formula nodes for rich DOCX export', () => {
    const input = paper()
    input.items[0].snapshot.stem.html = '<p>题目<img data-resource-id="resource-1"></p><table><tr><td>1</td></tr></table><p><span class="math-node" data-latex="x">x</span></p>'
    expect(inspectPaperExportContent(input, 'paper_only')).toMatchObject({
      inlineImageCount: 1,
      tableCount: 1,
      mathNodeCount: 1,
      unresolvedImageNodeCount: 0,
      malformedMathNodeCount: 0,
      hasUnsupportedContent: false,
    })
  })

  it('blocks every additional complex HTML signature rejected by the backend', () => {
    for (const html of [
      '<math><mi>x</mi></math>',
      '<svg><path /></svg>',
      '<img src="https://example.invalid/a.png">',
      '<span src="data:image/png;base64,AA">图片</span>',
      "<span src='data:image/png;base64,AA'>图片</span>",
      '<span class="katex">x</span>',
      '<span class="mathquill-rendered-math">x</span>',
    ]) {
      const input = paper()
      input.items[0].snapshot.resourceRefs = []
      input.items[0].snapshot.stem.html = html
      expect(inspectPaperExportContent(input, 'paper_only')).toMatchObject({
        complexHtmlFragmentCount: 1,
        hasUnsupportedContent: true,
      })
    }
  })

  it('uses DOM inspection so inequalities, apostrophes and plain-text KaTeX words never block export', () => {
    const input = paper()
    input.items[0].snapshot.resourceRefs = []
    input.items[0].snapshot.stem.html = [
      '<p>讨论 KaTeX 与 MathQuill 的区别：</p>',
      '<p><span class="math-node" data-latex="x > 1">x &gt; 1</span>',
      `<span class="math-node" data-latex="f'(x)=2x">f'(x)=2x</span>`,
      '<img alt="若 x > 0 时图示" data-resource-id="res-1" src="/managed/res-1.png"></p>',
    ].join('')
    expect(inspectPaperExportContent(input, 'paper_only')).toMatchObject({
      inlineImageCount: 1,
      mathNodeCount: 2,
      unresolvedImageNodeCount: 0,
      malformedMathNodeCount: 0,
      complexHtmlFragmentCount: 0,
      hasUnsupportedContent: false,
    })
  })

  it('blocks leading style/script tags and invalid nested tables while allowing managed data-url previews', () => {
    for (const badHtml of [
      '<style>.x{color:red}</style><p>正文</p>',
      '<script>alert(1)</script><p>正文</p>',
      '<p><span><table><tbody><tr><td>非法行内嵌表</td></tr></tbody></table></span></p>',
    ]) {
      const bad = paper()
      bad.items[0].snapshot.resourceRefs = []
      bad.items[0].snapshot.stem.html = badHtml
      expect(inspectPaperExportContent(bad, 'paper_only')).toMatchObject({
        hasUnsupportedContent: true,
      })
    }

    const validManagedPreview = paper()
    validManagedPreview.items[0].snapshot.resourceRefs = []
    validManagedPreview.items[0].snapshot.stem.html =
      '<p><img data-resource-id="res-preview-1" src="data:image/png;base64,iVBORw0KGgo=" alt="图"></p>'
    expect(inspectPaperExportContent(validManagedPreview, 'paper_only')).toMatchObject({
      inlineImageCount: 1,
      unresolvedImageNodeCount: 0,
      hasUnsupportedContent: false,
    })
  })

  it('catches stray closing div escape payloads and leading head style/script tags', () => {
    const strayEscape = paper()
    strayEscape.items[0]!.snapshot.resourceRefs = []
    strayEscape.items[0]!.snapshot.stem.html =
      '</div><script>alert(1)</script><img src="data:image/png;base64,AA==">'
    expect(inspectPaperExportContent(strayEscape, 'paper_only')).toMatchObject({
      inlineImageCount: 1,
      unresolvedImageNodeCount: 1,
      complexHtmlFragmentCount: 1,
      hasUnsupportedContent: true,
    })

    const leadingStyle = paper()
    leadingStyle.items[0]!.snapshot.resourceRefs = []
    leadingStyle.items[0]!.snapshot.stem.html = '<style>body{color:red}</style><p>题干</p>'
    expect(inspectPaperExportContent(leadingStyle, 'paper_only')).toMatchObject({
      complexHtmlFragmentCount: 1,
      hasUnsupportedContent: true,
    })

    const strayNestedTable = paper()
    strayNestedTable.items[0]!.snapshot.resourceRefs = []
    strayNestedTable.items[0]!.snapshot.stem.html =
      '</div><p><span><table><tbody><tr><td>行内嵌表</td></tr></tbody></table></span></p>'
    expect(inspectPaperExportContent(strayNestedTable, 'paper_only')).toMatchObject({
      complexHtmlFragmentCount: 1,
      hasUnsupportedContent: true,
    })
  })

  it('throws fail-closed error when DOMParser is unavailable', () => {
    vi.stubGlobal('DOMParser', undefined)
    try {
      const input = paper()
      input.items[0]!.snapshot.resourceRefs = []
      input.items[0]!.snapshot.stem.html = '<p>题目正文</p>'
      expect(() => inspectPaperExportContent(input, 'paper_only')).toThrow(/DOMParser/)

      // 空 HTML 不涉及 DOM 解析，保持安全返回
      const empty = paper()
      empty.items[0]!.snapshot.resourceRefs = []
      empty.items[0]!.snapshot.stem.html = '   '
      empty.items[0]!.snapshot.options = []
      expect(inspectPaperExportContent(empty, 'paper_only')).toMatchObject({
        complexHtmlFragmentCount: 0,
        hasUnsupportedContent: false,
      })
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('blocks unmanaged data-url attributes while allowing managed img data previews', () => {
    const inspectStem = (html: string) => {
      const input = paper()
      input.items[0]!.snapshot.resourceRefs = []
      input.items[0]!.snapshot.stem.html = html
      return inspectPaperExportContent(input, 'paper_only')
    }

    for (const badHtml of [
      '<p><img data-resource-id="   " src="data:image/png;base64,AA=="></p>',
      '<p><img src="data:image/png;base64,AA=="></p>',
      '<p><img data-resource-id="res-1" src="data:image/png;base64,AA=="><span src="data:image/png;base64,BB==">内联</span></p>',
      '<p><span data-resource-id="res-1" src="data:image/png;base64,BB==">非img节点</span></p>',
    ]) {
      expect(inspectStem(badHtml), `DOMParser should block: ${badHtml}`).toMatchObject({
        complexHtmlFragmentCount: 1,
        hasUnsupportedContent: true,
      })
    }
  })

  it('inspects rawtext tags, closing/declaration tags, class tokens, and nested tables accurately via DOMParser', () => {
    const inspectStem = (html: string) => {
      const domPaper = paper()
      domPaper.items[0]!.snapshot.resourceRefs = []
      domPaper.items[0]!.snapshot.stem.html = html
      return inspectPaperExportContent(domPaper, 'paper_only')
    }

    // 1. 原始文本标签（script/style/title/textarea/xmp/iframe/noembed/noframes/plaintext）内文本中的伪 <img> 不误扫
    for (const [html, expected] of [
      [
        '<textarea><img src="data:image/png;base64,AA=="><table><tr><td>1</td></tr></table></textarea><p>正文</p>',
        { inlineImageCount: 0, tableCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<title><img src="https://evil.example/a.png"></title><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<xmp><img src="x"></xmp><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<noembed><img src="x"></noembed><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<noframes><img src="x"></noframes><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<p>正文</p><plaintext><img src="x"><table><tr><td>1</td></tr></table>',
        { inlineImageCount: 0, tableCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<script>var s = "<img src=\\"x\\">";</script><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: true },
      ],
      [
        '<style>/* <img src="x"> */</style><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: true },
      ],
      [
        '<iframe><img src="x"></iframe><p>正文</p>',
        { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: true },
      ],
    ] as const) {
      expect(inspectStem(html), `DOMParser result for ${html}`).toMatchObject(expected)
    }

    // 2. 闭合标签属性与声明/伪注释完整跳至 >，绝不钻入内部
    for (const html of [
      `<p>正文</p title="<img src='x'>">`,
      `<p><span>正文</span data-x="<script>alert(1)</script>"></p>`,
      '<! bogus <img src="x">><p>正文</p>',
      `<?xml version="1.0" data="<img src='x'>"?><p>正文</p>`,
      '<!DOCTYPE html><p>正文</p>',
    ]) {
      expect(inspectStem(html), `DOMParser should allow ${html}`).toMatchObject({
        inlineImageCount: 0,
        unresolvedImageNodeCount: 0,
        hasUnsupportedContent: false,
      })
    }

    // 3. class 按空白拆词精确比对：custom-math-node 不误判为 math-node，合法与非法旧公式类准确区分
    for (const [html, expected] of [
      [
        '<p><span class="custom-math-node">普通文本</span><span class="math-node-wrapper">包装</span><span class="custom-katex custom-mathquill">自定义</span></p>',
        { mathNodeCount: 0, malformedMathNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<p><span class="foo math-node bar">缺少latex</span></p>',
        { mathNodeCount: 1, malformedMathNodeCount: 1, hasUnsupportedContent: true },
      ],
      [
        '<p><span class="foo math-node bar" data-latex="x^2">公式</span></p>',
        { mathNodeCount: 1, malformedMathNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<p><span class="foo katex bar">旧公式</span></p>',
        { hasUnsupportedContent: true },
      ],
      [
        '<p><span class="mathquill-rendered-math">旧公式</span></p>',
        { hasUnsupportedContent: true },
      ],
    ] as const) {
      expect(inspectStem(html), `DOMParser class match for ${html}`).toMatchObject(expected)
    }

    // 4. 非法嵌套表校验：拦截行内嵌表与 caption 嵌表，放行 td/th 内合法嵌表
    for (const [html, expected] of [
      [
        '<p><span><table><tbody><tr><td>行内嵌表</td></tr></tbody></table></span></p>',
        { hasUnsupportedContent: true },
      ],
      [
        '<strong><table><tbody><tr><td>加粗嵌表</td></tr></tbody></table></strong>',
        { hasUnsupportedContent: true },
      ],
      [
        '<table><caption><table><tbody><tr><td>表题嵌表</td></tr></tbody></table></caption><tbody><tr><td>1</td></tr></tbody></table>',
        { hasUnsupportedContent: true },
      ],
      [
        '<table><tbody><tr><td><span><table><tbody><tr><td>单元格行内嵌表</td></tr></tbody></table></span></td></tr></tbody></table>',
        { hasUnsupportedContent: true },
      ],
      [
        '<table><tbody><tr><td><table><tbody><tr><td>合法嵌表</td></tr></tbody></table></td></tr></tbody></table>',
        { tableCount: 2, hasUnsupportedContent: false },
      ],
      [
        '<table><tbody><tr><th><table><tbody><tr><td>表头合法嵌表</td></tr></tbody></table></th></tr></tbody></table>',
        { tableCount: 2, hasUnsupportedContent: false },
      ],
    ] as const) {
      expect(inspectStem(html), `DOMParser nested table check for ${html}`).toMatchObject(expected)
    }

    // 孤立表外 <caption><table>...</table></caption> 按 HTML5 `in body` 规则忽略孤立 <caption>，安全放行
    expect(inspectStem('<caption><table><tr><td>表外孤立表题</td></tr></table></caption>')).toMatchObject({
      tableCount: 1,
      hasUnsupportedContent: false,
    })
  })

  it('handles non-ASCII case-expanding characters, implicit table closing, inert templates, entities, and AFE rules via DOMParser', () => {
    const inspectStem = (html: string) => {
      const domPaper = paper()
      domPaper.items[0]!.snapshot.resourceRefs = []
      domPaper.items[0]!.snapshot.stem.html = html
      return inspectPaperExportContent(domPaper, 'paper_only')
    }

    const cases: ReadonlyArray<readonly [string, Partial<ReturnType<typeof inspectPaperExportContent>>]> = [
      // 非 ASCII 大小写膨胀字符与原始文本标签
      [
        '<p>İstanbul</p><textarea>İİİ</textarea><p><img src="https://evil.example/a.png"></p><table><tr><td>1</td></tr></table>',
        { inlineImageCount: 1, unresolvedImageNodeCount: 1, tableCount: 1, hasUnsupportedContent: true },
      ],
      [
        '<title>İstanbul 测验</title><p><img data-resource-id="res-1" src="/managed/1.png"></p>',
        { inlineImageCount: 1, unresolvedImageNodeCount: 0, hasUnsupportedContent: false },
      ],
      [
        '<textarea>İstanbul </textareaFake>İ</textarea ><p><span class="math-node" data-latex="x^2">x^2</span></p>',
        { mathNodeCount: 1, malformedMathNodeCount: 0, hasUnsupportedContent: false },
      ],
      // 合法并列表格与非法嵌套表
      ['<table><tr><td>1</td></tr><table><tr><td>2</td></tr></table>', { tableCount: 2, hasUnsupportedContent: false }],
      ['<table><tr><td><table><tr><td>1</td></tr><table><tr><td>2</td></tr></table></td></tr></table>', { tableCount: 3, hasUnsupportedContent: false }],
      ['<table><caption><table><tr><td>表题嵌表</td></tr></table></caption></table>', { hasUnsupportedContent: true }],
      ['<span><table><tr><td>1</td></tr><table><tr><td>2</td></tr></table></span>', { hasUnsupportedContent: true }],
      // 异常属性与惰性 <template> 子树
      ['<p ="><script>alert(1)</script>', { hasUnsupportedContent: true }],
      ['<p a="1"=="><script>alert(1)</script>">合法引号包裹</p>', { hasUnsupportedContent: false }],
      ['<template><script>alert(1)</script><img src="https://evil.example/a.png"><table><tr><td>1</td></tr></table></template><p>正文</p>', {
        inlineImageCount: 0,
        tableCount: 0,
        unresolvedImageNodeCount: 0,
        hasUnsupportedContent: false,
      }],
      ['<template class="katex"><p>x</p></template>', { hasUnsupportedContent: true }],
      // 表外孤立表格标签、外来命名空间与实体解码
      ['<span><td><table><tr><td>A</td></tr></table></td></span>', { tableCount: 1, hasUnsupportedContent: true }],
      ['<td rowspan="2">孤立合并格</td>', { tableCount: 0, hasUnsupportedContent: false }],
      ['<table><tr><td rowspan="2">表内合并格</td></tr></table>', { tableCount: 1, hasUnsupportedContent: true }],
      ['<svg><![CDATA[<img src="https://evil.example/a.png">]]></svg>', { inlineImageCount: 0, unresolvedImageNodeCount: 0, hasUnsupportedContent: true }],
      ['<span class="foo&#32;katex">x</span>', { hasUnsupportedContent: true }],
      ['<span class="&#x6b;atex">x</span>', { hasUnsupportedContent: true }],
      ['<span class="&amp;#107;atex">x</span>', { hasUnsupportedContent: false }],
      ['<source src="data&#58image/png;base64,AA==">', { hasUnsupportedContent: true }],
      ['<source src="data&colon;image&sol;png;base64,AA==">', { hasUnsupportedContent: true }],
      // AFE 活跃格式重建与 no-quirks mode
      ['<p><b>标题</p> <table><tr><td>1</td></tr></table>', { tableCount: 1, hasUnsupportedContent: true }],
      ['<p><b>标题</b></p> <table><tr><td>1</td></tr></table>', { tableCount: 1, hasUnsupportedContent: false }],
      ['<!DOCTYPE html><p><span><table><tr><td>1</td></tr></table>', { tableCount: 1, hasUnsupportedContent: false }],
      ['<p><span><table><tr><td>1</td></tr></table>', { tableCount: 1, hasUnsupportedContent: true }],
    ]

    for (const [html, expected] of cases) {
      expect(inspectStem(html), `DOMParser check for ${html}`).toMatchObject(expected)
    }
  })
})

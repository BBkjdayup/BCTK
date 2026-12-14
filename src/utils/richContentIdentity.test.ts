import { expect, it } from 'vitest'
import { markerType } from './orderedList'
import { editorDocumentHtml } from './publicationHtml'
import { richContentIdentity } from './richContentIdentity'
import { decorationState } from './underline'

it('preserves code indentation, block boundaries and explicit item numbers', () => {
  const key = (html: string) => richContentIdentity({schemaVersion:1,html,plainText:''},()=>undefined).key
  for (const [left,right] of [
    ['<pre><code>if x:\n    print(x)</code></pre>','<pre><code>if x:\nprint(x)</code></pre>'],
    ['<p>    print(x)</p>','<p>print(x)</p>'],
    ['<pre>AX</pre><pre>BY</pre>','<pre>AXBY</pre>'],
    ['<p><code>x  + y</code></p>','<p><code>x + y</code></p>'],
    ['<ol><li value="8">x</li></ol>','<ol><li>x</li></ol>'],
  ]) expect(key(left!)).not.toBe(key(right!))
})

it('keys list type and the effective starting ordinal of a reversed list', () => {
  const key = (attrs: string) => richContentIdentity({schemaVersion:1,html:'<ol '+attrs+'><li>甲</li><li>乙</li></ol>',plainText:''},()=>undefined).key
  expect(key('reversed')).toBe(key('reversed start="2"'))
  expect(key('reversed')).not.toBe(key('reversed start="1"'))
  expect(key('type="A" start="3"')).not.toBe(key('start="3"'))
})

it('compares CSS and HTML list markers by their effective type', () => {
  const key = (style:string) => richContentIdentity({schemaVersion:1,html:'<ol start="3" '+style+'><li>甲</li></ol>',plainText:''},()=>undefined).key
  expect(key('style="list-style-type:upper-latin"')).toBe(key('type="A"'))
  expect(key('style="list-style-type:upper-alpha"')).not.toBe(key(''))
})

it.each(['list-style:none','list-style-type:decimal-leading-zero','list-style:upper-alpha inside none'])('preserves a distinctive marker in the fingerprint: %s', style => {
  const key=(s:string)=>richContentIdentity({schemaVersion:1,html:'<ol style="'+s+'"><li>甲</li></ol>',plainText:''},()=>undefined).key
  expect(key(style)).not.toBe(key('list-style:decimal'))
})

it('keys the marked letter and bullet style and withholds unverifiable comparisons', () => {
  const identity = (html:string) => richContentIdentity({schemaVersion:1,html,plainText:''},()=>undefined)
  expect(identity('<u>风</u>向').key).not.toBe(identity('风<u>向</u>').key)
  expect(identity('<ul style="list-style:none"><li>甲</li></ul>').key)
    .not.toBe(identity('<ul style="list-style:square"><li>甲</li></ul>').key)
  expect(identity('<ul style="list-style-type:lower-greek"><li>甲</li></ul>').comparable).toBe(false)
})

it('preserves meaningful text decorations, list shorthand defaults and their equivalent HTML forms', () => {
  const key = (html:string) => richContentIdentity({schemaVersion:1,html,plainText:'甲'},()=>undefined).key
  for (const [a,b] of [['<strong>甲</strong>','甲'],['<s>甲</s>','甲'],['<u>甲</u>','<u style="text-decoration:underline double">甲</u>'],['<ul style="list-style:inside"><li>甲</li></ul>','<ul style="list-style-type:decimal"><li>甲</li></ul>']]) expect(key(a!)).not.toBe(key(b!))
  for (const [source, semantic] of [['font-weight:bold','strong'],['text-decoration:line-through','s']]) {
    expect(key('<span style="'+source+'">甲</span>')).toBe(key('<'+semantic+'>甲</'+semantic+'>'))
    expect(key('<span style="'+source+'">甲</span>')).not.toBe(key('甲'))
  }
  expect(key('<span style="text-decoration:underline double !important;text-decoration:none">甲</span>')).toBe(key('<u style="text-decoration:underline double">甲</u>'))
  expect(key('<span style="text-decoration:underline">甲</span>')).toBe(key('<u>甲</u>'))
  expect(key('<b>甲</b>')).toBe(key('<strong>甲</strong>'))
  expect(key('<p style="text-decoration:underline double">甲</p>')).toBe(key('<p><u style="text-decoration:underline double">甲</u></p>'))
  expect(key('<u style="text-decoration:none">甲</u>')).toBe(key('甲'))
})

it('preserves orderedList reversed/type/style and listItem value through Tiptap schema roundtrip', async () => {
  const { editorDocumentHtml } = await import('./publicationHtml')
  const doc = {
    type: 'doc',
    content: [{
      type: 'orderedList',
      attrs: { start: 3, reversed: true, type: 'A', style: 'list-style-type:upper-alpha' },
      content: [
        { type: 'listItem', attrs: { value: 5 }, content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }] },
        { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }] },
      ],
    }],
  }
  const html = editorDocumentHtml(doc)
  expect(html).toContain('reversed')
  expect(html).toContain('type="A"')
  expect(html).toContain('value="5"')
  const identity = richContentIdentity({ schemaVersion: 2, html, plainText: '甲\n乙', document: doc }, () => undefined)
  expect(identity.comparable).toBe(true)
})

it('handles nested semantic overrides and disabled semantic tags with remaining styles', async () => {
  const { normalizeUnderlines } = await import('./underline')
  const doc1 = new DOMParser().parseFromString('<strong>粗体<span style="font-weight:normal">正常</span></strong>', 'text/html')
  normalizeUnderlines(doc1)
  expect(doc1.body.innerHTML).toBe('<strong>粗体</strong><span style="font-weight:normal">正常</span>')

  const doc2 = new DOMParser().parseFromString('<strong style="font-weight:normal;font-style:italic">斜体<span style="font-style:normal">正体</span></strong>', 'text/html')
  normalizeUnderlines(doc2)
  expect(doc2.body.innerHTML).toBe('<em>斜体</em><span style="font-style:normal">正体</span>')
})

it('preserves orderedList reversed without fabricating start=1 and keeps explicit reversed start=1', async () => {
  const { editorDocumentHtml } = await import('./publicationHtml')
  const reversedOnlyDoc = {
    type: 'doc',
    content: [{
      type: 'orderedList',
      attrs: { reversed: true },
      content: [
        { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }] },
        { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }] },
      ],
    }],
  }
  const reversedOnlyHtml = editorDocumentHtml(reversedOnlyDoc)
  expect(reversedOnlyHtml).toContain('reversed')
  expect(reversedOnlyHtml).not.toContain('start="1"')

  const reversedStartOneDoc = {
    type: 'doc',
    content: [{
      type: 'orderedList',
      attrs: { start: 1, reversed: true },
      content: [
        { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '甲' }] }] },
        { type: 'listItem', content: [{ type: 'paragraph', content: [{ type: 'text', text: '乙' }] }] },
      ],
    }],
  }
  const reversedStartOneHtml = editorDocumentHtml(reversedStartOneDoc)
  expect(reversedStartOneHtml).toContain('start="1"')
  expect(reversedStartOneHtml).toContain('reversed')

  expect(
    richContentIdentity({ schemaVersion: 2, html: '<ol reversed><li><p>甲</p></li><li><p>乙</p></li></ol>', plainText: '甲\n乙', document: reversedOnlyDoc }, () => undefined).comparable,
  ).toBe(true)
  expect(
    richContentIdentity({ schemaVersion: 2, html: '<ol reversed start="1"><li><p>甲</p></li><li><p>乙</p></li></ol>', plainText: '甲\n乙', document: reversedStartOneDoc }, () => undefined).comparable,
  ).toBe(true)
})

it('canonicalizes multi-child nested inline marks and ignores blank data-latex nodes', () => {
  const doc = {
    type: 'doc',
    content: [{
      type: 'paragraph',
      content: [
        { type: 'text', text: '这是', marks: [{ type: 'underline' }] },
        { type: 'text', text: '重点', marks: [{ type: 'underline' }, { type: 'bold' }] },
      ],
    }],
  }
  const identity = richContentIdentity(
    { schemaVersion: 2, html: '<p><u>这是<strong>重点</strong></u></p>', plainText: '这是重点', document: doc },
    () => undefined,
  )
  expect(identity.comparable).toBe(true)

  const blankFormulaA = richContentIdentity(
    { schemaVersion: 1, html: '<p>题目<span data-latex="   "></span></p>', plainText: '题目' },
    () => undefined,
  )
  const blankFormulaB = richContentIdentity(
    { schemaVersion: 1, html: '<p>题目</p>', plainText: '题目' },
    () => undefined,
  )
  expect(blankFormulaA.key).toBe(blankFormulaB.key)
})

it('preserves child li list-style without polluting parent ol and matches inline marks on formulas', () => {
  const mixedListDoc = {
    type: 'doc',
    content: [{
      type: 'orderedList',
      attrs: { start: null, type: null },
      content: [
        { type: 'listItem', attrs: { style: 'list-style-type: upper-alpha' }, content: [{ type: 'paragraph', content: [{ type: 'text', text: '一' }] }] },
        { type: 'listItem', attrs: {}, content: [{ type: 'paragraph', content: [{ type: 'text', text: '二' }] }] },
      ],
    }],
  }
  const mixedListHtml = editorDocumentHtml(mixedListDoc)
  expect(mixedListHtml.startsWith('<ol>')).toBe(true)
  expect(
    richContentIdentity(
      { schemaVersion: 2, html: '<ol><li style="list-style-type: upper-alpha"><p>一</p></li><li><p>二</p></li></ol>', plainText: '一\n二', document: mixedListDoc },
      () => undefined,
    ).comparable,
  ).toBe(true)

  // 空 list-style 简写及空 img 不应误标为不可比较
  expect(
    richContentIdentity({ schemaVersion: 1, html: '<ul style="list-style: "><li><p>项</p></li></ul>', plainText: '项' }, () => undefined).comparable,
  ).toBe(true)
  expect(
    richContentIdentity({ schemaVersion: 1, html: '<p>文<img></p>', plainText: '文' }, () => undefined).comparable,
  ).toBe(true)
})

it('preserves custom table width, row minHeight, cellMinWidth=40 and normalizes uppercase image UUIDs', () => {
  const tableDoc = {
    type: 'doc',
    content: [{
      type: 'table',
      attrs: { width: 520 },
      content: [{
        type: 'tableRow',
        attrs: { minHeight: 48 },
        content: [
          { type: 'tableHeader', attrs: { colwidth: [180] }, content: [{ type: 'paragraph', content: [{ type: 'text', text: '项目' }] }] },
          { type: 'tableCell', attrs: {}, content: [{ type: 'paragraph', content: [{ type: 'text', text: '数值' }] }] },
        ],
      }],
    }],
  }
  const html = editorDocumentHtml(tableDoc)
  expect(html).toContain('data-table-width="520"')
  expect(html).toContain('data-row-min-height="48"')
  expect(html).toContain('width: 180px')
  expect(html).toContain('min-width: 40px')

  const lowerId = '018f4b00-0000-7000-8000-000000000099'
  const upperId = lowerId.toUpperCase()
  const hashes = new Map([[lowerId, 'sha256:abc']])
  const imgDoc = {
    type: 'doc',
    content: [{
      type: 'paragraph',
      content: [{ type: 'image', attrs: { resourceId: upperId, src: '', alt: '' } }],
    }],
  }
  const idResult = richContentIdentity(
    { schemaVersion: 2, html: `<p><img data-resource-id="${lowerId}" src="" alt=""></p>`, plainText: '', document: imgDoc },
    id => hashes.get(id),
  )
  expect(idResult.comparable).toBe(true)
})

it('compares item ordinals at the signed 32-bit bounds used for publication', () => {
  const key = (value: string) => richContentIdentity({
    schemaVersion: 1,
    html: '<ol start="3"><li' + value + '>甲</li><li>乙</li></ol>',
    plainText: '甲乙',
  }, () => undefined).key
  expect(key(' value="2147483648"')).toBe(key(''))
  expect(key(' value="-2147483649"')).toBe(key(''))
  expect(key(' value="2147483647"')).not.toBe(key(''))
  expect(key(' value="-2147483648"')).not.toBe(key(''))
})

it('aligns ASCII CSS whitespace tokenization, list-style shorthands and whitespace-only sourceOoxml with Rust', () => {
  const doc = new DOMParser().parseFromString('', 'text/html')

  // M6-c：orderedList markerType 仅按 CSS ASCII 空白拆分，不拆分 NBSP；空声明忽略；inside 归为 disc
  const ulNbsp = doc.createElement('ul')
  ulNbsp.setAttribute('style', 'list-style: inside\u00a0decimal')
  expect(markerType(ulNbsp)).toBe('unsupported')

  const ulEmpty = doc.createElement('ul')
  ulEmpty.setAttribute('style', 'list-style: ; list-style-type:')
  expect(markerType(ulEmpty)).toBe('')

  const ulInside = doc.createElement('ul')
  ulInside.setAttribute('style', 'list-style: inside')
  expect(markerType(ulInside)).toBe('disc')

  // M6-d：underline decorationState 不按 NBSP 拆词（text-decoration 与 font-style: oblique 角度均对齐 Rust）
  const spanDecorNbsp = doc.createElement('span')
  spanDecorNbsp.setAttribute('style', 'text-decoration: underline\u00a0dotted')
  expect(decorationState(spanDecorNbsp).line).toBeUndefined()

  const spanObliqueNbsp = doc.createElement('span')
  spanObliqueNbsp.setAttribute('style', 'font-style: oblique\u00a020deg')
  expect(decorationState(spanObliqueNbsp).italic).toBe(false)

  const spanObliqueAscii = doc.createElement('span')
  spanObliqueAscii.setAttribute('style', 'font-style: oblique 20deg')
  expect(decorationState(spanObliqueAscii).italic).toBe(true)

  // M6-e：纯空白 sourceOoxml 与无 sourceOoxml 生成完全一致的指纹
  const plain = richContentIdentity({ schemaVersion: 1, html: '<p>题目</p>', plainText: '题目' }, () => undefined)
  const blankOoxml = richContentIdentity(
    { schemaVersion: 1, html: '<p>题目</p>', plainText: '题目', sourceOoxml: '  \t\n  ' },
    () => undefined,
  )
  expect(blankOoxml).toEqual(plain)
})

it('preserves leading whitespace in plainText fallback, skips data-latex on script/style/template and normalizes 32-hex/braced UUIDs', () => {
  // 1. 纯文本回退路径保留行首空白，对齐 Rust content_identity.rs
  const indentedPlain = richContentIdentity({ schemaVersion: 1, html: '', plainText: '    print(x)' }, () => undefined)
  const unindentedPlain = richContentIdentity({ schemaVersion: 1, html: '', plainText: 'print(x)' }, () => undefined)
  const indentedHtml = richContentIdentity({ schemaVersion: 1, html: '<p>    print(x)</p>', plainText: '' }, () => undefined)
  expect(indentedPlain.key).not.toBe(unindentedPlain.key)
  expect(indentedPlain.key).toBe(indentedHtml.key)

  // 2. script/style/template 携带 data-latex 时必须直接跳过，不得作为有效公式参与指纹
  const baseline = richContentIdentity({ schemaVersion: 1, html: '<p>正文</p>', plainText: '正文' }, () => undefined)
  for (const tag of ['script', 'style', 'template']) {
    const withHiddenLatex = richContentIdentity(
      { schemaVersion: 1, html: `<p>正文</p><${tag} data-latex="x^2">x^2</${tag}>`, plainText: '正文' },
      () => undefined,
    )
    expect(withHiddenLatex.key).toBe(baseline.key)
  }

  // 3. 32 位纯 hex、可选花括号 {...} 与标准 36 位连字符 UUID 全部规范化为小写 8-4-4-4-12
  const canonical = '018f4b00-0000-7000-8000-000000000099'
  const hex32 = '018F4B00000070008000000000000099'
  const bracedHyphen = `{${canonical.toUpperCase()}}`
  const bracedHex32 = `{${hex32}}`
  const hashes = new Map([[canonical, 'sha256:img-1']])

  const keyWithHash = (id: string) => richContentIdentity(
    { schemaVersion: 1, html: `<p><img data-resource-id="${id}"></p>`, plainText: '' },
    (lookup) => hashes.get(lookup),
  )
  const canonicalId = keyWithHash(canonical)
  expect(canonicalId.comparable).toBe(true)
  expect(keyWithHash(hex32)).toEqual(canonicalId)
  expect(keyWithHash(bracedHyphen)).toEqual(canonicalId)
  expect(keyWithHash(bracedHex32)).toEqual(canonicalId)

  // 未解析图片时 unresolved key 同样使用规范化后的标准小写 UUID
  const unresolvedCanonical = richContentIdentity(
    { schemaVersion: 1, html: `<p><img data-resource-id="${canonical}"></p>`, plainText: '' },
    () => undefined,
  ).key
  expect(
    richContentIdentity(
      { schemaVersion: 1, html: `<p><img data-resource-id="${bracedHex32}"></p>`, plainText: '' },
      () => undefined,
    ).key,
  ).toBe(unresolvedCanonical)
})

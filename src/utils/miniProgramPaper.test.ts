import { describe, expect, it } from 'vitest'
import { miniProgramPaper, identicalLearnerOptions } from './miniProgramPaper'
import { plainTextRichContent } from './richContent'
import type { Paper, Question } from '../types/domain'

function legacyHtml(html: string) { return {schemaVersion:1 as const, html, plainText:''} }

function paper(answer = 'A、C'): Paper {
  const rich = plainTextRichContent
  const question = { type: 'multiple_choice', stem: rich('选择符合条件的选项'), answer: rich(answer), explanation: rich('解析'),
    options: ['一', '二', '三'].map((text, i) => ({ id: 'option-' + i, position: i, content: rich(text) })),
  } as Question
  return { id: 'paper-1', title: '测试卷', status: 'saved', rowVersion: 2, items: [{ id: 'item-1', position: 0, snapshot: question }] } as Paper
}
describe('mini program publication snapshots', () => {
  it('preserves list ordinals and table cells when legacy CSS decorates an entire block', () => {
    const source = paper('B'), q = source.items[0]!.snapshot
    q.options[0]!.content = legacyHtml('<ol reversed style="text-decoration:underline"><li>甲</li><li>乙</li></ol>')
    q.options[1]!.content = legacyHtml('<table style="text-decoration:underline double"><tr><td>丙</td><td>丁</td></tr></table>')
    const options = miniProgramPaper(source).questions[0]!.options
    expect(options[0]!.content).toContain('2. <u>甲</u>')
    expect(options[0]!.content).toContain('1. <u>乙</u>')
    const table = new DOMParser().parseFromString(options[1]!.content,'text/html')
    expect([...table.querySelectorAll('tr > td > u')].map(cell=>cell.textContent)).toEqual(['丙','丁'])
  })

  it.each([true, false])('uses the editor for the visible formula, plain choices and answer key, preflight=%s', preflight => {
    const p = paper('B'), q = p.items[0]!.snapshot
    q.type = 'single_choice'
    const stale = '<p><span data-latex="x^2"></span></p>'
    q.stem = { ...plainTextRichContent('平方'), html:stale, document:{type:'doc',content:[
      {type:'paragraph',content:[{type:'mathNode',attrs:{latex:'y^2'}}]}]} }
    q.options = ['NaCl','KCl'].map((text, position) => ({id:'option-' + position, position,
      content:{...plainTextRichContent(text), html:stale}}))
    q.answer.html = '<p><sup>B</sup></p>'
    const media = new Map([['formula:y^2', {id:'y', width:40}]])
    const saved = miniProgramPaper(p, undefined, media, preflight).questions[0]!
    expect(saved.stem).toContain('alt="y^2"')
    expect(saved.options.map(o => o.content)).toEqual(['<p>NaCl</p>', '<p>KCl</p>'])
    expect(saved.answer).toBe('<p>B</p>')
    expect(saved.correctChoices).toEqual(['option-1'])
    q.answer = legacyHtml('<p><sup>B</sup></p>')
    expect(() => miniProgramPaper(p, undefined, media, preflight)).toThrow('正确选项无法确定')
  })
  it.each([true,false])('preserves heading breaks and ordered-list numbering, preflight=%s', preflight => {
    const p = paper('B'), q = p.items[0]!.snapshot
    q.options[0]!.content = legacyHtml('<p>NewYork</p>')
    q.options[1]!.content = legacyHtml('<h2>New</h2><h3>York</h3>')
    q.options[2]!.content = legacyHtml('<ol start="3"><li><p>one</p></li><li>two</li></ol>')
    const saved = miniProgramPaper(p, undefined, undefined, preflight).questions[0]!
    expect(saved.options.map(o => o.content)).toEqual(['<p>NewYork</p>', '<p>New</p><p>York</p>', '<p>3. one</p><div>4. two</div>'])
    expect(saved.correctChoices).toEqual(['option-1'])
  })
  it('keeps a cache-only attachment alongside matching editor text', () => {
    const p = paper()
    p.items[0]!.snapshot.stem = {...plainTextRichContent('图示'),html:'<p>图示<img data-resource-id="old"></p>'}
    expect(miniProgramPaper(p, undefined, new Map([['image:old',{id:'kept',width:32}]])).questions[0]!.stem).toContain('tkasset:kept')
  })
  it('publishes distinct editor formulas even when two cached options refer to the same formula', () => {
    const p = paper('B'), q = p.items[0]!.snapshot
    q.type = 'single_choice'
    const media = new Map(['x^2','y^2'].map((latex, i) => ['formula:' + latex, {id:'asset-' + i, width:30}]))
    q.options.slice(0, 2).forEach((option, i) => {
      const latex = i === 0 ? 'x^2' : 'y^2'
      option.content = {schemaVersion:2, editor:'tiptap', plainText:latex, html:'<p><span data-latex="x^2"></span></p>',
        document:{type:'doc',content:[{type:'paragraph',content:[{type:'mathNode',attrs:{latex}}]}]}}
    })
    expect(miniProgramPaper(p, undefined, undefined, true).questions[0]!.correctChoices).toEqual(['option-1'])
    const saved = miniProgramPaper(p, undefined, media).questions[0]!
    expect(saved.options[0]!.content).toContain('asset-0')
    expect(saved.options[1]!.content).toContain('asset-1')
    expect(saved.correctChoices).toEqual(['option-1'])
  })
  it.each([true, false])('recovers the only nonempty legacy subjective answer and refuses an empty reference, preflight=%s', preflight => {
    const p = paper(), q = p.items[0]!.snapshot
    q.type = 'short_answer'; q.options = []
    q.answer = {schemaVersion:2, editor:'tiptap', plainText:'H₂O', html:'<p>H₂O</p>',
      document:{type:'doc',content:[{type:'paragraph'}]}}
    const publish = () => miniProgramPaper(p, undefined, undefined, preflight).questions[0]!.answer
    expect(publish()).toBe('<p>H₂O</p>')
    q.answer.html = '<p></p>'
    expect(publish()).toBe('H₂O')
    q.answer.plainText = ''
    expect(publish).toThrow('参考答案为空')
  })
  it.each([[true, '  '], [false, '  '], [true, '<p>x2</p>'], [false, '<p>x2</p>']] as const)('publishes the editor marks and original option IDs, preflight=%s html=%s', (preflight, html) => {
    const p = paper('A'), q = p.items[0]!.snapshot
    q.type = 'single_choice'
    for (const [i, type] of ['superscript', 'subscript'].entries()) {
      q.options[i]!.content = {schemaVersion:2, editor:'tiptap', html, plainText:'x2',
        document:{type:'doc',content:[{type:'paragraph',content:[{type:'text',text:'x'},{type:'text',text:'2',marks:[{type}]}]}]}}
    }
    const result = miniProgramPaper(p, undefined, undefined, preflight).questions[0]!
    expect(result.options.slice(0, 2).map(o => o.content)).toEqual(['<p>x<sup>2</sup></p>', '<p>x<sub>2</sub></p>'])
    expect(result.correctChoices).toEqual([q.options[0]!.id])
    q.options[0]!.content.html = ''
    q.options[0]!.content.document = {type:'doc',content:[{type:'unknownEquation'}]}
    expect(() => miniProgramPaper(p, undefined, undefined, preflight)).toThrow('文档结构')
  })
  it('publishes grouped multiple-choice keys and keeps a single compact literal distinct from keys', () => {
    const p = paper('AB CD'), q = p.items[0]!.snapshot
    q.options.push({id:'fourth',position:3,content:plainTextRichContent('AB')})
    expect(miniProgramPaper(p).questions[0]!.correctChoices).toEqual(q.options.map(o => o.id))
    q.type = 'single_choice'; q.answer = plainTextRichContent('AB')
    expect(miniProgramPaper(p).questions[0]!.correctChoices).toEqual(['fourth'])
    q.options[1]!.content = plainTextRichContent('AB')
    expect(() => miniProgramPaper(p)).toThrow('无法确定')
  })
  it('publishes a stale plain-text option from the same editor document used for its correct ID', () => {
    const p = paper(), q = p.items[0]!.snapshot
    q.type = 'single_choice'; q.answer = plainTextRichContent('KCl')
    q.options[0]!.content = plainTextRichContent('NaCl')
    q.options[1]!.content = { ...plainTextRichContent('KCl'), html: '<p>NaCl</p>' }
    const published = miniProgramPaper(p).questions[0]!
    expect(published.options.slice(0, 2).map(option => option.content)).toEqual(['<p>NaCl</p>', '<p>KCl</p>'])
    expect(published.correctChoices).toEqual(['option-1'])
  })
  it('uses the plain editor value for a stale superscript and reports media present only in the conflicting cache', () => {
    const p = paper('A')
    const choice = p.items[0]!.snapshot.options[0]!
    choice.content = { ...plainTextRichContent('x2'), html:'<p>x<sup>2</sup></p>' }
    expect(miniProgramPaper(p).questions[0]!.options[0]!.content).toBe('<p>x2</p>')
    choice.content.html = '<p>x<sup>2</sup><img data-resource-id="diagram"></p>'
    expect(() => miniProgramPaper(p, undefined, undefined, true)).toThrow('图片、公式或表格不一致')
  })
  it.each(['ℂ', 'ℝ', 'New York', 'A B', 'AB CD', 'Version 2. Final'])('publishes the unique literal %s by its actual option ID', literal => {
    const p = paper(), q = p.items[0]!.snapshot
    q.type = 'single_choice'; q.answer = plainTextRichContent(literal)
    q.options[0]!.content = plainTextRichContent(literal)
    expect(miniProgramPaper(p).questions[0]!.correctChoices).toEqual(['option-0'])
    q.options[1]!.content = plainTextRichContent(literal)
    expect(() => miniProgramPaper(p)).toThrow('无法确定')
    q.answer = plainTextRichContent('Ｃ')
    expect(miniProgramPaper(p).questions[0]!.correctChoices).toEqual(['option-2'])
  })
  it('retains source identity, revision, stable classifications and proportional image size', () => {
    const p = paper(), q = p.items[0]!.snapshot
    Object.assign(q, { id:'source-question',contentVersion:7,subjectId:'subject',subjectName:'数学',chapterId:'chapter',chapterName:'函数',unitId:'unit',unitName:'函数性质',tags:[{id:'tag',name:'重点'}] })
    q.stem = legacyHtml('<p><img data-resource-id="image-one" width="150"></p>')
    const published=miniProgramPaper(p,undefined,new Map([['image:image-one',{id:'asset',width:600,height:300}]]))
    expect(published.questions[0]!.metadata).toEqual({sourceId:'source-question',revision:7,subjectId:'subject',subjectName:'数学',chapterId:'chapter',chapterName:'函数',tags:['重点'],tagIds:['tag']})
    expect(published.questions[0]!.stem).toContain('data-width="150" data-height="75"')
    expect(published.questions[0]!.id).toBe('item-1')
  })
  it('maps answers to ordered option ids and freezes question content from the saved paper', () => {
    const p = paper(), result = miniProgramPaper(p)
    expect(result.questions[0]!.correctChoices).toEqual(['option-0', 'option-2'])
    expect(result.questions[0]!.id).toBe('item-1')
    p.items[0]!.snapshot.stem = plainTextRichContent('修改后')
    expect(result.questions[0]!.stem).not.toContain('修改后')
  })
  it('refuses to guess grading or silently drop images/formulas', () => {
    expect(() => miniProgramPaper(paper('答案可能是 A'))).toThrow('无法确定')
    expect(() => miniProgramPaper(paper('A、A'))).toThrow('无法确定')
    const p = paper(); p.items[0]!.snapshot.stem = legacyHtml('<p>图形题<img src="asset://local"></p>')
    expect(() => miniProgramPaper(p)).toThrow('图片没有本地资源编号')
  })
  it('strips links, event handlers, scripts and styling from published rich text', () => {
    const p = paper(); p.items[0]!.snapshot.stem = legacyHtml('<p onclick="steal()"><a href="https://tracker.invalid">题干</a><script>alert(1)</script><strong>重点</strong></p>')
    expect(miniProgramPaper(p).questions[0]!.stem).toBe('<p>题干<strong>重点</strong></p>')
  })
  it('preserves table groups and merged cells in every published field and preflight', () => {
    const p = paper()
    const html = '<table><thead><tr><th colspan="2">成绩</th></tr></thead><tbody><tr><td rowspan="2">单元一</td><td>80</td></tr><tr><td>90</td></tr></tbody><tfoot><tr><td colspan="2">合计</td></tr></tfoot></table>'
    const q = p.items[0]!.snapshot
    q.stem = legacyHtml(html); q.options[0]!.content = legacyHtml(html); q.explanation = legacyHtml(html)
    for (const preflight of [true, false]) {
      const published = miniProgramPaper(p, undefined, undefined, preflight).questions[0]!
      expect(published.stem).toBe(html)
      expect(published.options[0]!.content).toBe(html)
      expect(published.explanation).toBe(html)
    }
    q.type = 'short_answer'; q.answer = legacyHtml(html)
    expect(miniProgramPaper(p).questions[0]!.answer).toBe(html)
  })
  it('keeps plain tables and permits only bounded span attributes on cells', () => {
    const p = paper()
    p.items[0]!.snapshot.stem = legacyHtml('<table><tbody><tr><td>普通</td><td colspan="1" rowspan="1000" onclick="steal()" style="color:red">合并</td></tr></tbody></table>')
    expect(miniProgramPaper(p).questions[0]!.stem).toBe('<table><tbody><tr><td>普通</td><td colspan="1" rowspan="1000">合并</td></tr></tbody></table>')
  })
  it('rejects invalid spans before publication instead of silently changing table structure', () => {
    for (const tag of ['td', 'th']) for (const attr of ['colspan', 'rowspan']) {
      for (const value of ['', '0', '-1', '1.5', '1e2', '+2', '02', ' 2 ', '1001', '99999999999999999999']) {
        const p = paper()
        p.items[0]!.snapshot.stem = legacyHtml(`<table><tbody><tr><${tag} ${attr}="${value}">合并</${tag}></tr></tbody></table>`)
        for (const preflight of [true, false]) {
          expect(() => miniProgramPaper(p, undefined, undefined, preflight), `${tag} ${attr}=${value}`).toThrow('第 1 题题干的表格合并行列数无效')
        }
      }
    }
  })
})

it.each([false,true])('grades a paragraph break as a visible break and preserves the ordered published choices, preflight=%s', preflight => {
  const p=paper(), q=p.items[0]!.snapshot
  q.type='single_choice'
  q.options=[{id:'one',position:0,content:legacyHtml('<p>NewYork</p>')},{id:'two',position:1,content:legacyHtml('<p>New<br>York</p>')}]
  q.answer=plainTextRichContent('New\nYork')
  const actual=miniProgramPaper(p, undefined, undefined, preflight).questions[0]!
  expect(actual.options.map(o=>[o.id,o.content])).toEqual([['one','<p>NewYork</p>'],['two','<p>New<br/>York</p>']])
  expect(actual.correctChoices).toEqual(['two'])
  q.answer=legacyHtml('<p>NewYork</p>')
  expect(miniProgramPaper(p,undefined,undefined,preflight).questions[0]!.correctChoices).toEqual(['one'])
})

it('rejects a cache-only formula if the non-media text has moved between paragraphs', () => {
  const p=paper(), q=p.items[0]!.snapshot
  q.stem={...plainTextRichContent('AB\nCD'), html:'<p>A</p><p>BCD<span data-latex="x^2"></span></p>'}
  expect(()=>miniProgramPaper(p,undefined,undefined,true)).toThrow('不一致')
  q.stem.html='<p>AB</p><p>CD<span data-latex="x^2"></span></p>'
  expect(miniProgramPaper(p,undefined,undefined,true).questions[0]!.stem).toContain('alt="x^2"')
})

it('publishes visible whitespace, separate code blocks and code line breaks with their original choice IDs', () => {
  const p=paper('B'), q=p.items[0]!.snapshot
  q.options[0]!.content=legacyHtml("<p>len('a  b')</p>")
  q.options[1]!.content=legacyHtml('<pre><code>AX</code></pre><pre><code>BY</code></pre>')
  q.options[2]!.content=legacyHtml('<pre><code>x\n  y</code></pre>')
  const published=miniProgramPaper(p).questions[0]!
  expect(published.options.map(o=>o.content)).toEqual(["<p>len('a&nbsp;&nbsp;b')</p>",'<div>AX</div><div>BY</div>','<div>x<br/>&nbsp;&nbsp;y</div>'])
  expect(published.correctChoices).toEqual(['option-1'])
})

it('publishes legacy plain text per line and keeps item numbering resets', () => {
  const p=paper('B'), q=p.items[0]!.snapshot
  for (const html of ['', '<p></p>']) {
    q.options[0]!.content={schemaVersion:1,html,plainText:"len('a b')"}
    q.options[1]!.content={schemaVersion:1,html,plainText:"len('a  b')\n  end "}
    const wire=miniProgramPaper(p).questions[0]!
    expect(wire.options[0]!.content).toContain("len('a b')")
    expect(wire.options[1]!.content).toBe("len('a&nbsp;&nbsp;b')<br/>&nbsp;&nbsp;end&nbsp;")
    expect(wire.correctChoices).toEqual([wire.options[1]!.id])
  }
  q.options[1]!.content=legacyHtml('<ol start="3"><li>甲</li><li value="8">乙</li><li>丙</li></ol>')
  expect(miniProgramPaper(p).questions[0]!.options[1]!.content).toBe('<div>3. 甲</div><div>8. 乙</div><div>9. 丙</div>')
  q.options[1]!.content=legacyHtml('<ol reversed><li>甲</li><li value="0">乙</li><li>丙</li></ol>')
  expect(miniProgramPaper(p).questions[0]!.options[1]!.content).toContain('<div>0. 乙</div><div>-1. 丙</div>')
})

it('publishes distinct letter, Roman and decimal labels, tabs and plain spaces', () => {
  const p = paper('B'), q = p.items[0]!.snapshot
  for (const [type, expected] of [['A','C'],['a','c'],['I','III'],['i','iii'],['1','3']]) {
    q.options[1]!.content = legacyHtml('<ol type="'+type+'" start="3"><li>甲</li><li value="26" type="A">乙</li></ol>')
    expect(miniProgramPaper(p).questions[0]!.options[1]!.content).toBe('<div>'+expected+'. 甲</div><div>Z. 乙</div>')
  }
  q.options[0]!.content = {schemaVersion:1,html:'',plainText:'x\ty'}
  q.options[1]!.content = {schemaVersion:1,html:'',plainText:'x y'}
  expect(miniProgramPaper(p).questions[0]!.options.slice(0,2).map(o => o.content)).toEqual(['x&nbsp;&nbsp;&nbsp;&nbsp;y','x y'])
})

it('distinguishes literal tabs from four spaces in the same question', () => {
  for (const [tab,spaces] of [['\techo ok','    echo ok'],['a\tb','a    b']]) {
    const p=paper('A'), q=p.items[0]!.snapshot
    q.options=[tab!,spaces!].map((plainText,position)=>({id:String(position),position,content:{schemaVersion:1,html:'',plainText}}))
    const [student]=miniProgramPaper(p).questions
    expect(student!.options[0]!.content).toContain('⇥')
    expect(student!.options[1]!.content).not.toContain('⇥')
    expect(student!.correctChoices).toEqual(['0'])
  }
})
it('uses the inline CSS marker on each list and item', () => {
  const p=paper('A')
  p.items[0]!.snapshot.options[0]!.content=legacyHtml('<ol start="3" type="i" style="list-style-type:upper-alpha"><li>甲</li><li style="list-style-type:lower-roman">乙</li></ol>')
  const q=miniProgramPaper(p).questions[0]!
  expect(q.options[0]!.content).toBe('<div>C. 甲</div><div>iv. 乙</div>')
})

it('reports a third literal option colliding with the displayed Tab marker', () => {
  const p=paper('A')
  p.items[0]!.snapshot.options=['a\tb','a    b','a⇥   b'].map((plainText,position)=>({id:String(position),position,content:{schemaVersion:1,html:'',plainText}}))
  expect(()=>miniProgramPaper(p)).toThrow(/Tab 标记/u)
})

it.each(['&#9;', '&#x09;', '&Tab;'])('distinguishes a decoded HTML tab in a published option (%s)', entity => {
  const p = paper('B')
  p.items[0]!.snapshot.options = [entity+'echo','    echo'].map((text,position) => ({
    id:String(position), position, content:legacyHtml('<pre>'+text+'</pre>'),
  }))
  const q = miniProgramPaper(p).questions[0]!
  expect(q.options[0]!.content).toContain('⇥')
  expect(q.options[1]!.content).not.toContain('⇥')
  expect(q.correctChoices).toEqual(['1'])
})

it('uses list-style shorthand and retains important overrides in the learner options', () => {
  const p = paper('A')
  p.items[0]!.snapshot.options[0]!.content = legacyHtml('<ol start="2" style="list-style:inside upper-alpha!important;list-style-type:decimal"><li>甲</li></ol>')
  expect(miniProgramPaper(p).questions[0]!.options[0]!.content).toBe('<div>B. 甲</div>')
})

it.each([['none','甲'],['upper-alpha inside none','A. 甲'],['decimal-leading-zero','01. 甲']])('publishes the visible CSS marker %s', (style,text) => {
  const p=paper('B'),q=p.items[0]!.snapshot
  q.options[0]!.content=legacyHtml('<ol style="list-style:'+style+'"><li>甲</li></ol>')
  q.options[1]!.content=legacyHtml('<ol><li>甲</li></ol>')
  const sent=miniProgramPaper(p).questions[0]!
  expect(new DOMParser().parseFromString(sent.options[0]!.content,'text/html').body.textContent).toBe(text)
  expect(sent.options[1]!.content).toContain('<ol>'); expect(sent.correctChoices).toEqual(['option-1'])
})
it('keeps a real tab in a published Makefile reference', () => {
  const p=paper(),q=p.items[0]!.snapshot;q.type='short_answer'
  q.answer=legacyHtml('<p>all:</p><p>\techo ok</p><p>    echo ok</p>')
  const answer=miniProgramPaper(p).questions[0]!.answer
  expect(new DOMParser().parseFromString(answer,'text/html').body.textContent?.replace(/\u00a0/gu,' ')).toBe('all:\techo ok    echo ok')
})

it('asks the editor to review a marker the learner cannot render', () => {
  const p = paper('A')
  p.items[0]!.snapshot.options[0]!.content = legacyHtml('<ol style="list-style-type:lower-greek"><li>甲</li></ol>')
  expect(() => miniProgramPaper(p)).toThrow('列表标记')
})

it('renders unordered list and item markers without changing the printed key', () => {
  const p = paper('B'), options = p.items[0]!.snapshot.options
  options[0]!.content = legacyHtml('<ul style="list-style:none"><li>甲</li></ul>')
  options[1]!.content = legacyHtml('<ul type="circle"><li style="list-style:square">甲</li></ul>')
  const sent = miniProgramPaper(p).questions[0]!
  expect(sent.options.map(o=>o.content)).toEqual(['<div>甲</div>','<div>▪ 甲</div>','<p>三</p>'])
  expect(sent.correctChoices).toEqual(['option-1'])
})

it('rejects legacy native formulas before preflight or final publication', () => {
  const source = paper()
  source.items[0]!.snapshot.stem = legacyHtml('<math><mfrac><mn>1</mn><mn>2</mn></mfrac></math>')
  for (const preflight of [true, false]) expect(() => miniProgramPaper(source, undefined, undefined, preflight)).toThrow(/未转换/)
})

it('checks visible options and preserves distinct typography, width and image identities', () => {
  const options = (...values: string[]) => identicalLearnerOptions(values.map(legacyHtml))
  expect(options('<p>v</p>', '<p><span>v</span></p>')).toBe(true)
  for (const [one, two] of [['v','<em>v</em>'],['x2','x<sup>2</sup>'],['A','Ａ'],
    ['<img data-resource-id="a">','<img data-resource-id="b">']] as const) expect(options(one,two)).toBe(false)
})

it('ignores out-of-range ordinals and saturates both limits for the learner', () => {
  const source = paper(), stem = (html: string) => {
    source.items[0]!.snapshot.stem = legacyHtml(html)
    return miniProgramPaper(source).questions[0]!.stem
  }
  expect(stem('<ol start="3"><li value="2147483648">a</li><li>b</li></ol>')).toContain('3. a')
  expect(stem('<ol start="2147483647"><li>a</li><li>b</li></ol>')).toContain('2147483647. b')
  expect(stem('<ol reversed start="-2147483648"><li>a</li><li>b</li></ol>')).toContain('-2147483648. b')
})

import { describe, expect, it } from 'vitest'
import { sanitizeRichHtml } from './sanitizeRichHtml'

describe('sanitizeRichHtml', () => {
  it('strips dangerous tags, event handlers, javascript URLs and dangerous styles', () => {
    const dirty = [
      '<p>正文</p>',
      '<script>alert(1)</script>',
      '<img/onerror=alert(1) src="javascript:alert(1)">',
      '<svg onload=alert(1)></svg>',
      '<a href="java\tscript:alert(1)">链接</a>',
      '<span style="color: red; background: url(javascript:alert(1)); text-decoration: underline">文本</span>',
      '<span class="math-node" data-latex="x_1^2">x_1^2</span>',
      '<img data-resource-id="res-1" alt="图示">',
    ].join('')

    const clean = sanitizeRichHtml(dirty)
    expect(clean).not.toContain('<script')
    expect(clean).not.toContain('<svg')
    expect(clean).not.toContain('onerror')
    expect(clean).not.toContain('onload')
    expect(clean).not.toContain('javascript:')
    expect(clean).not.toContain('url(')
    expect(clean).toContain('正文')
    expect(clean).toContain('data-latex="x_1^2"')
    expect(clean).toContain('data-resource-id="res-1"')
    expect(clean).toContain('text-decoration: underline')
  })

  it('drops media/marquee tags, strips non-whitelisted attributes and blocks obfuscated CSS', () => {
    const dirty = [
      '<video poster="javascript:alert(1)" src="https://evil.example/a.mp4">bad</video>',
      '<audio src="https://evil.example/a.mp3"><source src="x"></audio>',
      '<marquee onstart="alert(1)">滚动</marquee>',
      '<img src="https://example.com/a.png" srcset="javascript:alert(1)" data-resource-id="res-2">',
      '<a href="https://example.com" ping="https://evil.example/track">安全链接</a>',
      '<p style="background: u\\72 l(https://evil.example/x); color: green; width: exp/**/ression(alert(1))">安全文本</p>',
      '<custom-tag onclick="alert(1)">保留纯文本</custom-tag>',
      '<ol reversed type="A"><li value="3">条目</li></ol>',
    ].join('')

    const clean = sanitizeRichHtml(dirty)
    expect(clean).not.toContain('<video')
    expect(clean).not.toContain('<audio')
    expect(clean).not.toContain('<marquee')
    expect(clean).not.toContain('srcset')
    expect(clean).not.toContain('ping')
    expect(clean).not.toContain('evil.example')
    expect(clean).not.toContain('expression')
    expect(clean).not.toContain('<custom-tag')
    expect(clean).toContain('color: green')
    expect(clean).toContain('安全文本')
    expect(clean).toContain('保留纯文本')
    expect(clean).toContain('reversed')
    expect(clean).toContain('type="A"')
    expect(clean).toContain('value="3"')
  })

  it('blocks unclosed CSS comments, non-whitelisted CSS properties, stray closing div truncation and enforces noopener', () => {
    const dirty = [
      '<p>前段</div>后段不截断</p>',
      '<span style="position:fixed; inset:0; z-index:9999; color:blue">安全文字</span>',
      '<span style="color:red; /*; background:url(https://evil.test/x)">未闭合注释</span>',
      '<span style="background-color:image-set(\'a.png\' 1x); color:navy">图片集</span>',
      '<a href="https://example.com" target="_blank">外链</a>',
    ].join('')
    const clean = sanitizeRichHtml(dirty)
    expect(clean).toContain('后段不截断')
    expect(clean).not.toContain('position')
    expect(clean).not.toContain('z-index')
    expect(clean).not.toContain('inset')
    expect(clean).toContain('color: blue')
    expect(clean).not.toContain('evil.test')
    expect(clean).not.toContain('image-set')
    expect(clean).toContain('color: navy')
    expect(clean).toContain('rel="noopener noreferrer"')
  })

  it('blocks protocol-relative URLs with ports and backslash variants', () => {
    const dirty = [
      '<a href="//evil.example:8080/phish">带端口</a>',
      '<a href="\\\\evil.example/phish">双反斜杠</a>',
      '<a href="/\\evil.example/phish">斜杠反斜杠</a>',
      '<a href="\\/evil.example/phish">反斜杠斜杠</a>',
      '<a href="\\evil.example/phish">单反斜杠</a>',
      '<a href="https://safe.example/doc">正常链接</a>',
    ].join('')
    const clean = sanitizeRichHtml(dirty)
    expect(clean).not.toContain('evil.example')
    expect(clean).toContain('href="https://safe.example/doc"')
  })

  it('blocks image()/element()/-moz-element(), malformed URLs, malformed backslashes, and preserves quoted semicolons in CSS', () => {
    const dirty = [
      '<p style="background-color: image(\'https://evil.test/a.png\'); color: #dc2626">图函数</p>',
      '<p style="background-color: -moz-element(#secret); color: #16a34a">元素函数</p>',
      '<p style="background-color: element(#secret); color: #2563eb">标准元素函数</p>',
      `<p style="font-family: 'A; B'; color: #dc2626">带分号字体</p>`,
      `<p style="font-family: 'unclosed; color: #dc2626">未闭合引号</p>`,
      '<p style="c\\6flor: #dc2626; width: 100px\\3b height: 20px">转义与分号偷渡</p>',
      '<p style="color: #dc2626\\">末尾裸反斜杠</p>',
      '<a href="http:javascript:alert(1)">畸形协议</a>',
      '<a href="https:javascript:alert(1)">畸形安全协议</a>',
      '<a href="mailto:teacher@example.com">邮件</a>',
      '<a href="#section-1">锚点</a>',
    ].join('')
    const clean = sanitizeRichHtml(dirty)
    expect(clean).not.toContain('evil.test')
    expect(clean).not.toContain('-moz-element')
    expect(clean).not.toContain('element(')
    expect(clean).not.toContain('http:javascript:')
    expect(clean).not.toContain('https:javascript:')
    expect(clean).not.toContain('c\\6flor')
    expect(clean).toContain(`font-family: 'A; B'; color: #dc2626`)
    expect(clean).toContain('<p>未闭合引号</p>')
    expect(clean).toContain('<p style="color: #dc2626">转义与分号偷渡</p>')
    expect(clean).toContain('<p>末尾裸反斜杠</p>')
    expect(clean).toContain('href="mailto:teacher@example.com"')
    expect(clean).toContain('href="#section-1"')
  })

  it('blocks decoded unbalanced parentheses and square brackets while preserving valid rgb/rgba/calc values', () => {
    const dirty = [
      '<p style="color: rgb\\28 255, 0, 0">转义未闭合函数</p>',
      '<p style="color: red\\28">转义尾部左括号</p>',
      '<p style="color: [a">引号外左方括号</p>',
      '<p style="color: \\5b a">转义左方括号</p>',
      '<p style="color: #dc2626; width: [a">混入方括号整串拒绝</p>',
      '<p style="color: rgb(220, 38, 38); background-color: rgba(255, 255, 0, 0.5); width: calc(100% - 16px)">合法函数值</p>',
    ].join('')
    const clean = sanitizeRichHtml(dirty)
    expect(clean).toContain('<p>转义未闭合函数</p>')
    expect(clean).toContain('<p>转义尾部左括号</p>')
    expect(clean).toContain('<p>引号外左方括号</p>')
    expect(clean).toContain('<p>转义左方括号</p>')
    expect(clean).toContain('<p>混入方括号整串拒绝</p>')
    expect(clean).not.toContain('rgb(255, 0, 0')
    expect(clean).not.toContain('red(')
    expect(clean).not.toContain('[a')
    expect(clean).toContain('color: rgb(220, 38, 38)')
    expect(clean).toContain('background-color: rgba(255, 255, 0, 0.5)')
    expect(clean).toContain('width: calc(100% - 16px)')
  })

  it('blocks unquoted CSS braces and quote-breaking escape sequences while preserving valid font and color declarations', () => {
    const dirty = [
      '<p style="color: #dc2626; } body { background: url(https://evil.test/x)">花括号块逃逸</p>',
      '<p style="a { color: blue }; color: #dc2626">前置花括号块</p>',
      '<p style="color: {red}">值含花括号</p>',
      `<p style='font-family: "A\\"B\\"C"; color: #dc2626'>双引号转义损坏</p>`,
      `<p style='font-family: "A\\22 B\\22 C"; color: #16a34a'>十六进制双引号转义损坏</p>`,
      `<p style="font-family: 'A\\'B\\'C'; color: #2563eb">单引号转义损坏</p>`,
      `<p style="font-family: 'A\\27 B\\27 C'; color: #dc2626">十六进制单引号转义损坏</p>`,
      `<p style="font-family: \\22 Fake\\22; color: #dc2626">引号外转义构造引号</p>`,
      `<p style='font-family: "Times New Roman", serif; color: rgb(1, 2, 3)'>合法双引号字体</p>`,
      `<p style="font-family: 'A; B'; color: #dc2626">合法单引号分号字体</p>`,
    ].join('')
    const clean = sanitizeRichHtml(dirty)

    expect(clean).toContain('<p>花括号块逃逸</p>')
    expect(clean).toContain('<p>前置花括号块</p>')
    expect(clean).toContain('<p>值含花括号</p>')
    expect(clean).not.toContain('evil.test')
    expect(clean).not.toContain('"A"B"C"')
    expect(clean).not.toContain("'A'B'C'")
    expect(clean).not.toContain('Fake')
    expect(clean).toContain('<p style="color: #dc2626">双引号转义损坏</p>')
    expect(clean).toContain('<p style="color: #16a34a">十六进制双引号转义损坏</p>')
    expect(clean).toContain('<p style="color: #2563eb">单引号转义损坏</p>')
    expect(clean).toContain('<p style="color: #dc2626">十六进制单引号转义损坏</p>')
    expect(clean).toContain('<p style="color: #dc2626">引号外转义构造引号</p>')
    expect(clean).toContain('font-family: &quot;Times New Roman&quot;, serif; color: rgb(1, 2, 3)')
    expect(clean).toContain(`font-family: 'A; B'; color: #dc2626`)
  })
})

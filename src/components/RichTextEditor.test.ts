import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import { ElMessage } from 'element-plus'
import RichTextEditor from './RichTextEditor.vue'
import type { ManagedImagePayload, RichContent, WpsClipboardImagePayload } from '../types/domain'
import { backend } from '../services/backend'

function content(html: string, plainText: string): RichContent {
  return { schemaVersion: 1, html, plainText }
}

describe('RichTextEditor', () => {
  const global = {
    stubs: {
      'el-icon': true,
      'el-tooltip': { template: '<span><slot /></span>' },
      'el-dialog': true,
      'el-input-number': true,
      'el-input': true,
      'el-button': true,
    },
  }

  it('emits actual LaTeX for formula-only answers and preserves it when reopened', async () => {
    const wrapper = mount(RichTextEditor, { props: { modelValue: content('', '') }, global })
    await flushPromises()
    const editor = (wrapper.vm as unknown as {
      $: { setupState: { tiptap: import('@tiptap/core').Editor } }
    }).$.setupState.tiptap
    for (const latex of ['x^{2}', 'x^{3}']) {
      editor.commands.setContent({ type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'mathNode', attrs: { latex } }] }] })
      await flushPromises()
      const updates = wrapper.emitted('update:modelValue')!
      const value = updates[updates.length - 1]![0] as RichContent
      expect(value.plainText).toBe(latex)
      expect(value.html).toContain(`data-latex="${latex}"`)
      await wrapper.setProps({ modelValue: value })
      expect(editor.getJSON()).toMatchObject({ content: [{ content: [{ attrs: { latex } }] }] })
    }
    wrapper.unmount()
  })

  it('emits non-empty HTML for empty tables and empty lists while keeping plain empty paragraphs as empty html (R-06)', async () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', '') },
      global,
    })
    try {
      await flushPromises()
      const editor = (wrapper.vm as unknown as {
        $: { setupState: { tiptap: import('@tiptap/core').Editor } }
      }).$.setupState.tiptap

      // 1. 插入空表格（所有单元格均无文字）：isEmpty 为 true，但结构化文档非空，必须输出真实 <table> HTML
      editor.commands.insertTable({ rows: 2, cols: 2, withHeaderRow: false })
      await flushPromises()
      const tableUpdates = wrapper.emitted('update:modelValue') ?? []
      const tableValue = tableUpdates[tableUpdates.length - 1]?.[0] as RichContent
      expect(editor.isEmpty).toBe(true)
      expect(tableValue.html).toContain('<table')
      expect(tableValue.html).toContain('<td')

      // 2. 设置为空无序列表：同样输出真实 <ul> HTML
      editor.commands.setContent({
        type: 'doc',
        content: [{
          type: 'bulletList',
          content: [{ type: 'listItem', content: [{ type: 'paragraph' }] }],
        }],
      })
      await flushPromises()
      const listUpdates = wrapper.emitted('update:modelValue') ?? []
      const listValue = listUpdates[listUpdates.length - 1]?.[0] as RichContent
      expect(editor.isEmpty).toBe(true)
      expect(listValue.html).toContain('<ul>')

      // 3. 设置为空有序列表：输出真实 <ol> HTML
      editor.commands.setContent({
        type: 'doc',
        content: [{
          type: 'orderedList',
          content: [{ type: 'listItem', content: [{ type: 'paragraph' }] }],
        }],
      })
      await flushPromises()
      const orderedUpdates = wrapper.emitted('update:modelValue') ?? []
      const orderedValue = orderedUpdates[orderedUpdates.length - 1]?.[0] as RichContent
      expect(editor.isEmpty).toBe(true)
      expect(orderedValue.html).toContain('<ol>')

      // 4. 清空回到纯空段落：仍输出 html: ''
      editor.commands.setContent({ type: 'doc', content: [{ type: 'paragraph' }] })
      await flushPromises()
      const emptyUpdates = wrapper.emitted('update:modelValue') ?? []
      const emptyValue = emptyUpdates[emptyUpdates.length - 1]?.[0] as RichContent
      expect(emptyValue.html).toBe('')
    } finally {
      wrapper.unmount()
    }
  })

  it('guards WPS async paste against unmount and document shrink, and avoids swallowing text on mixed HTML+image clipboard', async () => {
    const wpsPath = 'C:\\Users\\demo\\AppData\\Local\\Temp\\ksohtml1234\\wps1.png'
    const wpsHtml = `<p>题干<img src="file:///${wpsPath.replace(/\\/g, '/')}"></p>`

    // 1. 混合剪贴板含实质 HTML 正文 + image/* 文件时，不 preventDefault 也不拦截为纯图片，防止误吞文字
    const storeMixedSpy = vi.spyOn(backend, 'storeManagedImages').mockResolvedValue([])
    const wrapperMixed = mount(RichTextEditor, {
      props: { modelValue: content('<p>初始</p>', '初始') },
      global,
    })
    try {
      await flushPromises()
      const mixedEvent = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(mixedEvent, 'clipboardData', {
        value: {
          getData: (type: string) => (
            type === 'text/html'
              ? '<p>题干正文与配图</p><img src="https://example.com/a.png">'
              : '题干正文与配图'
          ),
          items: [{
            kind: 'file',
            type: 'image/png',
            getAsFile: () => new File(['png'], 'clip.png', { type: 'image/png' }),
          }],
        },
      })
      wrapperMixed.get('.rich-editor__content').element.dispatchEvent(mixedEvent)
      await flushPromises()
      expect(mixedEvent.defaultPrevented).toBe(false)
      expect(storeMixedSpy).not.toHaveBeenCalled()

      // 而纯单图包装 HTML + image/* 文件时，正确拦截并转存受管图片
      const imageOnlyEvent = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(imageOnlyEvent, 'clipboardData', {
        value: {
          getData: (type: string) => (
            type === 'text/html'
              ? '<meta charset="utf-8"><img src="file:///tmp/a.png">'
              : ''
          ),
          items: [{
            kind: 'file',
            type: 'image/png',
            getAsFile: () => new File(['png'], 'only.png', { type: 'image/png' }),
          }],
        },
      })
      wrapperMixed.get('.rich-editor__content').element.dispatchEvent(imageOnlyEvent)
      expect(imageOnlyEvent.defaultPrevented).toBe(true)
    } finally {
      wrapperMixed.unmount()
      storeMixedSpy.mockRestore()
    }

    // 2. WPS 异步粘贴期间卸载组件，恢复后不调用 storeManagedImages 也不抛异常
    let resolveRead!: (value: WpsClipboardImagePayload[]) => void
    const readSpy = vi.spyOn(backend, 'readWpsClipboardImages').mockImplementation(
      () => new Promise((resolve) => { resolveRead = resolve }),
    )
    const storeSpy = vi.spyOn(backend, 'storeManagedImages').mockResolvedValue([])
    const wrapperUnmount = mount(RichTextEditor, {
      props: { modelValue: content('<p>原始文字</p>', '原始文字') },
      global,
    })
    await flushPromises()
    const wpsEventA = new Event('paste', { bubbles: true, cancelable: true })
    Object.defineProperty(wpsEventA, 'clipboardData', {
      value: {
        getData: (type: string) => (type === 'text/html' ? wpsHtml : '降级纯文本'),
        items: [],
      },
    })
    wrapperUnmount.get('.rich-editor__content').element.dispatchEvent(wpsEventA)
    expect(wpsEventA.defaultPrevented).toBe(true)
    wrapperUnmount.unmount()
    resolveRead([{ path: wpsPath, mimeType: 'image/png', dataBase64: 'cG5n', widthPx: 32, heightPx: 16 }])
    await flushPromises()
    expect(storeSpy).not.toHaveBeenCalled()

    // 3. WPS 异步粘贴期间文档大幅缩短使旧选区越界，成功路径与失败降级路径均安全钳制选区
    let resolveReadB!: (value: WpsClipboardImagePayload[]) => void
    readSpy.mockImplementation(() => new Promise((resolve) => { resolveReadB = resolve }))
    storeSpy.mockResolvedValue([{
      resourceId: '019fa7fc-2c03-7111-a8b6-4166afe943c1',
      mimeType: 'image/png',
      dataBase64: 'cG5n',
      widthPx: 32,
      heightPx: 16,
    }])
    const wrapperShrink = mount(RichTextEditor, {
      props: {
        modelValue: content(
          '<p>这是一段非常长的原始题干文本用于构造较大选区偏移量</p>',
          '这是一段非常长的原始题干文本用于构造较大选区偏移量',
        ),
      },
      global,
    })
    try {
      await flushPromises()
      const editor = (wrapperShrink.vm as unknown as {
        $: { setupState: { tiptap: import('@tiptap/core').Editor } }
      }).$.setupState.tiptap
      const endPos = editor.state.doc.content.size - 1
      editor.commands.setTextSelection({ from: endPos, to: endPos })

      const wpsEventB = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(wpsEventB, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/html' ? wpsHtml : '降级纯文本'),
          items: [],
        },
      })
      wrapperShrink.get('.rich-editor__content').element.dispatchEvent(wpsEventB)
      editor.commands.setContent('<p>短</p>')
      resolveReadB([{ path: wpsPath, mimeType: 'image/png', dataBase64: 'cG5n', widthPx: 32, heightPx: 16 }])
      await flushPromises()
      expect(editor.getHTML()).toContain('data-resource-id="019fa7fc-2c03-7111-a8b6-4166afe943c1"')

      // 失败降级路径：挂起期间文档缩短，仍安全插入降级纯文本不抛越界异常
      let rejectReadC!: (reason: Error) => void
      readSpy.mockImplementation(() => new Promise((_resolve, reject) => { rejectReadC = reject }))
      editor.commands.setContent('<p>再次填入足够长的一段内容以制造较大的选区偏移量</p>')
      const longEnd = editor.state.doc.content.size - 1
      editor.commands.setTextSelection({ from: longEnd, to: longEnd })
      const wpsEventC = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(wpsEventC, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/html' ? wpsHtml : '失败降级正文'),
          items: [],
        },
      })
      wrapperShrink.get('.rich-editor__content').element.dispatchEvent(wpsEventC)
      editor.commands.setContent('<p>短</p>')
      rejectReadC(new Error('temp file missing'))
      await flushPromises()
      expect(editor.getText()).toContain('失败降级正文')
    } finally {
      wrapperShrink.unmount()
      readSpy.mockRestore()
      storeSpy.mockRestore()
    }
  })

  it('preserves math inequalities as plain text nodes when WPS paste falls back after image read failure', async () => {
    const wpsPath = 'C:\\Users\\demo\\AppData\\Local\\Temp\\ksohtml5678\\wps1.png'
    const wpsHtml = `<p>题干<img src="file:///${wpsPath.replace(/\\/g, '/')}"></p>`
    const readSpy = vi.spyOn(backend, 'readWpsClipboardImages').mockRejectedValue(new Error('wps temp gone'))
    const errorSpy = vi.spyOn(ElMessage, 'error').mockImplementation(() => ({ close: () => {} }) as never)
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('<p></p>', '') },
      global,
    })
    try {
      await flushPromises()
      const editor = (wrapper.vm as unknown as {
        $: { setupState: { tiptap: import('@tiptap/core').Editor } }
      }).$.setupState.tiptap

      const fallbackPlain = '已知 a<b 且 c>d\r\nx<p 且 y>0'
      const pasteEvent = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(pasteEvent, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/html' ? wpsHtml : fallbackPlain),
          items: [],
        },
      })
      wrapper.get('.rich-editor__content').element.dispatchEvent(pasteEvent)
      await flushPromises()

      expect(pasteEvent.defaultPrevented).toBe(true)
      expect(errorSpy).toHaveBeenCalledOnce()
      const renderedText = editor.getText({ blockSeparator: '\n' })
      expect(renderedText).toContain('已知 a<b 且 c>d')
      expect(renderedText).toContain('x<p 且 y>0')
      expect(editor.getHTML()).toContain('已知 a&lt;b 且 c&gt;d<br>x&lt;p 且 y&gt;0')
    } finally {
      wrapper.unmount()
      readSpy.mockRestore()
      errorSpy.mockRestore()
    }
  })

  it('guards insertImageFile and insertManagedImage against unmount during FileReader read or backend store', async () => {
    const originalFileReader = window.FileReader
    const readerFinishers: Array<(mode: 'load' | 'error') => void> = []
    class DeferredFileReader {
      result: string | null = null
      error: Error | null = new Error('reader failed')
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() {
        readerFinishers.push((mode) => {
          if (mode === 'load') {
            this.result = 'data:image/png;base64,cG5nLWJ5dGVz'
            this.onload?.()
          } else {
            this.onerror?.()
          }
        })
      }
    }
    vi.stubGlobal('FileReader', DeferredFileReader)
    const errorSpy = vi.spyOn(ElMessage, 'error').mockImplementation(() => ({ close: () => {} }) as never)
    const storeSpy = vi.spyOn(backend, 'storeManagedImages')

    try {
      // 1. FileReader 读图挂起期间卸载组件：onload 完成后不得调用后端 storeManagedImages，也不弹错
      storeSpy.mockResolvedValue([])
      const wrapperRead = mount(RichTextEditor, {
        props: { modelValue: content('<p>初始</p>', '初始') },
        global,
      })
      await flushPromises()
      const inputRead = wrapperRead.get<HTMLInputElement>('input[type="file"]')
      Object.defineProperty(inputRead.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'read-unmount.png', { type: 'image/png' })],
      })
      await inputRead.trigger('change')
      expect(readerFinishers).toHaveLength(1)
      wrapperRead.unmount()
      readerFinishers.pop()!('load')
      await flushPromises()
      expect(storeSpy).not.toHaveBeenCalled()
      expect(errorSpy).not.toHaveBeenCalled()

      // 2. FileReader 读图失败且期间已卸载：不得弹错误提示
      const wrapperReadErr = mount(RichTextEditor, {
        props: { modelValue: content('<p>初始</p>', '初始') },
        global,
      })
      await flushPromises()
      const inputReadErr = wrapperReadErr.get<HTMLInputElement>('input[type="file"]')
      Object.defineProperty(inputReadErr.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'read-err.png', { type: 'image/png' })],
      })
      await inputReadErr.trigger('change')
      wrapperReadErr.unmount()
      readerFinishers.pop()!('error')
      await flushPromises()
      expect(errorSpy).not.toHaveBeenCalled()

      // 3. backend.storeManagedImages 存图挂起期间卸载组件：resolve 或 reject 均不写入已销毁实例、不弹错
      let resolveStore!: (value: ManagedImagePayload[]) => void
      storeSpy.mockImplementationOnce(() => new Promise((resolve) => { resolveStore = resolve }))
      const wrapperStoreOk = mount(RichTextEditor, {
        props: { modelValue: content('<p>存图测试</p>', '存图测试') },
        global,
      })
      await flushPromises()
      const editorStoreOk = (wrapperStoreOk.vm as unknown as {
        $: { setupState: { tiptap: import('@tiptap/core').Editor } }
      }).$.setupState.tiptap
      const chainSpy = vi.spyOn(editorStoreOk, 'chain')
      const inputStoreOk = wrapperStoreOk.get<HTMLInputElement>('input[type="file"]')
      Object.defineProperty(inputStoreOk.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'store-unmount.png', { type: 'image/png' })],
      })
      await inputStoreOk.trigger('change')
      readerFinishers.pop()!('load')
      await flushPromises()
      expect(storeSpy).toHaveBeenCalledTimes(1)
      wrapperStoreOk.unmount()
      resolveStore([{
        resourceId: '019fa7fc-2c03-7111-a8b6-4166afe943dd',
        mimeType: 'image/png',
        dataBase64: 'cG5nLWJ5dGVz',
        widthPx: 32,
        heightPx: 16,
      }])
      await flushPromises()
      expect(chainSpy).not.toHaveBeenCalled()
      expect(errorSpy).not.toHaveBeenCalled()

      let rejectStore!: (reason: Error) => void
      storeSpy.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectStore = reject }))
      const wrapperStoreErr = mount(RichTextEditor, {
        props: { modelValue: content('<p>存图失败测试</p>', '存图失败测试') },
        global,
      })
      await flushPromises()
      const pasteEvent = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(pasteEvent, 'clipboardData', {
        value: {
          getData: () => '',
          items: [{
            kind: 'file',
            type: 'image/png',
            getAsFile: () => new File(['png'], 'clip.png', { type: 'image/png' }),
          }],
        },
      })
      wrapperStoreErr.get('.rich-editor__content').element.dispatchEvent(pasteEvent)
      readerFinishers.pop()!('load')
      await flushPromises()
      wrapperStoreErr.unmount()
      rejectStore(new Error('disk full'))
      await flushPromises()
      expect(errorSpy).not.toHaveBeenCalled()
    } finally {
      vi.stubGlobal('FileReader', originalFileReader)
      storeSpy.mockRestore()
      errorSpy.mockRestore()
    }
  })

  it('drops stale async image insertion and WPS paste callbacks when external modelValue switches mid-flight', async () => {
    const originalFileReader = window.FileReader
    const readerFinishers: Array<(mode: 'load' | 'error') => void> = []
    class DeferredFileReader {
      result: string | null = null
      error: Error | null = new Error('reader failed')
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() {
        readerFinishers.push((mode) => {
          if (mode === 'load') {
            this.result = 'data:image/png;base64,cG5nLWJ5dGVz'
            this.onload?.()
          } else {
            this.onerror?.()
          }
        })
      }
    }
    vi.stubGlobal('FileReader', DeferredFileReader)
    const errorSpy = vi.spyOn(ElMessage, 'error').mockImplementation(() => ({ close: () => {} }) as never)
    const readWpsSpy = vi.spyOn(backend, 'readWpsClipboardImages')
    const storeSpy = vi.spyOn(backend, 'storeManagedImages')

    const wpsPath = 'C:\\Users\\demo\\AppData\\Local\\Temp\\ksohtml9999\\wps1.png'
    const wpsHtml = `<p>旧题WPS内容<img src="file:///${wpsPath.replace(/\\/g, '/')}"></p>`

    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('<p>题目一</p>', '题目一') },
      global,
    })

    try {
      await flushPromises()
      const editor = (wrapper.vm as unknown as {
        $: { setupState: { tiptap: import('@tiptap/core').Editor } }
      }).$.setupState.tiptap

      // 1. insertImageFile 在 FileReader 读图挂起期间外部切换 modelValue：不调后端存图、不污染新题、不弹错
      const input = wrapper.get<HTMLInputElement>('input[type="file"]')
      Object.defineProperty(input.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'stale-read.png', { type: 'image/png' })],
      })
      await input.trigger('change')
      await wrapper.setProps({ modelValue: content('<p>题目二</p>', '题目二') })
      await flushPromises()
      readerFinishers.pop()!('load')
      await flushPromises()
      expect(storeSpy).not.toHaveBeenCalled()
      expect(errorSpy).not.toHaveBeenCalled()
      expect(editor.getText()).toBe('题目二')

      // 2. insertImageFile 在 storeManagedImages 挂起期间外部切换 modelValue（成功与失败均静默放弃）
      let resolveImgStore!: (value: ManagedImagePayload[]) => void
      storeSpy.mockImplementationOnce(() => new Promise((resolve) => { resolveImgStore = resolve }))
      Object.defineProperty(input.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'stale-store-ok.png', { type: 'image/png' })],
      })
      await input.trigger('change')
      readerFinishers.pop()!('load')
      await flushPromises()
      expect(storeSpy).toHaveBeenCalledTimes(1)
      await wrapper.setProps({ modelValue: content('<p>题目三</p>', '题目三') })
      await flushPromises()
      resolveImgStore([{
        resourceId: '019fa7fc-2c03-7111-a8b6-4166afe943e1',
        mimeType: 'image/png',
        dataBase64: 'cG5nLWJ5dGVz',
        widthPx: 32,
        heightPx: 16,
      }])
      await flushPromises()
      expect(editor.getText()).toBe('题目三')
      expect(editor.getHTML()).not.toContain('019fa7fc-2c03-7111-a8b6-4166afe943e1')
      expect(errorSpy).not.toHaveBeenCalled()

      let rejectImgStore!: (reason: Error) => void
      storeSpy.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectImgStore = reject }))
      Object.defineProperty(input.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'stale-store-err.png', { type: 'image/png' })],
      })
      await input.trigger('change')
      readerFinishers.pop()!('load')
      await flushPromises()
      await wrapper.setProps({ modelValue: content('<p>题目四</p>', '题目四') })
      await flushPromises()
      rejectImgStore(new Error('disk full'))
      await flushPromises()
      expect(editor.getText()).toBe('题目四')
      expect(errorSpy).not.toHaveBeenCalled()

      // 3. WPS 粘贴在 readWpsClipboardImages / storeManagedImages 挂起期间外部切换 modelValue（成功与失败均静默放弃）
      let resolveWpsRead!: (value: WpsClipboardImagePayload[]) => void
      let resolveWpsStore!: (value: ManagedImagePayload[]) => void
      readWpsSpy.mockImplementationOnce(() => new Promise((resolve) => { resolveWpsRead = resolve }))
      storeSpy.mockImplementationOnce(() => new Promise((resolve) => { resolveWpsStore = resolve }))

      const wpsEventOk = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(wpsEventOk, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/html' ? wpsHtml : '旧题降级纯文本'),
          items: [],
        },
      })
      wrapper.get('.rich-editor__content').element.dispatchEvent(wpsEventOk)
      expect(wpsEventOk.defaultPrevented).toBe(true)
      resolveWpsRead([{ path: wpsPath, mimeType: 'image/png', dataBase64: 'cG5n', widthPx: 32, heightPx: 16 }])
      await flushPromises()
      await wrapper.setProps({ modelValue: content('<p>题目五</p>', '题目五') })
      await flushPromises()
      resolveWpsStore([{
        resourceId: '019fa7fc-2c03-7111-a8b6-4166afe943e2',
        mimeType: 'image/png',
        dataBase64: 'cG5n',
        widthPx: 32,
        heightPx: 16,
      }])
      await flushPromises()
      expect(editor.getText()).toBe('题目五')
      expect(editor.getHTML()).not.toContain('旧题WPS内容')
      expect(editor.getHTML()).not.toContain('019fa7fc-2c03-7111-a8b6-4166afe943e2')
      expect(errorSpy).not.toHaveBeenCalled()

      let rejectWpsRead!: (reason: Error) => void
      readWpsSpy.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectWpsRead = reject }))
      const wpsEventErr = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(wpsEventErr, 'clipboardData', {
        value: {
          getData: (type: string) => (type === 'text/html' ? wpsHtml : '不应串入新题的旧降级正文'),
          items: [],
        },
      })
      wrapper.get('.rich-editor__content').element.dispatchEvent(wpsEventErr)
      await wrapper.setProps({ modelValue: content('<p>题目六</p>', '题目六') })
      await flushPromises()
      rejectWpsRead(new Error('wps temp gone'))
      await flushPromises()
      expect(editor.getText()).toBe('题目六')
      expect(editor.getText()).not.toContain('不应串入新题的旧降级正文')
      expect(errorSpy).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
      vi.stubGlobal('FileReader', originalFileReader)
      readWpsSpy.mockRestore()
      storeSpy.mockRestore()
      errorSpy.mockRestore()
    }
  })

  it('renders safe plain text when recovered content has no HTML cache', async () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', '<选项甲>& 选项乙') },
      global,
    })

    await flushPromises()
    const editor = wrapper.get('[role="textbox"]')
    expect(editor.text()).toBe('<选项甲>& 选项乙')
    expect(editor.html()).toContain('&lt;选项甲&gt;&amp; 选项乙')
  })

  it('updates the editor when recovered rich HTML arrives after mounting', async () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', '') },
      global,
    })

    await flushPromises()
    await wrapper.setProps({ modelValue: content('<p><strong>答案 A</strong></p>', '答案 A') })
    await flushPromises()
    expect(wrapper.get('[role="textbox"]').html()).toContain('<strong>答案 A</strong>')
  })

  it('restores a locally edited answer after switching to another empty model and back', async () => {
    const empty = content('', '')
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: empty },
      global,
    })

    await flushPromises()
    const internal = (wrapper.vm as unknown as {
      $: { setupState: { tiptap: { commands: { setContent: (value: string) => boolean } } } }
    }).$.setupState.tiptap
    internal.commands.setContent('<p>手动答案 A</p>')
    await flushPromises()
    const updates = wrapper.emitted('update:modelValue') ?? []
    const edited = updates[updates.length - 1]?.[0] as RichContent
    expect(edited.plainText).toBe('手动答案 A')

    await wrapper.setProps({ modelValue: edited })
    await flushPromises()
    await wrapper.setProps({ modelValue: content('', '') })
    await flushPromises()
    expect(wrapper.get('[role="textbox"]').text()).toBe('')

    await wrapper.setProps({ modelValue: edited })
    await flushPromises()
    expect(wrapper.get('[role="textbox"]').text()).toBe('手动答案 A')
  })

  it('updates the empty-editor placeholder after its template changes', async () => {
    const wrapper = mount(RichTextEditor, {
      props: {
        modelValue: content('', ''),
        placeholder: '题目：旧提示',
      },
      global,
    })

    await flushPromises()
    expect(wrapper.get('.is-editor-empty').attributes('data-placeholder')).toBe('题目：旧提示')
    await wrapper.setProps({ placeholder: '【题目】新提示' })
    await flushPromises()
    expect(wrapper.get('.is-editor-empty').attributes('data-placeholder')).toBe('【题目】新提示')
  })

  it('uses the complete toolbar by default', () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', '') },
      global,
    })

    expect(wrapper.find('[aria-label="加粗"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="斜体"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="项目符号列表"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="插入图片"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="插入表格"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="插入公式"]').exists()).toBe(true)
  })

  it('uses a compact toolbar for choice options', () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', ''), toolbarMode: 'compact' },
      global,
    })

    expect(wrapper.find('[aria-label="加粗"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="插入图片"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="插入公式"]').exists()).toBe(true)
    expect(wrapper.find('[aria-label="斜体"]').exists()).toBe(false)
    expect(wrapper.find('[aria-label="项目符号列表"]').exists()).toBe(false)
    expect(wrapper.find('[aria-label="插入表格"]').exists()).toBe(false)
  })

  it('can hide the toolbar while keeping the editable area', async () => {
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', ''), toolbarMode: 'hidden' },
      global,
    })

    await flushPromises()
    expect(wrapper.find('.rich-editor__toolbar').exists()).toBe(false)
    expect(wrapper.find('[role="textbox"]').exists()).toBe(true)
    expect(wrapper.find('input[type="file"]').exists()).toBe(true)
  })

  it('keeps the native context menu and opens editing tools with Ctrl + right-click', async () => {
    const wrapper = mount(RichTextEditor, {
      props: {
        modelValue: content('<p>需要编辑的文字</p>', '需要编辑的文字'),
        toolbarMode: 'hidden',
        contextTools: true,
      },
      global,
    })

    await flushPromises()
    expect(wrapper.find('.rich-editor__toolbar').exists()).toBe(false)
    expect(wrapper.findAll('[aria-label="更多编辑工具"]')).toHaveLength(1)

    const editor = wrapper.get('[role="textbox"]')
    const nativeMenuEvent = new MouseEvent('contextmenu', { bubbles: true, cancelable: true })
    editor.element.dispatchEvent(nativeMenuEvent)
    expect(nativeMenuEvent.defaultPrevented).toBe(false)

    const editingToolsEvent = new MouseEvent('contextmenu', {
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
      clientX: 120,
      clientY: 80,
    })
    editor.element.dispatchEvent(editingToolsEvent)
    await flushPromises()

    expect(editingToolsEvent.defaultPrevented).toBe(true)
    expect(document.body.textContent).not.toContain('普通右键可使用语音输入')
    expect(document.body.textContent).not.toContain('斜体')
    expect(document.body.textContent).not.toContain('Ctrl+I')
    expect(document.body.textContent).toContain('插入图片')
    expect(document.body.textContent).toContain('插入表格')
    expect(document.body.textContent).toContain('插入公式')

    const fileInput = wrapper.get<HTMLInputElement>('input[type="file"]')
    const clickSpy = vi.spyOn(fileInput.element, 'click')
    const imageMenuItem = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')]
      .find((item) => item.textContent?.includes('插入图片'))
    imageMenuItem?.click()
    expect(clickSpy).toHaveBeenCalledOnce()

    wrapper.unmount()
  })

  it('shows imported editable formulas as typeset mathematics instead of raw LaTeX', async () => {
    const wrapper = mount(RichTextEditor, {
      props: {
        modelValue: {
          schemaVersion: 2,
          editor: 'tiptap',
          document: {
            type: 'doc',
            content: [{
              type: 'paragraph',
              content: [
                { type: 'text', text: '675' },
                { type: 'mathNode', attrs: { latex: '^{\\circ}' } },
                { type: 'text', text: '用弧度制表示为 ' },
                { type: 'mathNode', attrs: { latex: '\\frac{11}{4}\\pi' } },
              ],
            }],
          },
          html: '',
          plainText: '675°用弧度制表示为 11/4π',
        } satisfies RichContent,
      },
      global,
    })

    await flushPromises()
    const formulas = wrapper.findAll('.math-node')
    expect(formulas).toHaveLength(2)
    expect(formulas[0]?.find('.katex-html').text()).toContain('∘')
    expect(formulas[1]?.find('.katex-html .frac-line').exists()).toBe(true)
    expect(formulas[1]?.attributes('data-latex')).toBe('\\frac{11}{4}\\pi')
  })

  it('lets the user select an image and resize it from inside the editor', async () => {
    const wrapper = mount(RichTextEditor, {
      props: {
        modelValue: content('<p><img src="data:image/png;base64,AA==" width="200" alt="坐标图"></p>', '[图片]'),
      },
      global,
    })

    await flushPromises()
    await wrapper.get('.rich-editor-image-node img').trigger('click')
    await flushPromises()
    expect(wrapper.get('.rich-editor-image-node').classes()).toContain('is-selected')
    const handle = wrapper.get('[aria-label="拖动调整图片大小"]')
    await handle.trigger('keydown', { key: 'ArrowRight' })
    await flushPromises()

    const updates = wrapper.emitted('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0] as RichContent
    const document = latest.document as {
      content?: Array<{ content?: Array<{ type?: string; attrs?: { width?: number } }> }>
    }
    expect(document.content?.[0]?.content?.[0]).toMatchObject({
      type: 'image',
      attrs: { width: 210 },
    })
  })

  it('preserves managed image identifiers after resizing', async () => {
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
    const nodeId = '019fa7fc-2c03-7111-a8b6-4166afe943bd'
    const wrapper = mount(RichTextEditor, {
      props: {
        modelValue: content(
          `<p><img src="data:image/png;base64,AA==" data-resource-id="${resourceId}" data-node-id="${nodeId}" width="200"></p>`,
          '[image]',
        ),
      },
      global,
    })

    await flushPromises()
    await wrapper.get('.rich-editor-image-node img').trigger('click')
    await wrapper.get('.rich-editor-image-node__handle').trigger('keydown', { key: 'ArrowRight' })
    await flushPromises()

    const updates = wrapper.emitted('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0] as RichContent
    const document = latest.document as {
      content?: Array<{ content?: Array<{ type?: string; attrs?: Record<string, unknown> }> }>
    }
    expect(document.content?.[0]?.content?.[0]).toMatchObject({
      type: 'image',
      attrs: { width: 210, resourceId, nodeId },
    })
    expect(latest.html).toContain(`data-resource-id="${resourceId}"`)
    expect(latest.html).toContain(`data-node-id="${nodeId}"`)
  })

  it('stores a newly selected image and persists only its managed reference', async () => {
    const resourceId = '019fa7fc-2c03-7111-a8b6-4166afe943bc'
    const store = vi.spyOn(backend, 'storeManagedImages').mockResolvedValue([{
      resourceId,
      mimeType: 'image/png',
      dataBase64: 'cG5nLWJ5dGVz',
      widthPx: 32,
      heightPx: 16,
    }])
    const wrapper = mount(RichTextEditor, {
      props: { modelValue: content('', '') },
      global,
    })
    const file = new File(['png-bytes'], 'diagram.png', { type: 'image/png' })
    const input = wrapper.get<HTMLInputElement>('input[type="file"]')
    Object.defineProperty(input.element, 'files', { configurable: true, value: [file] })
    await input.trigger('change')
    await vi.waitFor(() => {
      expect(store).toHaveBeenCalledWith([{
        dataBase64: expect.any(String),
        originalFilename: 'diagram.png',
      }])
    })
    await flushPromises()
    const updates = wrapper.emitted('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0] as RichContent
    expect(latest.html).toContain(`data-resource-id="${resourceId}"`)
    expect(latest.html).toContain('data-node-id=')
    expect(latest.html).not.toContain('data:image/')
    expect(latest.document).toMatchObject({
      content: [{ content: [{ type: 'image', attrs: { resourceId, src: null } }] }],
    })

    wrapper.unmount()
    store.mockRestore()
  })
})

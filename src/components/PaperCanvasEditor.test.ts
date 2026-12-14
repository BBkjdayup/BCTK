import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ElementType, EDITOR_CLIPBOARD } from '@hufe921/canvas-editor'
import { ElMessage, ElMessageBox } from 'element-plus'
import { backend } from '../services/backend'
import type { ManagedImagePayload, Paper, PaperLayout, Question } from '../types/domain'
import * as canvasPrint from '../utils/canvasPrint'
import { CANVAS_EDITOR_VERSION, paperLayoutSourceSignature } from '../utils/paperLayout'
import PaperCanvasEditor from './PaperCanvasEditor.vue'

const canvasMock = vi.hoisted(() => ({
  failuresRemaining: 0,
  constructorCalls: 0,
  pageScales: [] as number[],
  paperSizes: [] as Array<[number, number]>,
  paperDirections: [] as string[],
  paperMargins: [] as number[][],
  columnsCalls: [] as unknown[],
  initialScales: [] as number[],
  initialOptions: [] as Array<Record<string, unknown>>,
  setValueCalls: 0,
  setValueFailuresRemaining: 0,
  wordCountFailuresRemaining: 0,
  destroyCalls: 0,
  updateElementCalls: 0,
  insertedElementLists: [] as unknown[][],
  insertedImages: [] as Array<{ value: string; width: number; height: number }>,
  insertedHyperlinks: [] as Array<{ valueList: unknown[]; url: string }>,
  insertedTables: [] as Array<[number, number]>,
  searchCalls: [] as Array<string | null>,
  getImageImpl: null as null | (() => Promise<string[]>),
  lastOverride: null as Record<string, unknown> | null,
  lastCommand: null as Record<string, (...args: never[]) => unknown> | null,
}))

vi.mock('@hufe921/canvas-editor', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@hufe921/canvas-editor')>()
  class MockEditor {
    listener: Record<string, unknown> = {}
    override: Record<string, unknown> = {}
    eventBus = { on: vi.fn(), off: vi.fn() }
    command: Record<string, (...args: never[]) => unknown>
    private data: unknown
    private options: Record<string, unknown>

    constructor(_container: HTMLDivElement, data: unknown, options: Record<string, unknown>) {
      canvasMock.constructorCalls += 1
      if (canvasMock.failuresRemaining > 0) {
        canvasMock.failuresRemaining -= 1
        throw new Error('invalid persisted canvas snapshot')
      }
      this.data = data
      this.options = { scale: 1, defaultFont: '宋体', defaultSize: 16, ...options }
      canvasMock.initialScales.push(Number(this.options.scale))
      canvasMock.initialOptions.push({ ...this.options })
      canvasMock.lastOverride = this.override
      this.command = {
        getOptions: () => this.options,
        getValue: () => ({ data: this.data, options: this.options }),
        getRange: () => ({ startIndex: 1, endIndex: 1 }),
        executeReplaceRange: vi.fn(),
        executeUpdateOptions: vi.fn((options: Record<string, unknown>) => { this.options = options }),
        getWordCount: async () => {
          if (canvasMock.wordCountFailuresRemaining > 0) {
            canvasMock.wordCountFailuresRemaining -= 1
            throw new Error('worker unavailable')
          }
          return 12
        },
        getCursorPosition: () => null,
        executeSetValue: (next: unknown) => {
          canvasMock.setValueCalls += 1
          if (canvasMock.setValueFailuresRemaining > 0) {
            canvasMock.setValueFailuresRemaining -= 1
            throw new Error('formula normalization unavailable')
          }
          this.data = next
        },
        executeInsertElementList: (elements: unknown[]) => {
          canvasMock.insertedElementLists.push(elements)
        },
        executeImage: (payload: { value: string; width: number; height: number }) => {
          canvasMock.insertedImages.push(payload)
        },
        getRangeText: () => '',
        executeHyperlink: (payload: { valueList: unknown[]; url: string }) => {
          canvasMock.insertedHyperlinks.push(payload)
        },
        executeInsertTable: (rows: number, cols: number) => {
          canvasMock.insertedTables.push([rows, cols])
        },
        getImage: async () => (canvasMock.getImageImpl ? await canvasMock.getImageImpl() : ['data:image/png;base64,AA==']),
        executeSearch: (keyword: string | null) => {
          canvasMock.searchCalls.push(keyword)
        },
        executePaste: () => {
          const paste = this.override.paste as (() => { preventDefault?: boolean } | undefined) | undefined
          paste?.()
        },
        getElementById: () => [],
        executeUpdateElementById: () => { canvasMock.updateElementCalls += 1 },
        executePageScale: (scale: number) => { canvasMock.pageScales.push(scale) },
        executePaperSize: (width: number, height: number) => {
          canvasMock.paperSizes.push([width, height])
          this.options.width = width
          this.options.height = height
        },
        executePaperDirection: (direction: string) => {
          canvasMock.paperDirections.push(direction)
          this.options.paperDirection = direction
        },
        executeSetPaperMargin: (margins: number[]) => {
          canvasMock.paperMargins.push([...margins])
          this.options.margins = [...margins]
        },
        executeSetColumns: (column: unknown) => {
          canvasMock.columnsCalls.push(column)
          this.options.column = column
        },
      }
      canvasMock.lastCommand = this.command
    }

    destroy() { canvasMock.destroyCalls += 1 }
  }
  return { ...actual, default: MockEditor }
})

function testPaper(): Paper {
  const rich = (plainText: string) => ({ schemaVersion: 1 as const, html: `<p>${plainText}</p>`, plainText })
  const question: Question = {
    id: 'question-1',
    type: 'single_choice',
    stem: rich('第一题'),
    options: [],
    answer: rich('A'),
    explanation: rich(''),
    subjectId: 'subject-1',
    chapterId: 'chapter-1',
    subjectName: '计算机',
    chapterName: '网络',
    tags: [],
    contentVersion: 1,
    createdAt: 1,
    updatedAt: 1,
  }
  return {
    id: 'paper-1',
    title: '测试试卷',
    compositionMode: 'manual',
    generationConfig: null,
    status: 'draft',
    items: [{
      id: 'paper-item-1',
      sourceQuestionId: question.id,
      position: 0,
      snapshot: question,
    }],
    exportContentMode: 'paper_only',
    subjectSummaryText: '计算机',
    rowVersion: 1,
    createdAt: 1,
    updatedAt: 1,
  }
}

function staleLayout(): PaperLayout {
  return {
    schemaVersion: 1,
    editor: 'canvas-editor',
    editorVersion: CANVAS_EDITOR_VERSION,
    sourceSignature: 'outdated-signature',
    data: { main: [{ value: '旧排版' }] },
    options: {},
  }
}

afterEach(() => {
  canvasMock.failuresRemaining = 0
  canvasMock.constructorCalls = 0
  canvasMock.pageScales = []
  canvasMock.paperSizes = []
  canvasMock.paperDirections = []
  canvasMock.paperMargins = []
  canvasMock.columnsCalls = []
  canvasMock.initialScales = []
  canvasMock.initialOptions = []
  canvasMock.setValueCalls = 0
  canvasMock.setValueFailuresRemaining = 0
  canvasMock.wordCountFailuresRemaining = 0
  canvasMock.destroyCalls = 0
  canvasMock.updateElementCalls = 0
  canvasMock.insertedElementLists = []
  canvasMock.insertedImages = []
  canvasMock.insertedHyperlinks = []
  canvasMock.insertedTables = []
  canvasMock.searchCalls = []
  canvasMock.getImageImpl = null
  canvasMock.lastOverride = null
  canvasMock.lastCommand = null
  window.localStorage.removeItem(EDITOR_CLIPBOARD)
  vi.restoreAllMocks()
})

describe('PaperCanvasEditor', () => {
  it('removes the outline so the full workspace is available to the paper', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    await flushPromises()

    expect(wrapper.find('.paper-outline').exists()).toBe(false)
    expect(wrapper.find('.paper-canvas-scroll').exists()).toBe(true)
    wrapper.unmount()
  })

  it('separates the editor and settings into two frames while keeping one toolbar row', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
      slots: {
        settings: '<section class="test-settings">排版内容</section>',
      },
    })
    await flushPromises()

    expect(wrapper.get('.paper-canvas-shell').classes()).toContain('has-settings')
    expect(wrapper.get('.paper-canvas-main').find('.paper-canvas-toolbar').exists()).toBe(true)
    expect(wrapper.get('.paper-canvas-main').element.nextElementSibling).toBe(
      wrapper.get('.paper-canvas-settings-slot').element,
    )
    expect(wrapper.findAll('.toolbar-row')).toHaveLength(1)
    expect(wrapper.get('.paper-canvas-settings-slot').text()).toContain('排版内容')
    expect(wrapper.findAll('.fit-control')).toHaveLength(2)
    expect(wrapper.get('button[aria-label="撤销"]').find('svg').exists()).toBe(true)
    expect(wrapper.get('button[aria-label="重做"]').find('svg').exists()).toBe(true)
    expect(wrapper.get('button[aria-label="格式刷"]').find('svg').exists()).toBe(true)
    expect(wrapper.get('button[aria-label="格式刷"]').text()).toBe('')
    expect(wrapper.get('button[aria-label="左对齐"]').find('.align-icon').exists()).toBe(true)
    expect(wrapper.get('.toolbar-print').find('svg').exists()).toBe(true)
    wrapper.unmount()
  })

  it('shows the search input only after clicking the search icon', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    await flushPromises()

    const searchButton = wrapper.get('button[aria-label="查找"]')
    expect(searchButton.find('svg').exists()).toBe(true)
    expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)

    await searchButton.trigger('click')

    expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)
    expect(searchButton.classes()).toContain('active')
    wrapper.unmount()
  })

  it('applies a selected paper size and saves it with the canvas layout', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    await flushPromises()

    await wrapper.get('summary[aria-label="页面"]').trigger('click')
    await wrapper.get('select[aria-label="纸张大小"]').setValue('a3')
    await wrapper.get('select[aria-label="纸张方向"]').setValue('landscape')
    await wrapper.get('.page-apply').trigger('click')

    expect(canvasMock.paperSizes[canvasMock.paperSizes.length - 1]).toEqual([1123, 1587])
    expect(canvasMock.paperDirections[canvasMock.paperDirections.length - 1]).toBe('horizontal')
    const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
    expect(updates[updates.length - 1]?.[0].pageSetup).toEqual({
      widthMm: 420,
      heightMm: 297,
    })
    wrapper.unmount()
  })

  it('can scale the paper to the available workspace width', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    await flushPromises()
    const scroll = wrapper.get('.paper-canvas-scroll').element
    Object.defineProperty(scroll, 'clientWidth', { configurable: true, value: 1000 })
    Object.defineProperty(scroll, 'clientHeight', { configurable: true, value: 700 })

    await wrapper.get('.fit-control:last-child').trigger('click')
    await new Promise((resolve) => window.requestAnimationFrame(resolve))

    expect(canvasMock.pageScales[canvasMock.pageScales.length - 1]).toBe(1.15)
    wrapper.unmount()
  })

  it('automatically regenerates layouts saved by an older adapter version', async () => {
    const oldLayout: PaperLayout = {
      ...staleLayout(),
      editorVersion: '0.9.137-zhitiku.9',
      data: { main: [{ value: '\\(x^2\\)' }] },
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: oldLayout },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(1)
    const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0]
    expect(latest?.editorVersion).toBe(CANVAS_EDITOR_VERSION)
    expect(latest?.data.main).toEqual(expect.arrayContaining([
      expect.objectContaining({ value: expect.stringContaining('测试试卷') }),
    ]))
    expect(latest?.data.main).not.toEqual(expect.arrayContaining([
      expect.objectContaining({ value: '\\(x^2\\)' }),
    ]))
    wrapper.unmount()
  })

  it('rebuilds v0.1.40 layouts that flattened tables and images into text', async () => {
    const oldLayout: PaperLayout = {
      ...staleLayout(),
      editorVersion: '0.9.137-zhitiku.10',
      data: { main: [{ value: 'x\t\ny\t\n[图片]' }] },
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: oldLayout },
    })
    await flushPromises()

    const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0]
    expect(latest?.editorVersion).toBe(CANVAS_EDITOR_VERSION)
    expect(latest?.data.main).not.toEqual(expect.arrayContaining([
      expect.objectContaining({ value: expect.stringContaining('[图片]') }),
    ]))
    wrapper.unmount()
  })

  it('preserves manually edited old layouts that do not contain legacy formula text', async () => {
    const source = testPaper()
    const oldLayout: PaperLayout = {
      ...staleLayout(),
      editorVersion: '0.9.137-zhitiku.9',
      sourceSignature: paperLayoutSourceSignature(source),
      data: { main: [{ value: '用户手工调整的排版' }] },
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: oldLayout },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(1)
    expect(wrapper.emitted('update:modelValue')).toBeUndefined()
    wrapper.unmount()
  })

  it('automatically regenerates a current layout after the paper basket changes', async () => {
    const source = testPaper()
    const oldLayout: PaperLayout = {
      ...staleLayout(),
      pageSetup: { widthMm: 297, heightMm: 420 },
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: oldLayout },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(1)
    const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0]
    expect(latest?.sourceSignature).toBe(paperLayoutSourceSignature(source))
    expect(latest?.sourceSignature).not.toBe('outdated-signature')
    expect(latest?.pageSetup).toEqual({ widthMm: 297, heightMm: 420 })
    expect(latest?.data.main).toEqual(expect.arrayContaining([
      expect.objectContaining({ value: expect.stringContaining('测试试卷') }),
    ]))
    expect(wrapper.find('.paper-canvas-warning').exists()).toBe(false)
    wrapper.unmount()
  })

  it('allows regeneration after a persisted snapshot leaves the editor blank', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    canvasMock.failuresRemaining = 2
    const source = testPaper()
    const storedLayout: PaperLayout = {
      ...staleLayout(),
      sourceSignature: paperLayoutSourceSignature(source),
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: storedLayout },
    })
    await flushPromises()

    const regenerate = wrapper.get('.toolbar-regenerate')
    expect((regenerate.element as HTMLButtonElement).disabled).toBe(false)
    expect(regenerate.attributes('aria-label')).toBe('恢复模板排版')
    expect(regenerate.text()).toContain('重新生成')

    await regenerate.trigger('click')
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(3)
    const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
    const latest = updates[updates.length - 1]?.[0]
    expect(latest?.sourceSignature).not.toBe('outdated-signature')
    expect(latest?.data.main).toEqual(expect.arrayContaining([
      expect.objectContaining({ value: expect.stringContaining('测试试卷') }),
    ]))
    wrapper.unmount()
  })

  it('caps the automatic preview scale before mounting a large paper', async () => {
    const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1600)
    const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(1200)
    const source = testPaper()
    const item = source.items[0]!
    source.items = Array.from({ length: 200 }, (_, index) => ({
      ...item,
      id: `paper-item-${index + 1}`,
      position: index,
    }))

    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: null },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(1)
    expect(canvasMock.initialScales[0]).toBe(0.5)
    wrapper.unmount()
    width.mockRestore()
    height.mockRestore()
  }, 20000)

  it('separates a restored footer from page numbers and releases the row when cleared', async () => {
    const source = testPaper()
    const saved: PaperLayout = {
      ...staleLayout(),
      sourceSignature: paperLayoutSourceSignature(source),
      data: { main: [{ value: '题面' }], footer: [{ value: '姓名\n班级' }] },
      options: {
        pageNumber: { bottom: 42, size: 12, disabled: false, format: '共 {pageCount} 页' },
        footer: { bottom: 42, editable: true },
      },
    }
    const wrapper = mount(PaperCanvasEditor, { props: { paper: source, modelValue: saved } })
    try {
      await flushPromises()
      expect(canvasMock.initialOptions.at(-1)?.footer).toMatchObject({ bottom: 58 })
      const command = canvasMock.lastCommand!
      const flush = (wrapper.vm as unknown as { flushLayout: () => void }).flushLayout
      const data = (command.getValue!() as { data: { footer: { value: string }[] } }).data
      data.footer = [{ value: '\n' }]
      flush()
      expect(command.executeUpdateOptions).toHaveBeenCalledWith(expect.objectContaining({
        footer: { bottom: 42, editable: true },
        pageNumber: saved.options.pageNumber,
      }))
      expect(command.executeReplaceRange).toHaveBeenCalledWith({ startIndex: 1, endIndex: 1 })
      data.footer = [{ value: '重新填写' }]
      flush()
      flush()
      expect(command.executeUpdateOptions).toHaveBeenCalledTimes(2)
      const updates = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
      expect(updates.at(-1)?.[0].options.footer).toMatchObject({ bottom: 58 })
    } finally {
      wrapper.unmount()
    }
  })

  it('normalizes all formula dimensions with one canvas value update', async () => {
    const source = testPaper()
    const formulaLayout: PaperLayout = {
      schemaVersion: 1,
      editor: 'canvas-editor',
      editorVersion: CANVAS_EDITOR_VERSION,
      sourceSignature: paperLayoutSourceSignature(source),
      data: {
        main: Array.from({ length: 40 }, (_, index) => ({
          id: `formula-${index}`,
          type: ElementType.LATEX,
          value: 'x^2',
          width: 40,
          height: 20,
          extension: {
            kind: 'paper-formula',
            paperItemId: source.items[0]!.id,
            contentSlot: 'stem',
            ordinal: index,
            sourceLatex: 'x^2',
          },
        })),
      },
      options: {},
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: formulaLayout },
    })
    await flushPromises()

    expect(canvasMock.setValueCalls).toBe(1)
    expect(canvasMock.updateElementCalls).toBe(0)
    wrapper.unmount()
  })

  it('keeps the canvas usable when optional formula normalization fails', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    canvasMock.setValueFailuresRemaining = 1
    const source = testPaper()
    const formulaLayout: PaperLayout = {
      ...staleLayout(),
      sourceSignature: paperLayoutSourceSignature(source),
      data: {
        main: [{
          id: 'formula-1',
          type: ElementType.LATEX,
          value: 'x^2',
          width: 40,
          height: 20,
          extension: {
            kind: 'paper-formula',
            paperItemId: source.items[0]!.id,
            contentSlot: 'stem',
            ordinal: 0,
            sourceLatex: 'x^2',
          },
        }],
      },
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, modelValue: formulaLayout },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(2)
    expect(canvasMock.destroyCalls).toBeGreaterThanOrEqual(1)
    expect(wrapper.find('.paper-canvas-progress.is-error').exists()).toBe(false)
    wrapper.unmount()
  })

  it('does not fail canvas initialization when the word-count worker is unavailable', async () => {
    vi.spyOn(console, 'warn').mockImplementation(() => {})
    canvasMock.wordCountFailuresRemaining = 1
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    await flushPromises()

    expect(canvasMock.constructorCalls).toBe(1)
    expect(wrapper.find('.paper-canvas-progress.is-error').exists()).toBe(false)
    expect(wrapper.text()).toContain('字数：')
    wrapper.unmount()
  })

  it('sanitizes inherited dark-theme body text color when pasting HTML while preserving explicit colors', async () => {
    const previousColor = document.body.style.color
    document.body.style.color = 'rgb(238, 242, 249)'
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      const paste = canvasMock.lastOverride?.paste as ((evt?: ClipboardEvent) => { preventDefault?: boolean } | undefined) | undefined
      expect(typeof paste).toBe('function')

      const htmlPasteEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/html' }],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p>粘贴普通文字<span style="color:#dc2626">粘贴红字</span></p>'
              : '粘贴普通文字粘贴红字'
          ),
        },
      } as unknown as ClipboardEvent

      expect(paste!(htmlPasteEvent)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedElementLists).toHaveLength(1)
      const inserted = canvasMock.insertedElementLists[0] as Array<{ value: string; color?: string }>
      expect(inserted.find((item) => item.value.includes('粘贴普通文字'))?.color).toBeUndefined()
      expect(inserted.find((item) => item.value.includes('粘贴红字'))?.color?.replace(/\s+/g, '')).toBe('rgb(220,38,38)')

      const plainPasteEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/plain' }],
          getData: (type: string) => (type === 'text/plain' ? '纯文本' : ''),
        },
      } as unknown as ClipboardEvent
      expect(paste!(plainPasteEvent)).toEqual({ preventDefault: false })
    } finally {
      document.body.style.color = previousColor
      wrapper.unmount()
    }
  })

  it('handles mixed image+HTML paste, plain-text paste option, dark highlight cleanup, and ignores empty internal clipboard on external image paste', async () => {
    const originalClipboard = navigator.clipboard
    const originalFileReader = window.FileReader
    const originalImage = window.Image
    class MockFileReader {
      result: string | null = null
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() {
        this.result = 'data:image/png;base64,iVBORw0KGgo='
        this.onload?.()
      }
    }
    class MockImage {
      naturalWidth = 320
      naturalHeight = 180
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      set src(_value: string) {
        this.onload?.()
      }
    }
    vi.stubGlobal('FileReader', MockFileReader)
    vi.stubGlobal('Image', MockImage)

    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      const paste = canvasMock.lastOverride?.paste as ((evt?: unknown) => { preventDefault?: boolean } | undefined)
      const executePaste = canvasMock.lastCommand?.executePaste as ((payload?: { isPlainText?: boolean }) => void)

      // 1. Ctrl+V 混合剪贴板（无实质正文的单图包装 HTML + image/* 文件）：无 getAsFile 时绝不放行未净化 HTML，始终拦截默认粘贴；有 getAsFile 时直接插入图片不吞图
      const mixedWithoutGetter = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'image/png' },
          ],
          getData: (type: string) => (type === 'text/html' ? '<meta charset="utf-8"><img src="file:///C:/temp/a.png">' : ''),
        },
      } as unknown as ClipboardEvent
      expect(paste(mixedWithoutGetter)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedImages).toHaveLength(0)
      expect(canvasMock.insertedElementLists).toHaveLength(0)

      const mixedWithFile = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'image/png', getAsFile: () => new Blob(['img'], { type: 'image/png' }) },
          ],
          getData: (type: string) => (type === 'text/html' ? '<img src="https://example.com/blocked.png">' : ''),
        },
      } as unknown as ClipboardEvent
      expect(paste(mixedWithFile)).toEqual({ preventDefault: true })
      await flushPromises()
      expect(canvasMock.insertedImages).toHaveLength(1)
      expect(canvasMock.insertedImages[0]).toEqual({
        value: 'data:image/png;base64,iVBORw0KGgo=',
        width: 320,
        height: 180,
      })

      // 2. 纯文本粘贴选项 executePaste({ isPlainText: true }) 不强转富文本，且规范化 Windows 裸 \r 与 \r\n
      const readTextMock = vi.fn().mockResolvedValue('第一行\r\n第二行\r第三行')
      const readMock = vi.fn().mockResolvedValue([{
        types: ['text/html', 'text/plain'],
        getType: async (type: string) => new Blob([
          type === 'text/html' ? '<p style="color:#dc2626"><strong>富文本</strong></p>' : '第一行\r\n第二行\r第三行',
        ], { type }),
      }])
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: { read: readMock, readText: readTextMock },
      })

      executePaste({ isPlainText: true })
      await flushPromises()
      expect(canvasMock.insertedElementLists).toEqual([[{ value: '第一行\n第二行\n第三行' }]])

      // 3. 暗色表面背景与浅灰脏字色在粘贴时被同步清洗
      const darkDirtyEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/html' }],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p><span style="background-color:#131a27;color:#c2cde0">暗色复制正文</span></p>'
              : '暗色复制正文'
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(darkDirtyEvent)).toEqual({ preventDefault: true })
      const cleaned = canvasMock.insertedElementLists.at(-1) as Array<{ value: string; color?: string; highlight?: string }>
      const target = cleaned.find((item) => item.value.includes('暗色复制正文'))
      expect(target?.highlight).toBeUndefined()
      expect(target?.color).toBeUndefined()

      // 4. 外部纯图片剪贴板（含空文本 + 仅被净化清空的 HTML + image/png）不会误回放旧空文本内部对象，且顺延插入新图片
      window.localStorage.setItem(EDITOR_CLIPBOARD, JSON.stringify({
        text: '   ',
        elementList: [{ value: '旧内部对象' }],
      }))
      readTextMock.mockResolvedValue('')
      readMock.mockResolvedValue([{
        types: ['text/html', 'image/png'],
        getType: async (type: string) => (
          type === 'text/html'
            ? new Blob(['<script>alert(1)</script>'], { type })
            : new Blob(['new-img'], { type: 'image/png' })
        ),
      }])
      canvasMock.insertedImages = []
      const beforeListsCount = canvasMock.insertedElementLists.length
      expect(paste()).toEqual({ preventDefault: true })
      await flushPromises()
      expect(canvasMock.insertedElementLists).toHaveLength(beforeListsCount)
      expect(canvasMock.insertedImages).toHaveLength(1)
      expect(window.localStorage.getItem(EDITOR_CLIPBOARD)).toBeNull()
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: originalClipboard,
      })
      vi.stubGlobal('FileReader', originalFileReader)
      vi.stubGlobal('Image', originalImage)
      wrapper.unmount()
    }
  })

  it('mutually excludes search popover and tool menus, and closes both on outside pointerdown or Escape', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
      attachTo: document.body,
    })
    try {
      await flushPromises()
      const pageSummary = wrapper.get('summary[aria-label="页面"]')
      const pageDetails = pageSummary.element.parentElement as HTMLDetailsElement
      const searchButton = wrapper.get('button[aria-label="查找"]')

      await pageSummary.trigger('click')
      expect(pageDetails.open).toBe(true)

      // 打开查找框时互斥关闭已展开的 <details>
      await searchButton.trigger('click')
      expect(pageDetails.open).toBe(false)
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)

      // 展开 <details> 时互斥关闭查找框并清空搜索
      await pageSummary.trigger('click')
      expect(pageDetails.open).toBe(true)
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)

      // 点击画布外部区域（pointerdown）关闭已展开菜单
      const outside = document.createElement('div')
      document.body.appendChild(outside)
      try {
        outside.dispatchEvent(new Event('pointerdown', { bubbles: true }))
        await flushPromises()
        expect(pageDetails.open).toBe(false)
      } finally {
        outside.remove()
      }

      // 按 Escape 关闭查找框
      await searchButton.trigger('click')
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      await flushPromises()
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })

  it('never passes unsanitized HTML through on mixed hasFile && !imageFile paste and falls back safely', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      const paste = canvasMock.lastOverride?.paste as ((evt?: unknown) => { preventDefault?: boolean } | undefined)

      // 1. 恶意单图 HTML + 非图片文件（application/pdf）：绝不可放行给原生未净化解析器，有纯文本时安全降级
      const evilImgWithNonImageFile = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'application/pdf', getAsFile: () => new Blob(['pdf'], { type: 'application/pdf' }) },
          ],
          getData: (type: string) => (
            type === 'text/html'
              ? '<img src=x onerror="window.__xss=1">'
              : '纯文本兜底\r\n第二行'
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(evilImgWithNonImageFile)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedImages).toHaveLength(0)
      expect(canvasMock.insertedElementLists).toEqual([[{ value: '纯文本兜底\n第二行' }]])

      // 2. 恶意 iframe HTML + image/png 但 getAsFile() 返回 null：绝不可放行，且无纯文本时不写入任何元素
      canvasMock.insertedElementLists = []
      const evilIframeWithNullFile = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'image/png', getAsFile: () => null },
          ],
          getData: (type: string) => (
            type === 'text/html' ? '<iframe src="https://evil.test"></iframe>' : ''
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(evilIframeWithNullFile)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedImages).toHaveLength(0)
      expect(canvasMock.insertedElementLists).toHaveLength(0)

      // 3. 含正文与恶意标签的混合 HTML + image/png 但 getAsFile() => null：净化后仍保留安全正文并拦截原生默认粘贴
      const mixedRichWithNullFile = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'image/png', getAsFile: () => null },
          ],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p>安全正文</p><iframe src="https://evil.test"></iframe>'
              : '安全正文'
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(mixedRichWithNullFile)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedElementLists).toHaveLength(1)
      const inserted = canvasMock.insertedElementLists[0] as Array<{ value: string; type?: string }>
      expect(inserted.map((el) => el.value).join('')).toContain('安全正文')
      expect(inserted.some((el) => el.type === 'block')).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })

  it('keeps search highlights when clicking outside with non-empty keyword, collapses on empty keyword, and handles Text node targets', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
      attachTo: document.body,
    })
    try {
      await flushPromises()
      const searchButton = wrapper.get('button[aria-label="查找"]')
      const canvasScroll = wrapper.get('.paper-canvas-scroll').element

      // 1. 关键词为空时点击画布外部可自动收起查找框
      await searchButton.trigger('click')
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)
      canvasScroll.dispatchEvent(new Event('pointerdown', { bubbles: true }))
      await flushPromises()
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)

      // 2. 输入关键词并触发查找后，点击画布/滚动条不收起查找框且不清空高亮
      await searchButton.trigger('click')
      const input = wrapper.get('input[aria-label="查找内容"]')
      await input.setValue('第一题')
      await input.trigger('keyup', { key: 'Enter' })
      expect(canvasMock.searchCalls.at(-1)).toBe('第一题')
      const searchCountAfterMatch = canvasMock.searchCalls.length

      canvasScroll.dispatchEvent(new Event('pointerdown', { bubbles: true }))
      await flushPromises()
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)
      expect(canvasMock.searchCalls).toHaveLength(searchCountAfterMatch)

      // 3. 点击查找框内 Text 节点同样不误收起
      const textNode = document.createTextNode('查找文本节点')
      wrapper.get('.search-tool').element.appendChild(textNode)
      try {
        textNode.dispatchEvent(new Event('pointerdown', { bubbles: true }))
        await flushPromises()
        expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(true)
      } finally {
        textNode.remove()
      }

      // 4. 点击查找图标按钮主动关闭并清除高亮
      await searchButton.trigger('click')
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)
      expect(canvasMock.searchCalls.at(-1)).toBeNull()

      // 5. 有关键词时按 Escape 同样可主动关闭并清除高亮
      await searchButton.trigger('click')
      await wrapper.get('input[aria-label="查找内容"]').setValue('第一题')
      await wrapper.get('input[aria-label="查找内容"]').trigger('keyup', { key: 'Enter' })
      expect(canvasMock.searchCalls.at(-1)).toBe('第一题')

      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      await flushPromises()
      expect(wrapper.find('input[aria-label="查找内容"]').exists()).toBe(false)
      expect(canvasMock.searchCalls.at(-1)).toBeNull()
    } finally {
      wrapper.unmount()
    }
  })

  it('guards async paste operations against component unmount and editor instance replacement', async () => {
    const originalClipboard = navigator.clipboard
    const originalFileReader = window.FileReader
    const originalImage = window.Image
    const readerLoadCallbacks: Array<() => void> = []
    class DeferredFileReader {
      result: string | null = null
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() {
        this.result = 'data:image/png;base64,iVBORw0KGgo='
        readerLoadCallbacks.push(() => this.onload?.())
      }
    }
    class MockImage {
      naturalWidth = 200
      naturalHeight = 100
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      set src(_value: string) {
        this.onload?.()
      }
    }
    vi.stubGlobal('FileReader', DeferredFileReader)
    vi.stubGlobal('Image', MockImage)

    try {
      // 场景 A：异步图片粘贴（insertImageBlobIntoCanvas）await 期间组件销毁，恢复后不向已销毁实例写入
      const wrapperA = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      await flushPromises()
      const pasteA = canvasMock.lastOverride?.paste as ((evt?: unknown) => { preventDefault?: boolean } | undefined)
      const imgPasteEvent = {
        clipboardData: {
          items: [
            { kind: 'string', type: 'text/html' },
            { kind: 'file', type: 'image/png', getAsFile: () => new Blob(['img'], { type: 'image/png' }) },
          ],
          getData: (type: string) => (type === 'text/html' ? '<img src="https://example.com/a.png">' : ''),
        },
      } as unknown as ClipboardEvent
      expect(pasteA(imgPasteEvent)).toEqual({ preventDefault: true })
      expect(readerLoadCallbacks).toHaveLength(1)
      wrapperA.unmount()
      readerLoadCallbacks.forEach((cb) => cb())
      await flushPromises()
      expect(canvasMock.insertedImages).toHaveLength(0)

      // 场景 B：navigator.clipboard 异步粘贴 await 期间触发实例重建切换，旧实例回调恢复后绝不写入旧 command
      vi.spyOn(console, 'error').mockImplementation(() => {})
      let resolveClipboardRead!: (items: unknown[]) => void
      const deferredRead = new Promise<unknown[]>((resolve) => {
        resolveClipboardRead = resolve
      })
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: {
          read: vi.fn(() => deferredRead),
          readText: vi.fn().mockResolvedValue('新内容'),
        },
      })

      const wrapperB = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      try {
        await flushPromises()
        const oldCommand = canvasMock.lastCommand!
        const oldInsertSpy = vi.spyOn(oldCommand, 'executeInsertElementList')
        const oldImageSpy = vi.spyOn(oldCommand, 'executeImage')
        const pasteB = canvasMock.lastOverride?.paste as ((evt?: unknown) => { preventDefault?: boolean } | undefined)

        expect(pasteB()).toEqual({ preventDefault: true })

        // 触发重新生成并通过 executeSetValue 失败强制重建新 Editor 实例，替换旧实例
        canvasMock.setValueFailuresRemaining = 1
        await wrapperB.get('.toolbar-regenerate').trigger('click')
        await flushPromises()
        expect(canvasMock.constructorCalls).toBeGreaterThanOrEqual(3)
        expect(canvasMock.lastCommand).not.toBe(oldCommand)

        // 旧异步粘贴此时 resolve，不应写入旧 command 或新 command
        resolveClipboardRead([{
          types: ['text/html', 'text/plain'],
          getType: async (type: string) => new Blob([
            type === 'text/html' ? '<p>迟到的剪贴板内容</p>' : '迟到的剪贴板内容',
          ], { type }),
        }])
        await flushPromises()
        expect(oldInsertSpy).not.toHaveBeenCalled()
        expect(oldImageSpy).not.toHaveBeenCalled()
        expect(canvasMock.insertedElementLists).toHaveLength(0)
        expect(canvasMock.insertedImages).toHaveLength(0)
      } finally {
        wrapperB.unmount()
      }
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: originalClipboard,
      })
      vi.stubGlobal('FileReader', originalFileReader)
      vi.stubGlobal('Image', originalImage)
    }
  })

  it('clears search highlights immediately when search input is emptied or native search clear fires', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
      attachTo: document.body,
    })
    try {
      await flushPromises()
      await wrapper.get('button[aria-label="查找"]').trigger('click')
      const input = wrapper.get('input[aria-label="查找内容"]')

      await input.setValue('第一题')
      await input.trigger('keyup', { key: 'Enter' })
      expect(canvasMock.searchCalls.at(-1)).toBe('第一题')

      // 退格/清空输入框触发 input 事件时立即清除高亮
      await input.setValue('')
      expect(canvasMock.searchCalls.at(-1)).toBeNull()

      // 重新搜索后点击原生 × 清除按钮触发 search 事件时同样立即清除高亮
      await input.setValue('第一题')
      await input.trigger('keyup', { key: 'Enter' })
      expect(canvasMock.searchCalls.at(-1)).toBe('第一题')
      ;(input.element as HTMLInputElement).value = ''
      await input.trigger('input')
      await input.trigger('search')
      expect(canvasMock.searchCalls.at(-1)).toBeNull()
    } finally {
      wrapper.unmount()
    }
  })

  it('guards non-paste async actions (insertImage, addHyperlink, print, regenerate) against unmount and editor replacement', async () => {
    const originalFileReader = window.FileReader
    const originalImage = window.Image
    const readerFinishers: Array<(mode: 'load' | 'error') => void> = []
    class DeferredFileReader {
      result: string | null = null
      error: Error | null = new Error('read failed')
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      readAsDataURL() {
        readerFinishers.push((mode) => {
          if (mode === 'load') {
            this.result = 'data:image/png;base64,iVBORw0KGgo='
            this.onload?.()
          } else {
            this.onerror?.()
          }
        })
      }
    }
    class MockImage {
      naturalWidth = 200
      naturalHeight = 100
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      set src(_value: string) {
        this.onload?.()
      }
    }
    vi.stubGlobal('FileReader', DeferredFileReader)
    vi.stubGlobal('Image', MockImage)
    const errorSpy = vi.spyOn(ElMessage, 'error').mockImplementation(() => ({ close: () => {} }) as never)
    const printPagesSpy = vi.spyOn(canvasPrint, 'printCanvasPages').mockResolvedValue(undefined)

    try {
      // 1. insertImage 在 FileReader 挂起期间卸载组件，恢复失败也不弹错、成功也不写入
      const wrapperImg = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      await flushPromises()
      const fileInput = wrapperImg.get<HTMLInputElement>('input.hidden-file-input')
      Object.defineProperty(fileInput.element, 'files', {
        configurable: true,
        value: [new File(['png'], 'a.png', { type: 'image/png' })],
      })
      await fileInput.trigger('change')
      expect(readerFinishers).toHaveLength(1)
      wrapperImg.unmount()
      readerFinishers.pop()!('load')
      await flushPromises()
      expect(canvasMock.insertedImages).toHaveLength(0)
      expect(errorSpy).not.toHaveBeenCalled()

      // 2. addHyperlink 在弹窗挂起期间卸载组件，确认后不向已销毁实例写入
      let resolvePrompt!: (result: { value: string; action: 'confirm' }) => void
      vi.spyOn(ElMessageBox, 'prompt').mockImplementation(() => new Promise((resolve) => {
        resolvePrompt = resolve as typeof resolvePrompt
      }) as never)
      const wrapperLink = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      await flushPromises()
      const linkButton = wrapperLink.findAll('button').find((button) => button.text().includes('超链接'))
      expect(linkButton).toBeDefined()
      await linkButton!.trigger('click')
      wrapperLink.unmount()
      resolvePrompt({ value: 'https://example.com', action: 'confirm' })
      await flushPromises()
      expect(canvasMock.insertedHyperlinks).toHaveLength(0)

      // 3. print 在 getImage 挂起期间组件卸载或失败，不调用 printCanvasPages 且不弹错误
      let rejectGetImage!: (reason: Error) => void
      canvasMock.getImageImpl = () => new Promise<string[]>((_resolve, reject) => {
        rejectGetImage = reject
      })
      const wrapperPrint = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      await flushPromises()
      const printPromise = (wrapperPrint.vm as unknown as { print: () => Promise<void> }).print()
      wrapperPrint.unmount()
      rejectGetImage(new Error('canvas gone'))
      await printPromise
      await flushPromises()
      expect(printPagesSpy).not.toHaveBeenCalled()
      expect(errorSpy).not.toHaveBeenCalled()

      // 4. regenerate 在 yieldForPaint 挂起期间卸载，不重建新实例也不弹错
      const wrapperRegen = mount(PaperCanvasEditor, {
        props: { paper: testPaper(), modelValue: null },
      })
      await flushPromises()
      const constructorsBefore = canvasMock.constructorCalls
      const regenPromise = (wrapperRegen.vm as unknown as { regenerate: () => Promise<void> }).regenerate()
      wrapperRegen.unmount()
      await regenPromise
      await flushPromises()
      expect(canvasMock.constructorCalls).toBe(constructorsBefore)
      expect(errorSpy).not.toHaveBeenCalled()
    } finally {
      vi.stubGlobal('FileReader', originalFileReader)
      vi.stubGlobal('Image', originalImage)
    }
  })

  it('disables the print button and blocks print() while initializing or regenerating', async () => {
    const printPagesSpy = vi.spyOn(canvasPrint, 'printCanvasPages').mockResolvedValue(undefined)
    let getImageCalls = 0
    canvasMock.getImageImpl = async () => {
      getImageCalls += 1
      return ['data:image/png;base64,AA==']
    }

    // 1. 初始化期间（initializing = true）挂起受管图读取：打印按钮禁用且 print() 被拦截
    let resolveInitImage!: (value: ManagedImagePayload) => void
    const getManagedImageSpy = vi.spyOn(backend, 'getManagedImage').mockImplementationOnce(
      () => new Promise((resolve) => { resolveInitImage = resolve }),
    )
    const paperWithImage = testPaper()
    paperWithImage.items[0]!.snapshot.stem.html = '<p>题干<img data-resource-id="res-init-guard"></p>'
    const wrapperInit = mount(PaperCanvasEditor, {
      props: { paper: paperWithImage, modelValue: null },
    })
    try {
      await flushPromises()
      const initPrintBtn = wrapperInit.get<HTMLButtonElement>('.toolbar-print').element
      expect(initPrintBtn.disabled).toBe(true)
      await (wrapperInit.vm as unknown as { print: () => Promise<void> }).print()
      expect(getImageCalls).toBe(0)
      expect(printPagesSpy).not.toHaveBeenCalled()

      resolveInitImage({
        resourceId: 'res-init-guard',
        mimeType: 'image/png',
        dataBase64: 'AA==',
        widthPx: 64,
        heightPx: 32,
      })
      await flushPromises()
      expect(initPrintBtn.disabled).toBe(false)
    } finally {
      wrapperInit.unmount()
    }

    // 2. 重新生成期间（regenerating = true 且已有活跃 editor）：打印按钮必须禁用且 print() 立即返回不触发打印
    let resolveRegenImage!: (value: ManagedImagePayload) => void
    getManagedImageSpy.mockImplementationOnce(
      () => new Promise((resolve) => { resolveRegenImage = resolve }),
    )
    const basePaper = testPaper()
    const wrapperRegen = mount(PaperCanvasEditor, {
      props: { paper: basePaper, modelValue: null },
    })
    try {
      await flushPromises()
      const regenPrintBtn = wrapperRegen.get<HTMLButtonElement>('.toolbar-print').element
      expect(regenPrintBtn.disabled).toBe(false)

      const updatedPaper = testPaper()
      updatedPaper.items[0]!.snapshot.stem.html = '<p>更新题干<img data-resource-id="res-regen-guard"></p>'
      await wrapperRegen.setProps({ paper: updatedPaper })
      const regenPromise = (wrapperRegen.vm as unknown as { regenerate: () => Promise<void> }).regenerate()
      await flushPromises()

      expect(regenPrintBtn.disabled).toBe(true)
      await (wrapperRegen.vm as unknown as { print: () => Promise<void> }).print()
      expect(getImageCalls).toBe(0)
      expect(printPagesSpy).not.toHaveBeenCalled()

      resolveRegenImage({
        resourceId: 'res-regen-guard',
        mimeType: 'image/png',
        dataBase64: 'AA==',
        widthPx: 64,
        heightPx: 32,
      })
      await regenPromise
      await flushPromises()

      expect(regenPrintBtn.disabled).toBe(false)
      await (wrapperRegen.vm as unknown as { print: () => Promise<void> }).print()
      expect(getImageCalls).toBe(1)
      expect(printPagesSpy).toHaveBeenCalledOnce()
    } finally {
      wrapperRegen.unmount()
      getManagedImageSpy.mockRestore()
    }
  })

  it('keeps internal clipboard on plain-text paste and replays internal rich elements without second readText() TOCTOU', async () => {
    const originalClipboard = navigator.clipboard
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      const executePaste = canvasMock.lastCommand?.executePaste as ((payload?: { isPlainText?: boolean }) => void)
      const paste = canvasMock.lastOverride?.paste as ((evt?: unknown) => { preventDefault?: boolean } | undefined)

      window.localStorage.setItem(EDITOR_CLIPBOARD, JSON.stringify({
        text: '公式题干',
        elementList: [{ value: '内部富对象', bold: true }],
      }))

      const readTextMock = vi.fn().mockResolvedValue('公式题干')
      const readMock = vi.fn().mockResolvedValue([{
        types: ['text/plain', 'text/html'],
        getType: async (type: string) => new Blob([
          type === 'text/plain' ? '公式题干' : '<p>外部 HTML</p>',
        ], { type }),
      }])
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: { read: readMock, readText: readTextMock },
      })

      // 1. 纯文本粘贴不应清空 EDITOR_CLIPBOARD
      executePaste({ isPlainText: true })
      await flushPromises()
      expect(canvasMock.insertedElementLists.at(-1)).toEqual([{ value: '公式题干' }])
      expect(window.localStorage.getItem(EDITOR_CLIPBOARD)).not.toBeNull()

      // 2. 随后富文本粘贴直接基于同一次 read() 的 items 比对 text/plain，绝不二次调用 readText()
      readTextMock.mockClear()
      readTextMock.mockResolvedValue('已被覆盖的外部剪贴板')
      expect(paste()).toEqual({ preventDefault: true })
      await flushPromises()
      expect(readTextMock).not.toHaveBeenCalled()
      expect(canvasMock.insertedElementLists.at(-1)).toEqual([{ value: '内部富对象', bold: true }])
    } finally {
      Object.defineProperty(navigator, 'clipboard', {
        configurable: true,
        value: originalClipboard,
      })
      wrapper.unmount()
    }
  })

  it('clamps and sanitizes table rows (1..20) and columns (1..12) before inserting table (L4)', async () => {
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      await wrapper.get('summary[aria-label="插入"]').trigger('click')
      const inputs = wrapper.findAll('.insert-panel input[type="number"]')
      const rowInput = inputs[0]!
      const colInput = inputs[1]!
      const insertBtn = wrapper.get('.insert-panel .primary-action')

      // 1. 超过上限和下限：钳位为 20×1
      await rowInput.setValue('99')
      await colInput.setValue('0')
      await insertBtn.trigger('click')
      expect(canvasMock.insertedTables.at(-1)).toEqual([20, 1])
      expect((rowInput.element as HTMLInputElement).value).toBe('20')
      expect((colInput.element as HTMLInputElement).value).toBe('1')

      // 2. 负数与小数：截断并钳位为 1×12
      await rowInput.setValue('-4')
      await colInput.setValue('15.9')
      await insertBtn.trigger('click')
      expect(canvasMock.insertedTables.at(-1)).toEqual([1, 12])
      expect((rowInput.element as HTMLInputElement).value).toBe('1')
      expect((colInput.element as HTMLInputElement).value).toBe('12')

      // 3. 空值/非数字输入：回退默认 3×3 并同步回写
      await rowInput.setValue('')
      await colInput.setValue('')
      await insertBtn.trigger('click')
      expect(canvasMock.insertedTables.at(-1)).toEqual([3, 3])
      expect((rowInput.element as HTMLInputElement).value).toBe('3')
      expect((colInput.element as HTMLInputElement).value).toBe('3')
    } finally {
      wrapper.unmount()
    }
  })

  it('preserves user-selected column override under a multi-column template and flushes immediately via flushLayout', async () => {
    const source = testPaper()
    const twoColTemplate = {
      templateId: '019f7d00-0000-7000-8000-000000000011',
      templateName: '双栏模板',
      rowVersion: 1,
      page: {
        widthTwips: 23811,
        heightTwips: 16838,
        marginTopTwips: 720,
        marginRightTwips: 720,
        marginBottomTwips: 720,
        marginLeftTwips: 720,
        headerTwips: 560,
        footerTwips: 560,
        columnCount: 2,
        columnGapTwips: 425,
        columnSeparator: true,
        documentGridType: null,
        documentGridLinePitchTwips: null,
      },
      blocks: [{ kind: 'questions' as const, text: '', style: null }],
      fontTheme: { majorLatin: null, majorEastAsia: null, minorLatin: null, minorEastAsia: null },
      pageNumberFormat: null,
      styleProfile: null,
    }
    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: source, templatePreview: twoColTemplate, modelValue: null },
    })
    try {
      await flushPromises()
      // 初始由模板锁定为 2 栏
      expect(canvasMock.initialOptions.at(-1)?.column).toEqual({ count: 2, gap: 28, separator: true })

      // 用户在页面菜单中切换为三栏，再切回一栏
      await wrapper.get('summary[aria-label="页面"]').trigger('click')
      const buttons = wrapper.findAll('.page-panel button')
      const threeColBtn = buttons.find((b) => b.text() === '三栏')!
      const oneColBtn = buttons.find((b) => b.text() === '一栏')!

      await threeColBtn.trigger('click')
      expect(canvasMock.columnsCalls.at(-1)).toEqual({ count: 3, gap: 28, separator: true })
      const updatesAfterThree = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
      const threeColLayout = updatesAfterThree.at(-1)?.[0]
      expect(threeColLayout?.options.column).toEqual({ count: 3, gap: 28, separator: true })

      await oneColBtn.trigger('click')
      expect(canvasMock.columnsCalls.at(-1)).toBeNull()
      const updatesAfterOne = wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []
      const oneColLayout = updatesAfterOne.at(-1)?.[0]
      expect(oneColLayout?.options.column).toBeNull()

      // flushLayout() 同步最新快照而不必等待防抖
      const countBeforeFlush = (wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []).length
      ;(wrapper.vm as unknown as { flushLayout: () => void }).flushLayout()
      const countAfterFlush = (wrapper.emitted<PaperLayout[]>('update:modelValue') ?? []).length
      expect(countAfterFlush).toBe(countBeforeFlush + 1)

      // 用保存下来的「一栏」快照重新挂载同一双栏模板，必须保留用户的一栏选择而非被模板覆写回两栏
      wrapper.unmount()
      const remounted = mount(PaperCanvasEditor, {
        props: { paper: source, templatePreview: twoColTemplate, modelValue: oneColLayout! },
      })
      try {
        await flushPromises()
        expect(canvasMock.initialOptions.at(-1)?.column).toBeUndefined()
      } finally {
        remounted.unmount()
      }

      // B-15：修改试题返回画布触发同模板自动重排（sourceChanged = true, useStoredLayout = false）时，
      // 显式的一栏（column: null）与三栏（column: { count: 3 }）覆盖均与点击“重新生成”一致保留
      const modifiedPaper = testPaper()
      modifiedPaper.title = '改题后的测试试卷'
      const rebuiltOneCol = mount(PaperCanvasEditor, {
        props: { paper: modifiedPaper, templatePreview: twoColTemplate, modelValue: oneColLayout! },
      })
      try {
        await flushPromises()
        expect(canvasMock.initialOptions.at(-1)?.column).toBeUndefined()
        const updates = rebuiltOneCol.emitted<PaperLayout[]>('update:modelValue') ?? []
        expect(updates.at(-1)?.[0].options.column).toBeNull()
        expect(updates.at(-1)?.[0].sourceSignature).toBe(paperLayoutSourceSignature(modifiedPaper))
      } finally {
        rebuiltOneCol.unmount()
      }

      const rebuiltThreeCol = mount(PaperCanvasEditor, {
        props: { paper: modifiedPaper, templatePreview: twoColTemplate, modelValue: threeColLayout! },
      })
      try {
        await flushPromises()
        expect(canvasMock.initialOptions.at(-1)?.column).toEqual({ count: 3, gap: 28, separator: true })
        const updates = rebuiltThreeCol.emitted<PaperLayout[]>('update:modelValue') ?? []
        expect(updates.at(-1)?.[0].options.column).toEqual({ count: 3, gap: 28, separator: true })
      } finally {
        rebuiltThreeCol.unmount()
      }
    } finally {
      wrapper.unmount()
    }
  })

  it('rotates options.margins synchronously when switching paper direction so logical margins never shift by 90 degrees (R-02)', async () => {
    const asymmetricLandscapeTemplate = {
      templateId: '019f7d00-0000-7000-8000-000000000021',
      templateName: '非对称边距横向模板',
      rowVersion: 1,
      page: {
        widthTwips: 23811,
        heightTwips: 16838,
        marginTopTwips: 720,     // 48px
        marginRightTwips: 900,   // 60px
        marginBottomTwips: 1080, // 72px
        marginLeftTwips: 1260,   // 84px
        headerTwips: 560,
        footerTwips: 560,
        columnCount: 1,
        columnGapTwips: 425,
        columnSeparator: false,
        documentGridType: null,
        documentGridLinePitchTwips: null,
      },
      blocks: [{ kind: 'questions' as const, text: '', style: null }],
      fontTheme: { majorLatin: null, majorEastAsia: null, minorLatin: null, minorEastAsia: null },
      pageNumberFormat: null,
      styleProfile: null,
    }
    const logicalMargins = (options: Record<string, unknown>) => {
      const m = options.margins as [number, number, number, number]
      // 横向存 [left, top, right, bottom]，纵向存 [top, right, bottom, left]
      return options.paperDirection === 'horizontal'
        ? [m[1], m[2], m[3], m[0]]
        : [m[0], m[1], m[2], m[3]]
    }

    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), templatePreview: asymmetricLandscapeTemplate, modelValue: null },
    })
    try {
      await flushPromises()
      // 初始横向：[left=84, top=48, right=60, bottom=72]
      const initialOptions = canvasMock.lastCommand!.getOptions() as Record<string, unknown>
      expect(initialOptions.paperDirection).toBe('horizontal')
      expect(initialOptions.margins).toEqual([84, 48, 60, 72])
      expect(logicalMargins(initialOptions)).toEqual([48, 60, 72, 84])

      // 横向 -> 纵向：应同步旋转为 [top=48, right=60, bottom=72, left=84]
      await wrapper.get('summary[aria-label="页面"]').trigger('click')
      await wrapper.get('select[aria-label="纸张方向"]').setValue('portrait')
      await wrapper.get('.page-apply').trigger('click')

      expect(canvasMock.paperDirections.at(-1)).toBe('vertical')
      expect(canvasMock.paperMargins.at(-1)).toEqual([48, 60, 72, 84])
      const portraitOptions = canvasMock.lastCommand!.getOptions() as Record<string, unknown>
      expect(logicalMargins(portraitOptions)).toEqual([48, 60, 72, 84])

      // 保持纵向不变仅更换纸张大小：不重复旋转 margins
      const marginCallsBeforeResize = canvasMock.paperMargins.length
      await wrapper.get('select[aria-label="纸张大小"]').setValue('a4')
      await wrapper.get('.page-apply').trigger('click')
      expect(canvasMock.paperMargins).toHaveLength(marginCallsBeforeResize)
      expect(logicalMargins(canvasMock.lastCommand!.getOptions() as Record<string, unknown>)).toEqual([48, 60, 72, 84])

      // 纵向 -> 横向：应反向旋转回 [left=84, top=48, right=60, bottom=72]
      await wrapper.get('select[aria-label="纸张方向"]').setValue('landscape')
      await wrapper.get('.page-apply').trigger('click')

      expect(canvasMock.paperDirections.at(-1)).toBe('horizontal')
      expect(canvasMock.paperMargins.at(-1)).toEqual([84, 48, 60, 72])
      const backLandscapeOptions = canvasMock.lastCommand!.getOptions() as Record<string, unknown>
      expect(logicalMargins(backLandscapeOptions)).toEqual([48, 60, 72, 84])
    } finally {
      wrapper.unmount()
    }
  })

  it('transcodes WebP images to PNG on HTML paste and strips external http(s) or broken images with warning (R-03)', async () => {
    const originalImage = window.Image
    const drawImage = vi.fn()
    const getContextSpy = vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
      drawImage,
    } as unknown as CanvasRenderingContext2D)
    const toDataURLSpy = vi.spyOn(HTMLCanvasElement.prototype, 'toDataURL').mockReturnValue(
      'data:image/png;base64,CONVERTEDPNG==',
    )
    const warningSpy = vi.spyOn(ElMessage, 'warning').mockImplementation(() => ({ close: () => {} }) as never)

    class MockTranscodeImage {
      naturalWidth = 180
      naturalHeight = 90
      onload: (() => void) | null = null
      onerror: (() => void) | null = null
      set src(value: string) {
        if (value.includes('BROKEN')) {
          queueMicrotask(() => this.onerror?.())
        } else {
          queueMicrotask(() => this.onload?.())
        }
      }
    }
    vi.stubGlobal('Image', MockTranscodeImage)

    const wrapper = mount(PaperCanvasEditor, {
      props: { paper: testPaper(), modelValue: null },
    })
    try {
      await flushPromises()
      const paste = canvasMock.lastOverride?.paste as ((evt?: ClipboardEvent) => { preventDefault?: boolean } | undefined)

      // 1. 富文本 HTML 含 data:image/webp;base64：自动转码为 data:image/png;base64 后写入画布，不弹跳过提示
      const webpPasteEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/html' }],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p>题图说明<img src="data:image/webp;base64,UklGRh4=" width="120" height="60"></p>'
              : '题图说明'
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(webpPasteEvent)).toEqual({ preventDefault: true })
      await flushPromises()

      expect(canvasMock.insertedElementLists).toHaveLength(1)
      const insertedWebp = canvasMock.insertedElementLists[0] as Array<{ type?: string; value: string }>
      expect(insertedWebp.some((item) => item.value.includes('题图说明'))).toBe(true)
      const convertedImage = insertedWebp.find((item) => item.type === ElementType.IMAGE)
      expect(convertedImage?.value).toBe('data:image/png;base64,CONVERTEDPNG==')
      expect(drawImage).toHaveBeenCalledTimes(1)
      expect(warningSpy).not.toHaveBeenCalled()

      // 2. 富文本 HTML 同时含 https 外链图与损坏的 webp 图：均被安全剥离，正文正常保留并弹出汇总警告
      const mixedBlockedEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/html' }],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p>保留正文</p><img src="https://example.com/a.png" width="100" height="50"><img src="data:image/webp;base64,BROKEN" width="80" height="40">'
              : '保留正文'
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(mixedBlockedEvent)).toEqual({ preventDefault: true })
      await flushPromises()

      const insertedMixed = canvasMock.insertedElementLists.at(-1) as Array<{ type?: string; value: string }>
      expect(insertedMixed.map((item) => item.value).join('')).toContain('保留正文')
      expect(insertedMixed.some((item) => item.type === ElementType.IMAGE)).toBe(false)
      expect(warningSpy).toHaveBeenCalledWith(expect.stringContaining('已跳过 2 张'))

      // 3. 纯外链图片 HTML（同步路径）：不把外链写入画布并弹出跳过提示
      warningSpy.mockClear()
      const beforeCount = canvasMock.insertedElementLists.length
      const externalOnlyEvent = {
        clipboardData: {
          items: [{ kind: 'string', type: 'text/html' }],
          getData: (type: string) => (
            type === 'text/html'
              ? '<p><img src="https://example.com/only.png" width="100" height="50"></p>'
              : ''
          ),
        },
      } as unknown as ClipboardEvent
      expect(paste(externalOnlyEvent)).toEqual({ preventDefault: true })
      expect(canvasMock.insertedElementLists).toHaveLength(beforeCount)
      expect(warningSpy).toHaveBeenCalledWith(expect.stringContaining('已跳过 1 张'))
    } finally {
      wrapper.unmount()
      vi.stubGlobal('Image', originalImage)
      getContextSpy.mockRestore()
      toDataURLSpy.mockRestore()
      warningSpy.mockRestore()
    }
  })
})

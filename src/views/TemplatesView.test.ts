import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import TemplatesView from './TemplatesView.vue'
import type { WordTemplate } from '../types/domain'

const mocks = vi.hoisted(() => ({
  listTemplates: vi.fn(),
  restoreBuiltinTemplates: vi.fn(),
  pickDocxFile: vi.fn(),
  importTemplate: vi.fn(),
  setDefaultTemplate: vi.fn(),
  renameTemplate: vi.fn(),
  deleteTemplate: vi.fn(),
  success: vi.fn(),
  info: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
}))

vi.mock('vue-router', () => ({
  onBeforeRouteLeave: vi.fn(),
}))

vi.mock('../services/backend', () => ({
  isDesktopRuntime: () => true,
  backend: {
    listTemplates: mocks.listTemplates,
    restoreBuiltinTemplates: mocks.restoreBuiltinTemplates,
    pickDocxFile: mocks.pickDocxFile,
    importTemplate: mocks.importTemplate,
    setDefaultTemplate: mocks.setDefaultTemplate,
    renameTemplate: mocks.renameTemplate,
    deleteTemplate: mocks.deleteTemplate,
  },
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    info: mocks.info,
    warning: mocks.warning,
    error: mocks.error,
  },
}))

function examTemplate(): WordTemplate {
  return {
    id: 'tpl-exam',
    name: '标准考试试卷',
    fileName: '标准考试试卷.docx',
    fileSha256Hex: 'a'.repeat(64),
    fileByteSize: 4620,
    analysisStatus: 'ready',
    analysisSchemaVersion: 1,
    parserVersion: 'w1-opc-2',
    rowVersion: 1,
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
    lastVerifiedAt: 1700000000000,
    isDefault: true,
    fileAvailable: true,
    regionConfigured: true,
    packageKind: 'document',
    anchors: [{
      name: 'ZT_QUESTIONS',
      kind: 'paragraph_marker',
      partName: 'word/document.xml',
      replacementSpan: { start: 100, end: 150 },
      containerSpan: { start: 90, end: 160 },
      paragraphIndex: 4,
    }],
    diagnostics: [],
    builtinKey: 'standard_exam',
    layoutSummary: {
      paperLabel: 'B4(8K)',
      orientation: 'landscape',
      columnCount: 2,
      hasSideSeal: true,
    },
  }
}

function quizTemplate(): WordTemplate {
  return {
    id: 'tpl-quiz',
    name: '课堂小测卷',
    fileName: '课堂小测卷.docx',
    fileSha256Hex: 'b'.repeat(64),
    fileByteSize: 3180,
    analysisStatus: 'ready',
    analysisSchemaVersion: 1,
    parserVersion: 'w1-opc-2',
    rowVersion: 1,
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
    lastVerifiedAt: 1700000000000,
    isDefault: false,
    fileAvailable: true,
    regionConfigured: true,
    packageKind: 'document',
    anchors: [{
      name: 'ZT_QUESTIONS',
      kind: 'paragraph_marker',
      partName: 'word/document.xml',
      replacementSpan: { start: 80, end: 130 },
      containerSpan: { start: 70, end: 140 },
      paragraphIndex: 2,
    }],
    diagnostics: [],
    builtinKey: 'classroom_quiz',
    layoutSummary: {
      paperLabel: 'A4',
      orientation: 'portrait',
      columnCount: 1,
      hasSideSeal: false,
    },
  }
}

function mountView() {
  return mount(TemplatesView, {
    global: {
      directives: { loading: () => undefined },
      stubs: {
        PageHeader: { props: ['title'], template: '<header><h1>{{ title }}</h1><slot /></header>' },
        TemplateRegionConfigDialog: true,
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading" :data-loading="loading ? \'true\' : \'false\'"><slot /></button>',
        },
        ElTag: { template: '<span class="el-tag-stub"><slot /></span>' },
        ElDropdown: { template: '<div><slot /><slot name="dropdown" /></div>' },
        ElDropdownMenu: { template: '<div><slot /></div>' },
        ElDropdownItem: { template: '<button><slot /></button>' },
        ElAlert: true,
        ElEmpty: true,
        ElProgress: true,
        ElIcon: true,
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
})

describe('TemplatesView 内置模板展示、恢复与详情交互', () => {
  it('区分渲染 B4 横向双栏带密封线与 A4 竖向单栏迷你预览，并支持进入详情复制哈希', async () => {
    const exam = examTemplate()
    const quiz = quizTemplate()
    mocks.listTemplates.mockResolvedValue([exam, quiz])
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    const wrapper = mountView()
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('标准考试试卷')
      expect(wrapper.text()).toContain('B4(8K) · 横向 · 2 栏 · 密封线')
      expect(wrapper.text()).toContain('课堂小测卷')
      expect(wrapper.text()).toContain('A4 · 竖向 · 单栏')
      expect(wrapper.findAll('.mini-page--landscape')).toHaveLength(1)
      expect(wrapper.findAll('.mini-seal')).toHaveLength(1)
      expect(wrapper.findAll('.mini-columns')).toHaveLength(1)
      expect(wrapper.findAll('.mini-single')).toHaveLength(1)

      // 进入第一个模板详情并验证中文化类型与复制 SHA-256
      await wrapper.find('.template-preview').trigger('click')
      await flushPromises()
      expect(wrapper.text()).toContain('Word 文档（.docx）')
      expect(wrapper.text()).toContain('系统预置模板')
      const copyBtn = wrapper.findAll('button').find((button) => button.text().includes('复制'))
      expect(copyBtn).toBeDefined()
      await copyBtn!.trigger('click')
      await flushPromises()
      expect(writeText).toHaveBeenCalledWith(exam.fileSha256Hex)
    } finally {
      wrapper.unmount()
    }
  })

  it('缺失内置模板时显示缺口数量并在点击“恢复默认模板”后补齐列表', async () => {
    const exam = examTemplate()
    const quiz = quizTemplate()
    mocks.listTemplates.mockResolvedValue([exam])
    mocks.restoreBuiltinTemplates.mockResolvedValue({
      addedCount: 1,
      templates: [exam, quiz],
    })

    const wrapper = mountView()
    try {
      await flushPromises()
      const restoreBtn = wrapper.findAll('button').find((button) => button.text().includes('恢复默认模板（缺 1）'))
      expect(restoreBtn).toBeDefined()
      await restoreBtn!.trigger('click')
      await flushPromises()

      expect(mocks.restoreBuiltinTemplates).toHaveBeenCalledTimes(1)
      expect(mocks.success).toHaveBeenCalledWith('已恢复 1 套缺失的默认模板。')
      expect(wrapper.text()).toContain('课堂小测卷')
      expect(wrapper.text()).not.toContain('缺 1')
    } finally {
      wrapper.unmount()
    }
  })

  it('guards setDefault against pickingImport/unmount and isolates import button loading state (R-19)', async () => {
    const exam = examTemplate()
    const quiz = quizTemplate()
    mocks.listTemplates.mockResolvedValue([exam, quiz])

    // 1. 选文件弹窗挂起期间，setDefault 被互斥拦截，且导入按钮不会误转圈
    let resolvePick!: (path: string | null) => void
    mocks.pickDocxFile.mockImplementationOnce(() => new Promise((resolve) => { resolvePick = resolve }))
    const wrapper = mountView()
    try {
      await flushPromises()
      const importBtn = wrapper.findAll('button').find((button) => button.text().includes('导入 .docx'))!
      expect(importBtn.attributes('data-loading')).toBe('false')
      await importBtn.trigger('click')
      await flushPromises()

      const setDefaultBtns = wrapper.findAll('button').filter((button) => button.text().includes('设为默认模板'))
      await setDefaultBtns[1]!.trigger('click')
      await flushPromises()
      expect(mocks.setDefaultTemplate).not.toHaveBeenCalled()

      resolvePick(null)
      await flushPromises()

      // 2. 设默认请求进行中，导入按钮的 loading 仍为 false；请求完成前卸载组件则不弹窗也不刷新列表
      let resolveSetDefault!: () => void
      mocks.setDefaultTemplate.mockImplementationOnce(() => new Promise<void>((resolve) => {
        resolveSetDefault = resolve
      }))
      const listCallsBefore = mocks.listTemplates.mock.calls.length
      await setDefaultBtns[1]!.trigger('click')
      await flushPromises()

      expect(mocks.setDefaultTemplate).toHaveBeenCalledWith(quiz.id, quiz.rowVersion)
      expect(importBtn.attributes('data-loading')).toBe('false')

      wrapper.unmount()
      resolveSetDefault()
      await flushPromises()
      expect(mocks.listTemplates).toHaveBeenCalledTimes(listCallsBefore)
      expect(mocks.success).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
    }
  })
})

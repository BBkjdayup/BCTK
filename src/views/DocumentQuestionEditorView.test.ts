import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ElMessage } from 'element-plus'
import DocumentQuestionEditorView from './DocumentQuestionEditorView.vue'
import { canCloseApplication } from '../services/closeProtection'
import { systemDocumentEntryTemplate } from '../utils/documentEntryTemplates'
import { plainTextRichContent } from '../utils/richContent'

const mocks = vi.hoisted(() => ({
  leave: undefined as undefined | (() => Promise<boolean>),
  save: vi.fn(), confirm: vi.fn(),
  listEntryTemplates: vi.fn().mockResolvedValue([]),
  getWordImportDraft: vi.fn().mockResolvedValue(null),
  saveWordImportDraft: vi.fn().mockResolvedValue({ autosavedAt: 1 }),
  deleteWordImportDraft: vi.fn().mockResolvedValue(undefined),
}))
const app = reactive({ subjects: [], questionTypes: [], pendingDraftCount: 0 })
vi.mock('../stores/app', () => ({ useAppStore: () => app }))
vi.mock('../stores/questionBank', () => ({ useQuestionBankStore: () => ({ filters: {} }) }))
vi.mock('vue-router', () => ({
  useRouter: () => ({ push: vi.fn() }),
  onBeforeRouteLeave: (guard: () => Promise<boolean>) => { mocks.leave = guard },
}))
vi.mock('../services/backend', () => ({ backend: {
  listDocumentEntryTemplates: mocks.listEntryTemplates,
  getDocumentQuestionDraft: vi.fn().mockResolvedValue(null),
  saveDocumentQuestionDraft: mocks.save,
  getWordImportDraft: mocks.getWordImportDraft,
  saveWordImportDraft: mocks.saveWordImportDraft,
  deleteWordImportDraft: mocks.deleteWordImportDraft,
} }))
vi.mock('element-plus', async original => ({
  ...await original<typeof import('element-plus')>(),
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
  ElMessageBox: { confirm: mocks.confirm },
}))
const Editor = defineComponent({ props: ['modelValue'], emits: ['update:modelValue'], template: '<div />' })
function mountView() {
  return mount(DocumentQuestionEditorView, { global: { stubs: {
    RichTextEditor: Editor, DocumentEntryTemplateDialog: true,
    ElButton: { template: '<button><slot /></button>' }, ElIcon: true,
    ElSelect: true, ElOption: true, ElTooltip: { template: '<div><slot /></div>' },
    ElInput: true, ElInputNumber: true,
  } } })
}
beforeEach(() => {
  vi.resetAllMocks()
  mocks.confirm.mockResolvedValue(undefined)
  mocks.save.mockResolvedValue({ autosavedAt: 1 })
  mocks.listEntryTemplates.mockResolvedValue([])
  mocks.getWordImportDraft.mockResolvedValue(null)
  mocks.saveWordImportDraft.mockResolvedValue({ autosavedAt: 1 })
  mocks.deleteWordImportDraft.mockResolvedValue(undefined)
  app.pendingDraftCount = 0
})
afterEach(() => vi.useRealTimers())

it('keeps navigation and native close pending until edits made during autosave are stored', async () => {
  vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
  let first!: (value: unknown) => void, second!: (value: unknown) => void
  mocks.save.mockImplementationOnce(() => new Promise(resolve => { first = resolve }))
    .mockImplementationOnce(() => new Promise(resolve => { second = resolve }))
  const wrapper = mountView()
  try {
    await flushPromises()
    const editor = wrapper.getComponent(Editor)
    editor.vm.$emit('update:modelValue', plainTextRichContent('A'))
    await vi.advanceTimersByTimeAsync(60_000)
    editor.vm.$emit('update:modelValue', plainTextRichContent('B'))
    let navigated = false, closed = false
    const leaving = mocks.leave!().then(ok => { navigated = ok })
    const closing = canCloseApplication().then(ok => { closed = ok })
    await flushPromises()
    expect(navigated || closed).toBe(false)
    first({ autosavedAt: 1 })
    await flushPromises()
    expect(mocks.save).toHaveBeenCalledTimes(2)
    expect(mocks.save.mock.calls[1]![0].source.plainText).toBe('B')
    expect(navigated || closed).toBe(false)
    second({ autosavedAt: 2 })
    await Promise.all([leaving, closing])
    expect(navigated && closed).toBe(true)
    expect(app.pendingDraftCount).toBe(1)
    await vi.advanceTimersByTimeAsync(60_000)
    expect(mocks.save).toHaveBeenCalledTimes(2)
  } finally { wrapper.unmount() }
})

it('retains unsaved input and blocks leaving after persistence fails', async () => {
  const wrapper = mountView()
  try {
    await flushPromises()
    wrapper.getComponent(Editor).vm.$emit('update:modelValue', plainTextRichContent('未保存'))
    mocks.save.mockRejectedValueOnce(new Error('disk full'))
    expect(await mocks.leave!()).toBe(false)
    const event = new Event('beforeunload', { cancelable: true })
    window.dispatchEvent(event)
    expect(event.defaultPrevented).toBe(true)
    expect(await mocks.leave!()).toBe(true)
    expect(mocks.save.mock.calls[1]![0].source.plainText).toBe('未保存')
  } finally { wrapper.unmount() }
})

it('expands the inline search input in the toolbar, clears keyword when toggling closed, supports Ctrl+F, and places FormulaCompatibilityNotice below header', async () => {
  const wrapper = mountView()
  try {
    await flushPromises()
    // FormulaCompatibilityNotice 位于顶栏之后、工作区之前，避免顶栏下移
    const children = Array.from(wrapper.get('.document-entry-page').element.children)
    const headerIndex = children.findIndex((el) => el.classList.contains('entry-page-header'))
    const workspaceIndex = children.findIndex((el) => el.classList.contains('entry-workspace-shell'))
    expect(headerIndex).toBe(0)
    expect(workspaceIndex).toBeGreaterThan(headerIndex)
    const noticeComponent = wrapper.findComponent({ name: 'FormulaCompatibilityNotice' })
    expect(noticeComponent.exists()).toBe(true)

    // 工具栏拆分为可滚动左侧区与固定右侧模板选择区
    expect(wrapper.find('.entry-toolbar > .entry-toolbar__scroll .search-tool').exists()).toBe(true)
    expect(wrapper.find('.entry-toolbar > .toolbar-template-group').exists()).toBe(true)

    const toggleButton = wrapper.get('button[aria-label="查找"]')
    expect(toggleButton.attributes('aria-expanded')).toBe('false')
    expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)

    // Ctrl+F 唤起查找框并阻止默认浏览器查找
    const ctrlF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, cancelable: true })
    window.dispatchEvent(ctrlF)
    await flushPromises()
    expect(ctrlF.defaultPrevented).toBe(true)
    expect(toggleButton.attributes('aria-expanded')).toBe('true')

    const input = wrapper.get('input[aria-label="查找文档内容"]')
    await input.setValue('三角函数')
    expect((input.element as HTMLInputElement).value).toBe('三角函数')

    // 再次点击查找按钮收起时清空关键词
    await toggleButton.trigger('click')
    expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)
    expect(toggleButton.attributes('aria-expanded')).toBe('false')

    await toggleButton.trigger('click')
    expect((wrapper.get('input[aria-label="查找文档内容"]').element as HTMLInputElement).value).toBe('')

    await wrapper.get('input[aria-label="查找文档内容"]').trigger('keyup', { key: 'Escape' })
    expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)
    expect(toggleButton.attributes('aria-expanded')).toBe('false')
  } finally { wrapper.unmount() }
})

it('blocks global window keydown shortcuts while modal dialogs or overlays are open, and ignores Ctrl+Shift+F and IME composition', async () => {
  const wrapper = mountView()
  try {
    await flushPromises()
    wrapper.getComponent(Editor).vm.$emit('update:modelValue', plainTextRichContent('题型：单选题\n题目：测试题\nA. 1\nB. 2\n答案：A'))
    await flushPromises()
    mocks.save.mockClear()
    mocks.confirm.mockClear()

    // 1. Ctrl+Shift+F 与 IME 组字态不触发页面内查找
    const ctrlShiftF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, shiftKey: true, cancelable: true })
    window.dispatchEvent(ctrlShiftF)
    const composingCtrlF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, isComposing: true, cancelable: true })
    window.dispatchEvent(composingCtrlF)
    await flushPromises()
    expect(ctrlShiftF.defaultPrevented).toBe(false)
    expect(composingCtrlF.defaultPrevented).toBe(false)
    expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)

    // 2. 打开模板设置弹窗后，Ctrl+F / Ctrl+Shift+F / Ctrl+S / Ctrl+Enter 均不穿透
    await wrapper.get('button[aria-label="设置录题模板"]').trigger('click')
    await flushPromises()

    const dialogCtrlF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, cancelable: true })
    const dialogCtrlShiftF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, shiftKey: true, cancelable: true })
    const dialogCtrlS = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true })
    const dialogCtrlEnter = new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, cancelable: true })
    window.dispatchEvent(dialogCtrlF)
    window.dispatchEvent(dialogCtrlShiftF)
    window.dispatchEvent(dialogCtrlS)
    window.dispatchEvent(dialogCtrlEnter)
    await flushPromises()

    expect(dialogCtrlF.defaultPrevented).toBe(false)
    expect(dialogCtrlShiftF.defaultPrevented).toBe(false)
    expect(dialogCtrlS.defaultPrevented).toBe(false)
    expect(dialogCtrlEnter.defaultPrevented).toBe(false)
    expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)
    expect(mocks.save).not.toHaveBeenCalled()
    expect(mocks.confirm).not.toHaveBeenCalled()

    // 关闭模板设置弹窗（通过 stub 触发 update:modelValue）
    wrapper.findComponent({ name: 'DocumentEntryTemplateDialog' }).vm.$emit('update:modelValue', false)
    await flushPromises()

    // 3. 存在可见模态遮罩 .el-overlay / .el-message-box 时同样阻断穿透；隐藏后恢复
    const overlay = document.createElement('div')
    overlay.className = 'el-overlay'
    const dialog = document.createElement('div')
    dialog.className = 'el-dialog'
    const dialogInput = document.createElement('input')
    dialog.appendChild(dialogInput)
    overlay.appendChild(dialog)
    document.body.appendChild(overlay)
    try {
      const overlayCtrlF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, cancelable: true, bubbles: true })
      const overlayCtrlEnter = new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, cancelable: true, bubbles: true })
      dialogInput.dispatchEvent(overlayCtrlF)
      window.dispatchEvent(overlayCtrlEnter)
      await flushPromises()
      expect(overlayCtrlF.defaultPrevented).toBe(false)
      expect(overlayCtrlEnter.defaultPrevented).toBe(false)
      expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(false)
      expect(mocks.confirm).not.toHaveBeenCalled()

      // 隐藏 .el-overlay 后不应误拦截正常快捷键
      overlay.style.display = 'none'
      const restoredCtrlF = new KeyboardEvent('keydown', { key: 'f', ctrlKey: true, cancelable: true })
      window.dispatchEvent(restoredCtrlF)
      await flushPromises()
      expect(restoredCtrlF.defaultPrevented).toBe(true)
      expect(wrapper.find('input[aria-label="查找文档内容"]').exists()).toBe(true)

      // 4. 在非编辑器 <input>/<textarea> 或可见 .el-popper 下拉框中按 Ctrl+Enter 不误触发识别
      const searchInput = wrapper.get('input[aria-label="查找文档内容"]').element
      const inputCtrlEnter = new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, cancelable: true, bubbles: true })
      searchInput.dispatchEvent(inputCtrlEnter)
      await flushPromises()
      expect(inputCtrlEnter.defaultPrevented).toBe(false)

      const popper = document.createElement('div')
      popper.className = 'el-popper'
      document.body.appendChild(popper)
      try {
        const popperCtrlEnter = new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, cancelable: true })
        window.dispatchEvent(popperCtrlEnter)
        await flushPromises()
        expect(popperCtrlEnter.defaultPrevented).toBe(false)
      } finally {
        popper.remove()
      }

      // 5. 独立可见的 .el-drawer（如 :modal="false" 抽屉）同样拦截快捷键
      const drawer = document.createElement('div')
      drawer.className = 'el-drawer'
      document.body.appendChild(drawer)
      try {
        const drawerCtrlS = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, cancelable: true })
        window.dispatchEvent(drawerCtrlS)
        await flushPromises()
        expect(drawerCtrlS.defaultPrevented).toBe(false)
        expect(mocks.save).not.toHaveBeenCalled()
      } finally {
        drawer.remove()
      }
    } finally {
      overlay.remove()
    }
  } finally { wrapper.unmount() }
})

it('compensates stale WordImportDraft and pendingDraftCount when source mutates during saveWordImportDraft (P2-6)', async () => {
  const wrapper = mountView()
  try {
    await flushPromises()
    const editor = wrapper.getComponent(Editor)
    const docText = '题型：单选题\n题目：测试题\nA. 1\nB. 2\n答案：A'
    editor.vm.$emit('update:modelValue', plainTextRichContent(docText))
    await flushPromises()

    let resolveSaveReview!: () => void
    mocks.saveWordImportDraft.mockImplementationOnce(() => new Promise((resolve) => {
      resolveSaveReview = () => resolve({ autosavedAt: 2 })
    }))

    const state = (wrapper.vm as unknown as {
      $: { setupState: { beginRecognition: () => Promise<void> } }
    }).$.setupState
    const task = state.beginRecognition()
    await flushPromises()
    expect(mocks.saveWordImportDraft).toHaveBeenCalledTimes(1)

    // 在 saveWordImportDraft 挂起期间修改原文档
    editor.vm.$emit('update:modelValue', plainTextRichContent(`${docText}\n补充说明`))
    resolveSaveReview()
    await task
    await flushPromises()

    expect(mocks.deleteWordImportDraft).toHaveBeenCalledTimes(1)
    // 原文档草稿计数为 1（saveWordImportDraft +1 后被补偿 -1）
    expect(app.pendingDraftCount).toBe(1)
    expect(ElMessage.warning).toHaveBeenCalledWith('原文档已修改并保留草稿，请重新识别最新内容。')
  } finally { wrapper.unmount() }
})

it('ignores selectEntryTemplate confirmation or cancel after component unmount (P2-6)', async () => {
  const baseTemplate = systemDocumentEntryTemplate()
  const customTemplate = {
    ...baseTemplate,
    id: 'tpl-custom',
    name: '自定义模板',
    isBuiltIn: false,
    isDefault: false,
    config: {
      ...baseTemplate.config,
      questionMarker: '【题】',
      typeMarker: '【型】',
      answerMarker: '【答】',
      explanationMarker: '【析】',
    },
  }
  mocks.listEntryTemplates.mockResolvedValueOnce([baseTemplate, customTemplate])

  const wrapper = mountView()
  await flushPromises()
  wrapper.getComponent(Editor).vm.$emit('update:modelValue', plainTextRichContent('题型：单选题\n题目：测试题\n答案：A'))
  await flushPromises()

  let resolveConfirm!: () => void
  mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))
  const state = (wrapper.vm as unknown as {
    $: { setupState: { activeEntryTemplate: { id: string }; selectEntryTemplate: (id: string) => Promise<void> } }
  }).$.setupState

  const beforeId = state.activeEntryTemplate.id
  const switching = state.selectEntryTemplate('tpl-custom')
  await flushPromises()
  expect(mocks.confirm).toHaveBeenCalledTimes(1)
  wrapper.unmount()

  resolveConfirm()
  await switching
  await flushPromises()
  expect(state.activeEntryTemplate.id).toBe(beforeId)
  expect(ElMessage.success).not.toHaveBeenCalled()
  expect(ElMessage.info).not.toHaveBeenCalled()

  // 同样验证 cancel 路径在卸载后不切模板且不弹提示
  mocks.listEntryTemplates.mockResolvedValueOnce([baseTemplate, customTemplate])
  const wrapper2 = mountView()
  await flushPromises()
  wrapper2.getComponent(Editor).vm.$emit('update:modelValue', plainTextRichContent('题型：单选题\n题目：测试题\n答案：A'))
  await flushPromises()

  let rejectConfirm!: (reason?: unknown) => void
  mocks.confirm.mockImplementationOnce(() => new Promise<void>((_, reject) => { rejectConfirm = reject }))
  const state2 = (wrapper2.vm as unknown as {
    $: { setupState: { activeEntryTemplate: { id: string }; selectEntryTemplate: (id: string) => Promise<void> } }
  }).$.setupState
  const beforeId2 = state2.activeEntryTemplate.id
  const switching2 = state2.selectEntryTemplate('tpl-custom')
  await flushPromises()
  wrapper2.unmount()

  rejectConfirm('cancel')
  await switching2
  await flushPromises()
  expect(state2.activeEntryTemplate.id).toBe(beforeId2)
  expect(ElMessage.info).not.toHaveBeenCalled()
})

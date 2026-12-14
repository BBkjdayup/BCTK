import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import DocumentEntryTemplateDialog from './DocumentEntryTemplateDialog.vue'
import { DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG } from '../utils/documentEntryTemplates'
import type { DocumentEntryTemplate } from '../types/domain'

const mocks = vi.hoisted(() => ({
  saveTemplate: vi.fn(),
  setDefaultTemplate: vi.fn(),
  deleteTemplate: vi.fn(),
  confirm: vi.fn().mockResolvedValue(undefined),
  success: vi.fn(),
  error: vi.fn(),
  info: vi.fn(),
}))

vi.mock('../services/backend', () => ({
  backend: {
    saveDocumentEntryTemplate: mocks.saveTemplate,
    setDefaultDocumentEntryTemplate: mocks.setDefaultTemplate,
    deleteDocumentEntryTemplate: mocks.deleteTemplate,
  },
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
    info: mocks.info,
  },
  ElMessageBox: { confirm: mocks.confirm },
}))

const ElDialogStub = {
  name: 'ElDialog',
  props: ['modelValue', 'closeOnClickModal', 'closeOnPressEscape', 'showClose'],
  emits: ['update:modelValue'],
  template: '<div class="el-dialog-stub"><slot /><slot name="footer" /></div>',
}

const ElButtonStub = {
  name: 'ElButton',
  props: ['disabled', 'loading'],
  template: '<button :disabled="disabled || loading" :data-loading="loading ? \'true\' : \'false\'"><slot /></button>',
}

function sampleTemplates(): DocumentEntryTemplate[] {
  return [
    {
      id: 'builtin-1',
      name: '系统标准模板',
      isBuiltIn: true,
      isDefault: true,
      config: { ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG },
      createdAt: 1,
      updatedAt: 1,
    },
    {
      id: 'custom-1',
      name: '自定义模板一',
      isBuiltIn: false,
      isDefault: false,
      config: { ...DEFAULT_DOCUMENT_ENTRY_TEMPLATE_CONFIG },
      createdAt: 2,
      updatedAt: 2,
    },
  ]
}

function mountDialog(templates = sampleTemplates()) {
  return mount(DocumentEntryTemplateDialog, {
    props: {
      modelValue: false,
      templates,
      activeTemplateId: 'custom-1',
    },
    global: {
      stubs: {
        ElDialog: ElDialogStub,
        ElButton: ElButtonStub,
        ElAlert: { template: '<div><slot /></div>' },
        ElInput: { props: ['modelValue'], template: '<input :value="modelValue" />' },
        ElSelect: { template: '<div><slot /></div>' },
        ElOption: true,
        ElSwitch: true,
        ElCheckbox: true,
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.confirm.mockResolvedValue(undefined)
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('DocumentEntryTemplateDialog 异步操作互斥锁回归测试 (M7)', () => {
  it('设为默认挂起期间锁定弹窗关闭、列表切换与所有操作按钮，且显示 loading', async () => {
    let resolveDefault!: (value: DocumentEntryTemplate) => void
    mocks.setDefaultTemplate.mockImplementationOnce(() => new Promise((resolve) => {
      resolveDefault = resolve
    }))

    const templates = sampleTemplates()
    const wrapper = mountDialog(templates)
    try {
      await wrapper.setProps({ modelValue: true })
      await flushPromises()

      const setDefaultBtn = wrapper.findAll('button').find((btn) => btn.text().includes('设为默认'))!
      await setDefaultBtn.trigger('click')
      await flushPromises()

      const dialog = wrapper.getComponent(ElDialogStub)
      expect(dialog.props('closeOnClickModal')).toBe(false)
      expect(dialog.props('closeOnPressEscape')).toBe(false)
      expect(dialog.props('showClose')).toBe(false)
      expect(setDefaultBtn.attributes('data-loading')).toBe('true')
      expect(wrapper.findAll('button').every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)

      // 期间尝试切换模板或关闭弹窗均被拦截
      const builtinItem = wrapper.findAll('.template-list__item')[0]!
      await builtinItem.trigger('click')
      dialog.vm.$emit('update:modelValue', false)
      await flushPromises()
      expect(wrapper.emitted('update:modelValue')).toBeUndefined()
      expect(wrapper.findAll('.template-list__item')[1]!.classes()).toContain('active')

      resolveDefault({ ...templates[1]!, isDefault: true })
      await flushPromises()

      expect(dialog.props('closeOnClickModal')).toBe(true)
      expect(wrapper.emitted('defaulted')).toHaveLength(1)
    } finally {
      wrapper.unmount()
    }
  })

  it('删除自定义模板期间锁定所有按钮，并在删除成功后正确回退选中系统模板', async () => {
    let resolveDelete!: () => void
    mocks.deleteTemplate.mockImplementationOnce(() => new Promise<void>((resolve) => {
      resolveDelete = resolve
    }))

    const wrapper = mountDialog()
    try {
      await wrapper.setProps({ modelValue: true })
      await flushPromises()

      const deleteBtn = wrapper.findAll('button').find((btn) => btn.text().trim() === '删除')!
      await deleteBtn.trigger('click')
      await flushPromises()

      const dialog = wrapper.getComponent(ElDialogStub)
      expect(dialog.props('showClose')).toBe(false)
      expect(wrapper.findAll('button').every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)

      resolveDelete()
      await flushPromises()

      expect(wrapper.emitted('deleted')).toEqual([['custom-1']])
      // 删除后仍能内部回退选中系统模板（不被 busy 锁拦截）
      expect(wrapper.findAll('.template-list__item')[0]!.classes()).toContain('active')
      expect(dialog.props('showClose')).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })
})

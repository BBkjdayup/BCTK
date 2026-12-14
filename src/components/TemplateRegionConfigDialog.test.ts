import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import TemplateRegionConfigDialog from './TemplateRegionConfigDialog.vue'
import type { TemplateConfigurationPreview, WordTemplate } from '../types/domain'

const mocks = vi.hoisted(() => ({
  getTemplateConfigurationPreview: vi.fn(),
  configureTemplateRegions: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
}))

vi.mock('../services/backend', () => ({
  backend: {
    getTemplateConfigurationPreview: mocks.getTemplateConfigurationPreview,
    configureTemplateRegions: mocks.configureTemplateRegions,
  },
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
  },
}))

function sampleTemplate(): WordTemplate {
  return {
    id: 'tpl-header-only',
    name: '单段卷头模板',
    fileName: '单段卷头模板.docx',
    fileSha256Hex: 'c'.repeat(64),
    fileByteSize: 2048,
    analysisStatus: 'ready',
    analysisSchemaVersion: 1,
    parserVersion: 'w1-opc-2',
    rowVersion: 2,
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
    lastVerifiedAt: 1700000000000,
    isDefault: false,
    fileAvailable: true,
    regionConfigured: true,
    packageKind: 'document',
    anchors: [],
    diagnostics: [],
  }
}

function mountDialog(modelValue = true) {
  return mount(TemplateRegionConfigDialog, {
    props: {
      modelValue,
      template: sampleTemplate(),
    },
    global: {
      directives: { loading: () => undefined },
      stubs: {
        ElDialog: {
          props: ['modelValue', 'title'],
          emits: ['update:modelValue'],
          template: '<div v-if="modelValue" class="el-dialog-stub"><slot /><div class="dialog-footer"><slot name="footer" /></div></div>',
        },
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
        ElSwitch: {
          props: ['modelValue'],
          emits: ['update:modelValue'],
          template: '<input type="checkbox" class="configure-title-switch" :checked="modelValue" @change="$emit(\'update:modelValue\', $event.target.checked)" />',
        },
        ElRadioGroup: {
          props: ['modelValue'],
          emits: ['update:modelValue'],
          template: '<div class="radio-group-stub" :data-value="modelValue"><slot /></div>',
        },
        ElRadio: {
          props: ['value'],
          template: '<button type="button" class="radio-stub" :data-radio-value="value" @click="$parent.$emit(\'update:modelValue\', value)"><slot /></button>',
        },
        ElSelect: {
          props: ['modelValue'],
          emits: ['update:modelValue'],
          template: '<select class="select-stub" :value="modelValue ?? \'\'" @change="$emit(\'update:modelValue\', $event.target.value === \'\' ? null : Number($event.target.value))"><slot /></select>',
        },
        ElOption: {
          props: ['label', 'value'],
          template: '<option :value="value">{{ label }}</option>',
        },
        ElAlert: { template: '<div class="alert-stub"><slot /></div>' },
        ElTag: { template: '<span><slot /></span>' },
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
})

describe('TemplateRegionConfigDialog 单段异模式冲突与预填保护 (B-02)', () => {
  it('单段卷头模板保持 configureTitle 为 false，手动开启时拦截异模式同段冲突并禁用保存', async () => {
    const preview: TemplateConfigurationPreview = {
      templateId: 'tpl-header-only',
      templateName: '单段卷头模板',
      rowVersion: 2,
      hasQuestionsAnchor: true,
      hasTitleAnchor: false,
      paragraphs: [
        { index: 0, text: '实验中学高一数学周测卷头' },
      ],
    }
    mocks.getTemplateConfigurationPreview.mockResolvedValueOnce(preview)
    mocks.configureTemplateRegions.mockResolvedValueOnce(sampleTemplate())

    const wrapper = mountDialog(false)
    try {
      await wrapper.setProps({ modelValue: true })
      await flushPromises()

      const saveButton = () => wrapper.findAll('.dialog-footer button').find((btn) => btn.text().includes('生成样卷模板'))!
      // 默认 configureTitle = false，不会静默覆盖唯一卷头段，允许直接按 after_paragraph 保存题目区域
      expect((wrapper.get('.configure-title-switch').element as HTMLInputElement).checked).toBe(false)
      expect(wrapper.find('.placement-error').exists()).toBe(false)
      expect(saveButton().attributes('disabled')).toBeUndefined()

      // 手动勾选同时配置标题位置：questionsMode='after_paragraph' 与 titleMode='replace_paragraph' 均指向第 0 段，立即判定冲突
      await wrapper.get('.configure-title-switch').setValue(true)
      await flushPromises()
      expect(wrapper.find('.placement-error').exists()).toBe(true)
      expect(saveButton().attributes('disabled')).toBeDefined()

      // 反向组合（questionsMode='replace_paragraph' + titleMode='after_paragraph' 同为第 0 段）同样判定冲突
      const radios = wrapper.findAll('.radio-stub')
      await radios.find((btn) => btn.attributes('data-radio-value') === 'replace_paragraph')!.trigger('click')
      const titleAfterRadio = wrapper.findAll('.radio-group-stub')[1]!
        .findAll('.radio-stub')
        .find((btn) => btn.attributes('data-radio-value') === 'after_paragraph')!
      await titleAfterRadio.trigger('click')
      await flushPromises()
      expect(wrapper.find('.placement-error').exists()).toBe(true)
      expect(saveButton().attributes('disabled')).toBeDefined()

      // 当题目区域改为放在文档末尾（document_end）时，标题使用第 0 段不再冲突
      await radios.find((btn) => btn.attributes('data-radio-value') === 'document_end')!.trigger('click')
      await flushPromises()
      expect(wrapper.find('.placement-error').exists()).toBe(false)
      expect(saveButton().attributes('disabled')).toBeUndefined()
    } finally {
      wrapper.unmount()
    }
  })

  it('当默认第 0 段已被题目区域占用且存在其他可用段落时，自动优先选择未占用段落作为默认标题候选', async () => {
    const preview: TemplateConfigurationPreview = {
      templateId: 'tpl-header-only',
      templateName: '单段卷头模板',
      rowVersion: 2,
      hasQuestionsAnchor: false,
      hasTitleAnchor: false,
      paragraphs: [
        { index: 0, text: '1. 下列函数中为奇函数的是（ ）' },
        { index: 1, text: '命题人：数学教研组' },
      ],
    }
    mocks.getTemplateConfigurationPreview.mockResolvedValueOnce(preview)

    const wrapper = mountDialog(false)
    try {
      await wrapper.setProps({ modelValue: true })
      await flushPromises()

      // 第 0 段已被推荐为 replace_range [0, 0] 题目区域，开启标题配置后默认选中未占用的第 1 段，无冲突
      await wrapper.get('.configure-title-switch').setValue(true)
      await flushPromises()

      const selects = wrapper.findAll('.select-stub')
      const titleSelect = selects[selects.length - 1]!
      expect((titleSelect.element as HTMLSelectElement).value).toBe('1')
      expect(wrapper.find('.placement-error').exists()).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })
})

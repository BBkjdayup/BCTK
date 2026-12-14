import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import QuestionTypesView from './QuestionTypesView.vue'
import type { QuestionTypeDefinition } from '../types/domain'

const mocks = vi.hoisted(() => ({
  saveQuestionType: vi.fn(),
  saveQuestionTypeOrder: vi.fn(),
  deleteQuestionType: vi.fn(),
  refreshTaxonomy: vi.fn().mockResolvedValue(true),
  success: vi.fn(),
  error: vi.fn(),
  warning: vi.fn(),
}))

function createTypes(): QuestionTypeDefinition[] {
  return [
    {
      code: 'single_choice',
      name: '单选题',
      behavior: 'single_choice',
      aliases: [],
      defaultOptions: [],
      isBuiltin: true,
      isEnabled: true,
      sortOrder: 10,
      questionCount: 2,
      paperItemCount: 1,
      createdAt: 1,
      updatedAt: 1,
    },
    {
      code: 'short_answer',
      name: '简答题',
      behavior: 'open_response',
      aliases: [],
      defaultOptions: [],
      isBuiltin: true,
      isEnabled: true,
      sortOrder: 20,
      questionCount: 0,
      paperItemCount: 0,
      createdAt: 1,
      updatedAt: 1,
    },
  ]
}

const appStore = reactive({
  questionTypes: createTypes(),
  saveQuestionType: mocks.saveQuestionType,
  saveQuestionTypeOrder: mocks.saveQuestionTypeOrder,
  deleteQuestionType: mocks.deleteQuestionType,
  refreshTaxonomy: mocks.refreshTaxonomy,
})

vi.mock('../stores/app', () => ({
  useAppStore: () => appStore,
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
    warning: mocks.warning,
  },
  ElMessageBox: {
    confirm: vi.fn().mockResolvedValue(undefined),
  },
}))

const ElSwitchStub = defineComponent({
  name: 'ElSwitch',
  props: ['modelValue', 'disabled'],
  emits: ['change'],
  template: '<button type="button" class="switch-stub" :disabled="disabled" @click="!disabled && $emit(\'change\', !modelValue)" />',
})

function mountView() {
  return mount(QuestionTypesView, {
    global: {
      directives: { loading: () => undefined },
      stubs: {
        ElAlert: true,
        ElTag: { template: '<span><slot /></span>' },
        ElIcon: { template: '<i><slot /></i>' },
        ElDialog: true,
        ElForm: true,
        ElFormItem: true,
        ElInput: true,
        ElSelect: true,
        ElOption: true,
        ElSwitch: ElSwitchStub,
        ElButton: {
          props: ['disabled'],
          template: '<button type="button" :disabled="disabled"><slot /></button>',
        },
      },
    },
  })
}

beforeEach(() => {
  appStore.questionTypes = createTypes()
  vi.clearAllMocks()
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('QuestionTypesView 排序与启停并发互斥回归测试 (P2-5)', () => {
  it('move 执行期间禁用上下移按钮与启停开关，并拦截并发 move 和 toggleEnabled', async () => {
    let resolveOrder!: () => void
    mocks.saveQuestionTypeOrder.mockImplementationOnce(() => new Promise<void>((resolve) => {
      resolveOrder = resolve
    }))

    const wrapper = mountView()
    try {
      await flushPromises()
      const state = wrapper.vm as unknown as {
        move: (index: number, direction: -1 | 1) => Promise<void>
        toggleEnabled: (definition: QuestionTypeDefinition, enabled: boolean) => Promise<void>
      }

      const moving = state.move(0, 1)
      await flushPromises()

      // 排序中：所有上下移按钮与开关均禁用
      const moveButtons = wrapper.findAll('.order-actions button')
      const switches = wrapper.findAll('.switch-stub')
      expect(moveButtons.every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)
      expect(switches.every((sw) => sw.attributes('disabled') !== undefined)).toBe(true)

      // 直接并发调用 move / toggleEnabled 均被拦截
      await state.move(1, -1)
      await state.toggleEnabled(appStore.questionTypes[0]!, false)
      expect(mocks.saveQuestionTypeOrder).toHaveBeenCalledTimes(1)
      expect(mocks.saveQuestionType).not.toHaveBeenCalled()

      resolveOrder()
      await moving
      await flushPromises()

      // 完成后恢复可操作状态
      expect(wrapper.findAll('.switch-stub').every((sw) => sw.attributes('disabled') === undefined)).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })

  it('toggleEnabled 执行期间禁用所有启停开关与上下移按钮，并拦截并发切换和排序', async () => {
    let resolveSave!: () => void
    mocks.saveQuestionType.mockImplementationOnce(() => new Promise<void>((resolve) => {
      resolveSave = resolve
    }))

    const wrapper = mountView()
    try {
      await flushPromises()
      const state = wrapper.vm as unknown as {
        move: (index: number, direction: -1 | 1) => Promise<void>
        toggleEnabled: (definition: QuestionTypeDefinition, enabled: boolean) => Promise<void>
      }

      const toggling = state.toggleEnabled(appStore.questionTypes[0]!, false)
      await flushPromises()

      const moveButtons = wrapper.findAll('.order-actions button')
      const switches = wrapper.findAll('.switch-stub')
      expect(moveButtons.every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)
      expect(switches.every((sw) => sw.attributes('disabled') !== undefined)).toBe(true)

      await state.toggleEnabled(appStore.questionTypes[1]!, false)
      await state.move(0, 1)
      expect(mocks.saveQuestionType).toHaveBeenCalledTimes(1)
      expect(mocks.saveQuestionTypeOrder).not.toHaveBeenCalled()

      resolveSave()
      await toggling
      await flushPromises()

      expect(mocks.success).toHaveBeenCalledWith('题型已停用，已有题目仍会保留')
      expect(wrapper.findAll('.switch-stub').every((sw) => sw.attributes('disabled') === undefined)).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })
})

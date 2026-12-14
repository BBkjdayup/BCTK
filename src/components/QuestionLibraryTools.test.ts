import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import QuestionLibraryTools from './QuestionLibraryTools.vue'
import { createQuestionFilters } from '../stores/questionBank'

const mocks = vi.hoisted(() => ({
  listSavedQuestionFilters: vi.fn(),
  listQuestionBatches: vi.fn(),
  undoQuestionBatch: vi.fn(),
  confirm: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
}))

vi.mock('../services/backend', () => ({
  backend: {
    listSavedQuestionFilters: mocks.listSavedQuestionFilters,
    listQuestionBatches: mocks.listQuestionBatches,
    undoQuestionBatch: mocks.undoQuestionBatch,
    saveQuestionFilter: vi.fn(),
    deleteQuestionFilter: vi.fn(),
  },
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
  },
  ElMessageBox: {
    confirm: mocks.confirm,
    prompt: vi.fn(),
  },
}))

beforeEach(() => {
  vi.clearAllMocks()
  mocks.listSavedQuestionFilters.mockResolvedValue([])
  mocks.listQuestionBatches.mockResolvedValue([])
  mocks.undoQuestionBatch.mockResolvedValue(undefined)
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('QuestionLibraryTools 卸载守卫回归测试 (P2-6)', () => {
  it('卸载后残留的撤销批量修改确认框即使确认也不会执行 undoQuestionBatch', async () => {
    let resolveConfirm!: () => void
    mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))

    const wrapper = mount(QuestionLibraryTools, {
      props: { filters: createQuestionFilters() },
      global: {
        stubs: {
          ElSelect: true,
          ElOption: true,
          ElButton: { template: '<button><slot /></button>' },
          ElDialog: { template: '<div><slot /></div>' },
          ElTable: true,
          ElTableColumn: true,
        },
      },
    })
    await flushPromises()
    const vm = wrapper.vm as unknown as {
      undo: (item: { id: string; count: number; createdAt: number }) => Promise<void>
    }

    const undoing = vm.undo({ id: 'batch-1', count: 3, createdAt: 1 })
    await flushPromises()
    expect(mocks.confirm).toHaveBeenCalledTimes(1)

    wrapper.unmount()
    resolveConfirm()
    await undoing
    await flushPromises()

    expect(mocks.undoQuestionBatch).not.toHaveBeenCalled()
    expect(mocks.success).not.toHaveBeenCalled()
    expect(mocks.error).not.toHaveBeenCalled()
  })
})

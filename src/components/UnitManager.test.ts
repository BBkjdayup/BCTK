import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Chapter } from '../types/domain'
import UnitManager from './UnitManager.vue'

const mocks = vi.hoisted(() => ({
  instances: [] as Array<{
    element: HTMLElement
    options: Record<string, unknown>
    toArray: ReturnType<typeof vi.fn>
    sort: ReturnType<typeof vi.fn>
    option: ReturnType<typeof vi.fn>
    destroy: ReturnType<typeof vi.fn>
  }>,
  saveUnitOrder: vi.fn(),
  refreshTaxonomy: vi.fn().mockResolvedValue(true),
  error: vi.fn(),
  success: vi.fn(),
  warning: vi.fn(),
}))

vi.mock('sortablejs', () => ({
  default: class SortableMock {
    element: HTMLElement
    options: Record<string, unknown>
    toArray = vi.fn(() => ['unit-2', 'unit-1'])
    sort = vi.fn()
    option = vi.fn()
    destroy = vi.fn()

    constructor(element: HTMLElement, options: Record<string, unknown>) {
      this.element = element
      this.options = options
      mocks.instances.push(this)
    }
  },
}))

vi.mock('../stores/app', () => ({
  useAppStore: () => ({
    saveUnitOrder: mocks.saveUnitOrder,
    refreshTaxonomy: mocks.refreshTaxonomy,
    createUnit: vi.fn(),
    updateUnit: vi.fn(),
    deleteUnit: vi.fn(),
  }),
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
    warning: mocks.warning,
  },
  ElMessageBox: { confirm: vi.fn(), prompt: vi.fn() },
}))

function createChapter(id: string): Chapter {
  return {
    id,
    subjectId: 'subject-1',
    name: `章节-${id}`,
    sortOrder: 1024,
    questionCount: 0,
    lastAccessedAt: null,
    units: [
      { id: 'unit-1', chapterId: id, name: '单元一', sortOrder: 1024, questionCount: 0 },
      { id: 'unit-2', chapterId: id, name: '单元二', sortOrder: 2048, questionCount: 0 },
    ],
  }
}

function mountUnitManager(chapter: Chapter) {
  return mount(UnitManager, {
    props: { chapter },
    global: {
      stubs: {
        ElButton: { template: '<button><slot /></button>' },
      },
    },
  })
}

beforeEach(() => {
  mocks.instances.length = 0
  vi.clearAllMocks()
  mocks.saveUnitOrder.mockResolvedValue(undefined)
  mocks.refreshTaxonomy.mockResolvedValue(true)
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('UnitManager Sortable 生命周期与异常回滚回归测试 (M6)', () => {
  it('挂载后在 nextTick 之前立即卸载不会创建泄漏的 Sortable 实例', async () => {
    const wrapper = mountUnitManager(createChapter('chapter-1'))
    wrapper.unmount()
    await flushPromises()
    expect(mocks.instances).toHaveLength(0)
  })

  it('saveOrder 挂起期间卸载组件后失败时，不会对已销毁 Sortable 调用 sort 回滚', async () => {
    let rejectSave!: (reason?: unknown) => void
    mocks.saveUnitOrder.mockImplementationOnce(() => new Promise((_, reject) => {
      rejectSave = reject
    }))

    const wrapper = mountUnitManager(createChapter('chapter-1'))
    await flushPromises()
    expect(mocks.instances).toHaveLength(1)
    const control = mocks.instances[0]!

    const onEnd = control.options.onEnd as (event: { oldIndex: number; newIndex: number }) => void
    onEnd({ oldIndex: 0, newIndex: 1 })
    await flushPromises()

    wrapper.unmount()
    rejectSave(new Error('network failed'))
    await flushPromises()

    expect(control.destroy).toHaveBeenCalledTimes(1)
    expect(control.sort).not.toHaveBeenCalled()
    expect(mocks.refreshTaxonomy).toHaveBeenCalledTimes(1)
    expect(mocks.error).not.toHaveBeenCalled()
  })

  it('saveOrder 挂起期间卸载组件后成功时，不弹出成功提示 (P2-6)', async () => {
    let resolveSave!: () => void
    mocks.saveUnitOrder.mockImplementationOnce(() => new Promise<void>((resolve) => {
      resolveSave = resolve
    }))

    const wrapper = mountUnitManager(createChapter('chapter-1'))
    await flushPromises()
    const control = mocks.instances[0]!
    const onEnd = control.options.onEnd as (event: { oldIndex: number; newIndex: number }) => void
    onEnd({ oldIndex: 0, newIndex: 1 })
    await flushPromises()

    wrapper.unmount()
    resolveSave()
    await flushPromises()
    expect(mocks.success).not.toHaveBeenCalled()
  })

  it('当前实例回滚时若 control.sort 抛错会被安全兜底，不中断错误提示与分类刷新', async () => {
    mocks.saveUnitOrder.mockRejectedValueOnce(new Error('save failed'))
    const wrapper = mountUnitManager(createChapter('chapter-1'))
    try {
      await flushPromises()
      const control = mocks.instances[0]!
      control.sort.mockImplementationOnce(() => {
        throw new Error('detached node')
      })

      const onEnd = control.options.onEnd as (event: { oldIndex: number; newIndex: number }) => void
      onEnd({ oldIndex: 0, newIndex: 1 })
      await flushPromises()

      expect(control.sort).toHaveBeenCalledWith(['unit-1', 'unit-2'])
      expect(mocks.refreshTaxonomy).toHaveBeenCalledTimes(1)
      expect(mocks.error).toHaveBeenCalledWith('save failed')
    } finally {
      wrapper.unmount()
    }
  })
})

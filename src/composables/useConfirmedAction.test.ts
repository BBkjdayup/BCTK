import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, ref } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useConfirmedAction } from './useConfirmedAction'

const mocks = vi.hoisted(() => ({
  confirm: vi.fn(),
  success: vi.fn(),
  error: vi.fn(),
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    error: mocks.error,
  },
  ElMessageBox: {
    confirm: mocks.confirm,
  },
}))

beforeEach(() => {
  vi.clearAllMocks()
})

describe('useConfirmedAction', () => {
  it('silently aborts on cancel and blocks re-entrant calls while confirming or busy', async () => {
    let resolveConfirm!: () => void
    let resolveAction!: () => void
    const action = vi.fn(() => new Promise<void>((resolve) => { resolveAction = resolve }))
    mocks.confirm
      .mockRejectedValueOnce('cancel')
      .mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))

    let api!: ReturnType<typeof useConfirmedAction>
    const Host = defineComponent({
      setup() {
        api = useConfirmedAction({ busy: ref(false) })
        return {}
      },
      template: '<div />',
    })
    const wrapper = mount(Host)

    // 1. 取消确认框静默返回 false
    await expect(api.runConfirmed({
      message: '确认删除？',
      title: '删除',
      action,
    })).resolves.toBe(false)
    expect(action).not.toHaveBeenCalled()
    expect(mocks.error).not.toHaveBeenCalled()

    // 2. 确认框打开期间拦截重入
    const first = api.runConfirmed({
      message: '确认删除？',
      title: '删除',
      action,
      successMessage: '已删除',
    })
    await expect(api.runConfirmed({
      message: '重复确认',
      title: '删除',
      action,
    })).resolves.toBe(false)
    expect(mocks.confirm).toHaveBeenCalledTimes(2)

    resolveConfirm()
    await flushPromises()
    expect(api.busy.value).toBe(true)
    expect(action).toHaveBeenCalledTimes(1)

    // 3. 异步执行期间拦截重入
    await expect(api.runConfirmed({
      message: '忙碌中再次触发',
      title: '删除',
      action,
    })).resolves.toBe(false)

    resolveAction()
    await expect(first).resolves.toBe(true)
    expect(api.busy.value).toBe(false)
    expect(mocks.success).toHaveBeenCalledWith('已删除')
    wrapper.unmount()
  })

  it('aborts execution when component unmounts before confirmation resolves', async () => {
    let resolveConfirm!: () => void
    const action = vi.fn()
    mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))

    let api!: ReturnType<typeof useConfirmedAction>
    const Host = defineComponent({
      setup() {
        api = useConfirmedAction()
        return {}
      },
      template: '<div />',
    })
    const wrapper = mount(Host)

    const pending = api.runConfirmed({
      message: '确认？',
      title: '确认',
      action,
    })
    wrapper.unmount()
    resolveConfirm()

    await expect(pending).resolves.toBe(false)
    expect(action).not.toHaveBeenCalled()
  })
})

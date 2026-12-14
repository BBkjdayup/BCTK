import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, h, nextTick, onBeforeUnmount, onMounted, onUnmounted, ref } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import RouteErrorBoundary from './RouteErrorBoundary.vue'

const push = vi.fn()

vi.mock('vue-router', () => ({
  useRouter: () => ({ push }),
}))

vi.mock('../stores/app', () => ({
  useAppStore: () => ({ appVersion: '0.1.108' }),
}))

beforeEach(() => {
  vi.clearAllMocks()
})

describe('RouteErrorBoundary 卸载钩子与已卸载旧实例异步异常隔离 (B-04)', () => {
  it('路由 A 异步 onMounted 延迟 reject 在切换到 /settings/about 后不会把新页面打入错误卡片', async () => {
    let rejectLateMount!: (reason?: unknown) => void
    const RouteA = defineComponent({
      name: 'RouteA',
      setup() {
        onMounted(async () => {
          await new Promise((_, reject) => {
            rejectLateMount = reject
          })
        })
        return () => h('div', { class: 'route-a-view' }, '旧路由页面')
      },
    })
    const AboutRoute = defineComponent({
      name: 'AboutRoute',
      setup() {
        return () => h('div', { class: 'about-view' }, '关于软件正常页')
      },
    })

    const currentRoute = ref('/questions::0')
    const Host = defineComponent({
      setup() {
        return () => h(
          RouteErrorBoundary,
          { resetKey: currentRoute.value },
          {
            default: () => (
              currentRoute.value.startsWith('/questions')
                ? h(RouteA, { key: 'a' })
                : h(AboutRoute, { key: 'about' })
            ),
          },
        )
      },
    })

    const wrapper = mount(Host, {
      global: {
        stubs: {
          ElButton: { template: '<button><slot /></button>' },
          ElIcon: { template: '<i><slot /></i>' },
        },
      },
    })
    try {
      expect(wrapper.find('.route-a-view').exists()).toBe(true)

      // 切换到 /settings/about，RouteA 卸载
      currentRoute.value = '/settings/about::0'
      await nextTick()
      expect(wrapper.find('.about-view').exists()).toBe(true)

      // 旧路由迟到的异步 onMounted 拒绝不应污染当前 /settings/about 页面
      rejectLateMount(new Error('已卸载旧路由异步请求失败'))
      await flushPromises()
      await nextTick()

      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
      expect(wrapper.find('.about-view').exists()).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })

  it('retryPage 重建前旧子树的迟到异步异常不会打崩重建后的健康页面', async () => {
    let mountCount = 0
    let rejectFirstAsync!: (reason?: unknown) => void
    const FlakyView = defineComponent({
      name: 'FlakyView',
      setup() {
        mountCount += 1
        const currentAttempt = mountCount
        onMounted(async () => {
          if (currentAttempt === 1) {
            await new Promise((_, reject) => {
              rejectFirstAsync = reject
            })
          }
        })
        return () => {
          if (currentAttempt === 2) {
            throw new Error('第二次渲染同步报错')
          }
          return h('div', { class: 'healthy-view', 'data-attempt': currentAttempt }, `第 ${currentAttempt} 次渲染正常`)
        }
      },
    })

    const resetKey = ref('/questions::0')
    const Host = defineComponent({
      setup() {
        return () => h(
          RouteErrorBoundary,
          { resetKey: resetKey.value },
          { default: () => h(FlakyView, { key: resetKey.value }) },
        )
      },
    })

    const wrapper = mount(Host, {
      global: {
        stubs: {
          ElButton: { template: '<button><slot /></button>' },
          ElIcon: { template: '<i><slot /></i>' },
        },
      },
    })
    try {
      expect(wrapper.find('.healthy-view').attributes('data-attempt')).toBe('1')

      // 触发第二次挂载并同步报错进入错误卡片（此时第 1 次实例已卸载，异步 Promise 仍挂起）
      resetKey.value = '/questions::1'
      await nextTick()
      expect(wrapper.find('.route-error-boundary').exists()).toBe(true)

      // 点击“重试本页”进入第 3 次健康挂载
      const retryBtn = wrapper.findAll('button').find((btn) => btn.text().includes('重试本页'))!
      await retryBtn.trigger('click')
      await nextTick()
      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
      expect(wrapper.find('.healthy-view').attributes('data-attempt')).toBe('3')

      // 第 1 次已卸载实例的异步 Promise 此时才 reject，绝不能把第 3 次健康实例打回错误态
      rejectFirstAsync(new Error('陈旧实例延迟失败'))
      await flushPromises()
      await nextTick()
      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
      expect(wrapper.find('.healthy-view').attributes('data-attempt')).toBe('3')
    } finally {
      wrapper.unmount()
    }
  })

  it('旧页面 onBeforeUnmount 与 onUnmounted 抛错被静默拦截，不会打崩新页面', async () => {
    const BadUnmountView = defineComponent({
      name: 'BadUnmountView',
      setup() {
        onBeforeUnmount(() => {
          throw new Error('beforeUnmount 清理异常')
        })
        onUnmounted(() => {
          throw new Error('unmounted 清理异常')
        })
        return () => h('div', { class: 'bad-unmount-view' }, '旧视图')
      },
    })
    const HealthyNextView = defineComponent({
      name: 'HealthyNextView',
      setup() {
        return () => h('div', { class: 'healthy-next-view' }, '新视图正常展示')
      },
    })

    const currentRoute = ref('/papers::0')
    const Host = defineComponent({
      setup() {
        return () => h(
          RouteErrorBoundary,
          { resetKey: currentRoute.value },
          {
            default: () => (
              currentRoute.value.startsWith('/papers')
                ? h(BadUnmountView, { key: 'bad' })
                : h(HealthyNextView, { key: 'good' })
            ),
          },
        )
      },
    })

    const wrapper = mount(Host, {
      global: {
        stubs: {
          ElButton: { template: '<button><slot /></button>' },
          ElIcon: { template: '<i><slot /></i>' },
        },
      },
    })
    try {
      expect(wrapper.find('.bad-unmount-view').exists()).toBe(true)

      currentRoute.value = '/settings/about::0'
      await nextTick()

      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
      expect(wrapper.find('.healthy-next-view').exists()).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })
})

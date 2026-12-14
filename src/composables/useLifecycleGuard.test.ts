import { mount } from '@vue/test-utils'
import { defineComponent } from 'vue'
import { describe, expect, it } from 'vitest'
import { useLifecycleGuard, type LifecycleGuard } from './useLifecycleGuard'

describe('useLifecycleGuard', () => {
  it('tracks mount lifecycle and invalidates all namespaces on unmount', () => {
    let guard!: LifecycleGuard
    const Host = defineComponent({
      setup() {
        guard = useLifecycleGuard()
        return {}
      },
      template: '<div />',
    })

    const wrapper = mount(Host)
    expect(guard.isActive()).toBe(true)

    const tokenA1 = guard.nextToken('preview')
    const tokenB1 = guard.nextToken('withdrawn')
    expect(guard.isCurrent(tokenA1, 'preview')).toBe(true)
    expect(guard.isCurrent(tokenB1, 'withdrawn')).toBe(true)

    const tokenA2 = guard.nextToken('preview')
    expect(guard.isCurrent(tokenA1, 'preview')).toBe(false)
    expect(guard.isCurrent(tokenA2, 'preview')).toBe(true)
    expect(guard.isCurrent(tokenB1, 'withdrawn')).toBe(true)

    guard.invalidate('withdrawn')
    expect(guard.isCurrent(tokenB1, 'withdrawn')).toBe(false)

    wrapper.unmount()
    expect(guard.isActive()).toBe(false)
    expect(guard.isCurrent(tokenA2, 'preview')).toBe(false)
  })
})

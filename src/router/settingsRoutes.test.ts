import { mount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { describe, expect, it } from 'vitest'
import { createMemoryHistory, createRouter, type RouteRecordRaw } from 'vue-router'
import SettingsWorkspace from '../layouts/SettingsWorkspace.vue'
import { useAppStore } from '../stores/app'
import appRouter from './index'

function stubViews(routes: readonly RouteRecordRaw[]): RouteRecordRaw[] {
  return routes.map((route) => ({
    ...route,
    ...('component' in route ? { component: { template: '<div />' } } : {}),
    ...(route.children ? { children: stubViews(route.children) } : {}),
  } as RouteRecordRaw))
}

describe('settings route compatibility', () => {
  it.each([
    ['/settings', '/settings/general'],
    ['/templates', '/settings/templates'],
    ['/data', '/settings/backup'],
    ['/data?section=backup', '/settings/backup'],
    ['/data?section=export', '/settings/general'],
    ['/data?section=directory', '/settings/backup?panel=location'],
    ['/data?section=resources', '/settings/maintenance'],
    ['/settings/export', '/settings/general'],
    ['/settings/data', '/settings/backup?panel=location'],
  ])('redirects %s into the unified settings workspace', async (from, expected) => {
    const router = createRouter({ history: createMemoryHistory(), routes: stubViews(appRouter.options.routes) })
    await router.push(from)
    expect(router.currentRoute.value.fullPath).toBe(expected)
    expect(router.currentRoute.value.matched).toHaveLength(2)
    router.options.history.destroy()
  })

  it('declares databaseAccess metadata and gates required settings pages while keeping sidebar, about, and backup accessible', async () => {
    const pinia = createPinia()
    setActivePinia(pinia)
    const appStore = useAppStore()
    appStore.databaseHealthy = false

    const routes = appRouter.options.routes.map((route) => {
      if (route.path === '/settings') {
        return {
          ...route,
          component: SettingsWorkspace,
          children: route.children?.map((child) => (
            'component' in child
              ? { ...child, component: { template: `<div class="settings-child-${child.path}">child:${child.path}</div>` } }
              : child
          )),
        } as RouteRecordRaw
      }
      return {
        ...route,
        ...('component' in route ? { component: { template: '<div />' } } : {}),
        ...(route.children ? { children: stubViews(route.children) } : {}),
      } as RouteRecordRaw
    })

    const router = createRouter({ history: createMemoryHistory(), routes })
    await router.push('/mini-program')
    expect(router.currentRoute.value.meta.databaseAccess).toBe('none')

    await router.push('/settings/general')
    const wrapper = mount(SettingsWorkspace, {
      global: {
        plugins: [pinia, router],
        stubs: {
          ElButton: { props: ['disabled', 'loading'], template: '<button :disabled="disabled || loading"><slot /></button>' },
          ElIcon: { template: '<i><slot /></i>' },
        },
      },
    })
    try {
      // 左侧 5 个设置导航始终完整保留
      expect(wrapper.findAll('.sidebar-menu__item')).toHaveLength(5)
      // 常规与导出需要健康库，右侧显示降级面板而不挂载子页
      expect(wrapper.find('.db-unavailable').exists()).toBe(true)
      expect(wrapper.find('.settings-child-general').exists()).toBe(false)

      // 切换“关于软件”（none）立即渲染真实子页
      await router.push('/settings/about')
      expect(router.currentRoute.value.meta.databaseAccess).toBe('none')
      expect(wrapper.find('.db-unavailable').exists()).toBe(false)
      expect(wrapper.find('.settings-child-about').exists()).toBe(true)

      // 切换“备份与存储”（rescue）立即渲染真实子页
      await router.push('/settings/backup')
      expect(router.currentRoute.value.meta.databaseAccess).toBe('rescue')
      expect(wrapper.find('.db-unavailable').exists()).toBe(false)
      expect(wrapper.find('.settings-child-backup').exists()).toBe(true)
    } finally {
      wrapper.unmount()
      router.options.history.destroy()
    }
  })
})

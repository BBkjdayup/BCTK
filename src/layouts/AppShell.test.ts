import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, nextTick, onUnmounted, reactive, type Component } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { backend } from '../services/backend'
import AppShell from './AppShell.vue'

const push = vi.fn()
const route = reactive<{
  path: string
  fullPath?: string
  meta?: { databaseAccess?: 'none' | 'rescue' | 'partial' | 'required' }
  matched?: Array<{ meta?: { databaseAccess?: 'none' | 'rescue' | 'partial' | 'required' } }>
}>({ path: '/questions' })
const windowApi = vi.hoisted(() => ({
  minimize: vi.fn(),
  toggleMaximize: vi.fn(),
  close: vi.fn(),
  destroy: vi.fn(),
  onCloseRequested: vi.fn().mockResolvedValue(() => undefined),
}))
const closeProtection = vi.hoisted(() => ({
  canCloseApplication: vi.fn(),
  registerCloseGuard: vi.fn(() => vi.fn()),
}))
const updater = vi.hoisted(() => ({
  installStagedAppUpdateOnClose: vi.fn(),
  checkAndOfferAppUpdate: vi.fn(),
}))
const appStore = reactive({
  appVersion: '0.1.0',
  dataRoot: 'C:\\TeacherData',
  databaseHealthy: true,
  loading: false,
  initialized: true,
  error: null as string | null,
  databaseErrorCode: null as string | null,
  databaseErrorSummary: null as string | null,
  startupLogPath: null as string | null,
  recoveryCapabilities: {
    canRetry: true,
    canOpenDataDir: true,
    canRescueRestore: true,
  },
  availableUpdate: null as { currentVersion: string; version: string; date: string | null; notes: string } | null,
  checkingUpdate: false,
  retrying: false,
  diagnosticDialogOpen: false,
  setAvailableUpdate: vi.fn((update) => {
    appStore.availableUpdate = update
  }),
  openDiagnosticDialog: vi.fn(() => {
    appStore.diagnosticDialogOpen = true
  }),
  closeDiagnosticDialog: vi.fn(() => {
    appStore.diagnosticDialogOpen = false
  }),
  createInitialSubject: vi.fn(),
  retryDatabase: vi.fn(),
})

vi.mock('vue-router', () => ({
  useRoute: () => route,
  useRouter: () => ({ push }),
}))

vi.mock('../stores/app', () => ({
  useAppStore: () => appStore,
}))

vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => windowApi,
}))

vi.mock('../services/closeProtection', () => closeProtection)
vi.mock('../services/appUpdateFlow', () => updater)

function setDesktopRuntime(enabled: boolean) {
  const runtimeWindow = window as unknown as Record<string, unknown>
  if (enabled) {
    Object.defineProperty(runtimeWindow, '__TAURI_INTERNALS__', {
      configurable: true,
      value: {},
    })
  } else {
    Reflect.deleteProperty(runtimeWindow, '__TAURI_INTERNALS__')
  }
}

function renderShell(routerViewStub: boolean | Component = true) {
  return mount(AppShell, {
    global: {
      stubs: {
        RouterView: routerViewStub,
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
        ElDialog: {
          props: ['modelValue', 'title'],
          emits: ['update:modelValue'],
          template: '<div v-if="modelValue" class="el-dialog-stub" :data-title="title"><slot /><div class="el-dialog-stub__footer"><slot name="footer" /></div></div>',
        },
        ElIcon: { template: '<i><slot /></i>' },
      },
    },
  })
}

beforeEach(() => {
  setActivePinia(createPinia())
  closeProtection.canCloseApplication.mockResolvedValue(true)
  updater.installStagedAppUpdateOnClose.mockResolvedValue(false)
  updater.checkAndOfferAppUpdate.mockResolvedValue({ outcome: 'current', update: null })
  windowApi.onCloseRequested.mockResolvedValue(() => undefined)
})

afterEach(() => {
  appStore.loading = false
  appStore.databaseHealthy = true
  appStore.initialized = true
  appStore.error = null
  appStore.databaseErrorCode = null
  appStore.databaseErrorSummary = null
  appStore.startupLogPath = null
  appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: true, canRescueRestore: true }
  appStore.availableUpdate = null
  appStore.checkingUpdate = false
  appStore.retrying = false
  appStore.diagnosticDialogOpen = false
  appStore.dataRoot = 'C:\\TeacherData'
  setDesktopRuntime(false)
  route.path = '/questions'
  route.fullPath = undefined
  route.meta = undefined
  route.matched = undefined
  vi.clearAllMocks()
})

describe('AppShell runtime identity', () => {
  it('keeps window controls available but blocks navigation and pages during startup', () => {
    setDesktopRuntime(true)
    appStore.loading = true
    const wrapper = renderShell()
    expect(wrapper.text()).toContain('正在打开 TK试题题库')
    expect(wrapper.find('router-view-stub').exists()).toBe(false)
    expect(wrapper.findAll('.topnav__item').every(button => button.attributes('disabled') !== undefined)).toBe(true)
    expect(wrapper.get('[aria-label="最小化"]').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })
  it('marks browser rendering as a non-file-writing interface demo', () => {
    setDesktopRuntime(false)
    const wrapper = renderShell()

    expect(wrapper.get('.browser-preview-banner').text()).toContain('浏览器界面演示')
    expect(wrapper.get('.browser-preview-banner').text()).toContain('不会读写真实文件')
    expect(wrapper.get('.titlebar__version').text()).not.toContain('Windows')
    expect(wrapper.get('.topnav__status').text()).toContain('浏览器演示模式')
    expect(wrapper.get('.topnav__status').text()).not.toContain('本地模式')
  })

  it('keeps the desktop identity when Tauri is available', () => {
    setDesktopRuntime(true)
    const wrapper = renderShell()

    expect(wrapper.find('.browser-preview-banner').exists()).toBe(false)
    expect(wrapper.get('.titlebar__version').text()).toContain('Windows 桌面版')
    expect(wrapper.get('.topnav__status').text()).toContain('免费离线版')
  })

  it('hands a staged update to the installer only after close protection passes', async () => {
    setDesktopRuntime(true)
    updater.installStagedAppUpdateOnClose.mockResolvedValue(true)
    const wrapper = renderShell()
    await flushPromises()
    const onClose = windowApi.onCloseRequested.mock.calls[0]?.[0] as ((event: { preventDefault: () => void }) => Promise<void>)
    const event = { preventDefault: vi.fn() }

    await onClose(event)

    expect(event.preventDefault).toHaveBeenCalledTimes(1)
    expect(closeProtection.canCloseApplication).toHaveBeenCalledTimes(1)
    expect(updater.installStagedAppUpdateOnClose).toHaveBeenCalledTimes(1)
    expect(windowApi.destroy).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('allows system printing without a license or account', () => {
    setDesktopRuntime(true)
    const wrapper = renderShell()
    const event = new KeyboardEvent('keydown', { key: 'p', ctrlKey: true, cancelable: true })
    window.dispatchEvent(event)
    expect(event.defaultPrevented).toBe(false)
    expect(wrapper.text()).not.toContain('试用')
    wrapper.unmount()
  })

  it('gives the exact question-entry route priority over the question-bank prefix', async () => {
    const wrapper = renderShell()
    route.path = '/questions/new'
    await nextTick()

    const activeNavigation = wrapper.get('.topnav__item.is-active')
    expect(activeNavigation.text()).toBe('题目录入')
  })

  it('groups Word import under question entry instead of a separate top-level tab', async () => {
    const wrapper = renderShell()
    route.path = '/word-import'
    await nextTick()

    expect(wrapper.get('.topnav__item.is-active').text()).toBe('题目录入')
    expect(wrapper.findAll('.topnav__item').map((item) => item.text())).not.toContain('Word 导入')
  })

  it('keeps the duplicate-check workspace under question-bank management', async () => {
    const wrapper = renderShell()
    route.path = '/duplicate-check'
    await nextTick()

    expect(wrapper.get('.topnav__item.is-active').text()).toBe('题库管理')
  })

  it('keeps navigation usable in degraded database mode, auto-opens diagnostic dialog once, gates required routes, and recovers cleanly (L2)', async () => {
    setDesktopRuntime(true)
    appStore.databaseHealthy = false
    appStore.databaseErrorCode = 'DB_CORRUPT'
    appStore.databaseErrorSummary = '题库文件校验失败，原文件已受保护'
    appStore.error = 'SQLITE_CORRUPT: malformed'
    appStore.startupLogPath = 'C:\\TeacherData\\logs\\startup.log'
    appStore.availableUpdate = {
      currentVersion: '0.1.0',
      version: '0.1.113',
      date: '2026-12-01T00:00:00Z',
      notes: '修复启动迁移问题',
    }

    const wrapper = renderShell()
    try {
      // 1. 不再锁死导航，顶部常驻提示条可见，首次自动弹出一次诊断弹窗
      const navButtons = wrapper.findAll('.topnav__item')
      expect(navButtons.every((btn) => btn.attributes('disabled') === undefined)).toBe(true)
      expect(wrapper.get('.database-alert-banner').text()).toContain('题库文件校验失败，原文件已受保护')
      expect(wrapper.get('.database-alert-banner').text()).toContain('立即更新 v0.1.113')
      expect(appStore.diagnosticDialogOpen).toBe(true)
      expect(wrapper.find('.el-dialog-stub[data-title="题库异常诊断与修复"]').exists()).toBe(true)

      // 2. 访问需库路由（/questions）时展示降级卡片且不挂载业务页 <router-view />
      expect(wrapper.find('.db-unavailable').exists()).toBe(true)
      expect(wrapper.find('router-view-stub').exists()).toBe(false)

      // 3. 关闭诊断弹窗后可自由切换路由，且不会反复自动弹出
      const closeDialogBtn = wrapper.findAll('button').find((btn) => btn.text().includes('关闭，先浏览主界面'))!
      await closeDialogBtn.trigger('click')
      await nextTick()
      expect(appStore.diagnosticDialogOpen).toBe(false)

      // 点击侧栏切换到系统设置与小程序管理
      const settingsNav = navButtons.find((btn) => btn.text().includes('系统设置'))!
      await settingsNav.trigger('click')
      expect(push).toHaveBeenCalledWith('/settings')

      route.path = '/settings/about'
      route.meta = { databaseAccess: 'none' }
      await nextTick()
      expect(wrapper.find('.db-unavailable').exists()).toBe(false)
      expect(wrapper.find('router-view-stub').exists()).toBe(true)
      expect(appStore.diagnosticDialogOpen).toBe(false)

      route.path = '/settings/backup'
      route.meta = { databaseAccess: 'rescue' }
      await nextTick()
      expect(wrapper.find('.db-unavailable').exists()).toBe(false)
      expect(wrapper.find('router-view-stub').exists()).toBe(true)

      // 顶栏状态胶囊与顶部提示条可随时再次打开诊断弹窗
      await wrapper.get('button.topnav__status').trigger('click')
      await nextTick()
      expect(appStore.diagnosticDialogOpen).toBe(true)

      // 4. 数据库恢复健康后自动关闭弹窗、隐藏异常提示条；若尚未初始化显示新手引导且点击主导航跳过引导并跳转
      route.path = '/questions'
      route.meta = undefined
      appStore.databaseHealthy = true
      appStore.initialized = false
      await nextTick()
      expect(appStore.diagnosticDialogOpen).toBe(false)
      expect(wrapper.find('.database-alert-banner').exists()).toBe(false)
      expect(wrapper.find('.onboarding').exists()).toBe(true)

      const papersNav = wrapper.findAll('.topnav__item').find((btn) => btn.text().includes('选题组卷'))!
      expect(papersNav.attributes('disabled')).toBeUndefined()
      await papersNav.trigger('click')
      await nextTick()

      expect(wrapper.find('.onboarding').exists()).toBe(false)
      expect(wrapper.find('router-view-stub').exists()).toBe(true)
      expect(push).toHaveBeenCalledWith('/papers')
    } finally {
      wrapper.unmount()
    }
  })

  it('catches child view render errors in RouteErrorBoundary without crashing AppShell and recovers on route change', async () => {
    let crashRenderCount = 0
    const CrashingOrHealthyView = defineComponent({
      name: 'CrashingOrHealthyView',
      setup() {
        return () => {
          if (route.path === '/questions') {
            crashRenderCount += 1
            throw new Error('模拟业务页渲染崩溃')
          }
          return null
        }
      },
    })

    const wrapper = renderShell(CrashingOrHealthyView)
    try {
      await nextTick()
      // 渲染异常被边界兜底，AppShell 顶栏与侧栏保持正常
      expect(wrapper.find('.titlebar').exists()).toBe(true)
      expect(wrapper.findAll('.topnav__item').length).toBeGreaterThan(0)
      expect(wrapper.get('.route-error-boundary').text()).toContain('当前页面显示异常（不影响其他功能和软件更新）')
      expect(wrapper.get('.route-error-boundary').text()).toContain('模拟业务页渲染崩溃')
      const countBeforeNav = crashRenderCount

      // 点击“前往检查更新”跳转至关于软件页，且不会在路由切换完成前同步清错导致崩溃页二次挂载
      const updateBtn = wrapper.findAll('button').find((btn) => btn.text().includes('前往检查更新'))!
      await updateBtn.trigger('click')
      await nextTick()
      expect(push).toHaveBeenCalledWith('/settings/about')
      expect(crashRenderCount).toBe(countBeforeNav)
      expect(wrapper.find('.route-error-boundary').exists()).toBe(true)

      // 切换路由后自动清除错误态恢复正常渲染
      route.path = '/settings/about'
      route.fullPath = '/settings/about'
      await nextTick()
      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })

  it('keeps router-view mounted without returning to onboarding when deleting the last empty subject (P0-5)', async () => {
    const viewUnmounted = vi.fn()
    const SpyRouterView = defineComponent({
      name: 'RouterView',
      setup() {
        onUnmounted(viewUnmounted)
        return {}
      },
      template: '<div class="active-workspace-view">工作区内容</div>',
    })

    // 1. 已初始化的工作区：删除最后一个空学科后 initialized 反转为 false，绝不能销毁 <router-view /> 或弹回引导页
    appStore.loading = false
    appStore.databaseHealthy = true
    appStore.initialized = true
    const wrapper = mount(AppShell, {
      global: {
        stubs: {
          RouterView: SpyRouterView,
          ElButton: { template: '<button><slot /></button>' },
          ElIcon: { template: '<i><slot /></i>' },
        },
      },
    })
    try {
      expect(wrapper.find('.active-workspace-view').exists()).toBe(true)
      expect(wrapper.find('.onboarding').exists()).toBe(false)

      appStore.initialized = false
      await nextTick()

      expect(wrapper.find('.onboarding').exists()).toBe(false)
      expect(wrapper.find('.active-workspace-view').exists()).toBe(true)
      expect(viewUnmounted).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
    }

    // 2. 冷启动空库：初始 initialized 为 false 时仍正常展示欢迎引导页
    appStore.loading = false
    appStore.databaseHealthy = true
    appStore.initialized = false
    const coldWrapper = renderShell()
    try {
      expect(coldWrapper.find('.onboarding').exists()).toBe(true)
      expect(coldWrapper.find('router-view-stub').exists()).toBe(false)
    } finally {
      coldWrapper.unmount()
    }
  })

  it('shows unconfirmed dataRoot and enables open-logs in recovery dialog under LOCATION_UNCONFIRMED (A-02 & A-07)', async () => {
    setDesktopRuntime(true)
    const openDirSpy = vi.spyOn(backend, 'openDataDirectory').mockResolvedValue(undefined)
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    appStore.dataRoot = ''
    appStore.databaseHealthy = false
    appStore.initialized = false
    appStore.databaseErrorCode = 'LOCATION_UNCONFIRMED'
    appStore.databaseErrorSummary = '原数据目录待确认'
    appStore.startupLogPath = 'C:\\Users\\Teacher\\AppData\\Local\\TKup\\logs\\startup.jsonl'
    appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: false, canRescueRestore: false }

    const wrapper = renderShell()
    try {
      await nextTick()
      const dialog = wrapper.get('.el-dialog-stub[data-title="题库异常诊断与修复"]')
      expect(dialog.text()).toContain('未确认（原数据目录配置待核实）')
      expect(dialog.text()).not.toContain('尚未读取到数据目录')

      const openDataBtn = dialog.findAll('button').find((btn) => btn.text().includes('打开数据目录'))!
      expect(openDataBtn.attributes('disabled')).toBeDefined()

      const openLogsBtn = dialog.findAll('button').find((btn) => btn.text().includes('打开日志目录'))!
      expect(openLogsBtn.attributes('disabled')).toBeUndefined()
      await openLogsBtn.trigger('click')
      await flushPromises()
      expect(openDirSpy).toHaveBeenCalledWith('logs')

      const copyBtn = dialog.findAll('button').find((btn) => btn.text().includes('一键复制诊断信息'))!
      await copyBtn.trigger('click')
      await flushPromises()
      expect(writeText).toHaveBeenCalledWith(expect.stringContaining('数据目录：未确认（原数据目录配置待核实）'))
    } finally {
      openDirSpy.mockRestore()
      wrapper.unmount()
    }
  })

  it('keeps mounted settings/mini-program views intact during localized retrying and skips onboarding when recovering on non-home routes (A-09 & O-01)', async () => {
    setDesktopRuntime(true)
    const viewUnmounted = vi.fn()
    const SpyRouterView = defineComponent({
      name: 'RouterView',
      setup() {
        onUnmounted(viewUnmounted)
        return {}
      },
      template: '<div class="mounted-subview">小程序管理已挂载</div>',
    })

    // 1. O-01：慢启动页已发起检查更新（checkingUpdate = true）时，数据库异常落地不叠弹诊断弹窗
    appStore.loading = true
    appStore.checkingUpdate = true
    appStore.databaseHealthy = false
    appStore.initialized = false
    const wrapper = renderShell(SpyRouterView)
    try {
      appStore.loading = false
      await nextTick()
      expect(appStore.diagnosticDialogOpen).toBe(false)
      appStore.checkingUpdate = false
      await nextTick()
      expect(appStore.diagnosticDialogOpen).toBe(false)

      // 2. A-09：在降级态切到 /mini-program，点击重新加载（appStore.retrying = true 且 loading 保持 false）不卸载已挂载视图，
      // 恢复为空题库（initialized = false）时绝不用欢迎引导页覆盖当前小程序管理页
      const miniNav = wrapper.findAll('.topnav__item').find((btn) => btn.text().includes('小程序管理'))!
      await miniNav.trigger('click')
      route.path = '/mini-program'
      route.meta = { databaseAccess: 'partial' }
      await nextTick()
      expect(wrapper.find('.mounted-subview').exists()).toBe(true)

      appStore.retrying = true
      await nextTick()
      const bannerRetryBtn = wrapper
        .get('.database-alert-banner')
        .findAll('button')
        .find((btn) => btn.text().includes('重新加载'))!
      expect(bannerRetryBtn.attributes('disabled')).toBeDefined()
      expect(viewUnmounted).not.toHaveBeenCalled()

      appStore.retrying = false
      appStore.databaseHealthy = true
      appStore.initialized = false
      await nextTick()
      expect(wrapper.find('.onboarding').exists()).toBe(false)
      expect(wrapper.find('.mounted-subview').exists()).toBe(true)
      expect(viewUnmounted).not.toHaveBeenCalled()
    } finally {
      wrapper.unmount()
    }
  })

  it('resets RouteErrorBoundary when clicking primary nav redirects back to the same route (B-10)', async () => {
    let shouldCrash = true
    const ConditionalSettingsView = defineComponent({
      name: 'ConditionalSettingsView',
      setup() {
        return () => {
          if (shouldCrash) {
            throw new Error('常规设置页临时渲染异常')
          }
          return null
        }
      },
    })

    route.path = '/settings/general'
    route.fullPath = '/settings/general'
    // 模拟点击左侧“系统设置”(/settings) 重定向回 /settings/general，最终 fullPath 不变
    push.mockImplementation(async (target: string) => {
      if (target === '/settings') {
        route.path = '/settings/general'
        route.fullPath = '/settings/general'
      }
    })

    const wrapper = renderShell(ConditionalSettingsView)
    try {
      await nextTick()
      expect(wrapper.find('.route-error-boundary').exists()).toBe(true)
      expect(wrapper.get('.route-error-boundary').text()).toContain('常规设置页临时渲染异常')

      shouldCrash = false
      const settingsNav = wrapper.findAll('.topnav__item').find((btn) => btn.text().includes('系统设置'))!
      await settingsNav.trigger('click')
      await flushPromises()
      await nextTick()

      expect(push).toHaveBeenCalledWith('/settings')
      expect(wrapper.find('.route-error-boundary').exists()).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })
})

import { flushPromises, mount } from '@vue/test-utils'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from './App.vue'

const mocks = vi.hoisted(() => ({
  desktop: true,
  initialize: vi.fn(),
  initializeRecovery: vi.fn().mockResolvedValue(undefined),
  runAutomaticBackup: vi.fn().mockResolvedValue({ outcome: 'skipped', prunedCount: 0, warnings: [] }),
  checkAndStageAppUpdate: vi.fn().mockResolvedValue({ outcome: 'current', update: null }),
  checkOnlyAppUpdate: vi.fn().mockResolvedValue({ outcome: 'current', update: null }),
  setAvailableUpdate: vi.fn(),
  success: vi.fn(),
  warning: vi.fn(),
}))

const appStore = reactive({
  databaseHealthy: true,
  loading: false,
  availableUpdate: null as { currentVersion: string; version: string; date: string | null; notes: string } | null,
  initialize: mocks.initialize,
  setAvailableUpdate: (update: { currentVersion: string; version: string; date: string | null; notes: string } | null) => {
    appStore.availableUpdate = update
    mocks.setAvailableUpdate(update)
  },
})

vi.mock('./stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('./stores/paper', () => ({
  usePaperStore: () => ({ initializeRecovery: mocks.initializeRecovery }),
}))
vi.mock('./services/backend', () => ({
  isDesktopRuntime: () => mocks.desktop,
  backend: {
    runAutomaticBackup: mocks.runAutomaticBackup,
  },
}))
vi.mock('./services/appUpdateFlow', () => ({
  checkAndStageAppUpdate: mocks.checkAndStageAppUpdate,
  checkOnlyAppUpdate: mocks.checkOnlyAppUpdate,
}))
vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    success: mocks.success,
    warning: mocks.warning,
  },
}))

function mountApp() {
  return mount(App, {
    global: {
      stubs: {
        ElConfigProvider: { template: '<div><slot /></div>' },
        AppShell: true,
      },
    },
  })
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.clearAllMocks()
  mocks.desktop = true
  appStore.databaseHealthy = true
  appStore.availableUpdate = null
  mocks.initialize.mockResolvedValue(undefined)
  mocks.initializeRecovery.mockResolvedValue(undefined)
  mocks.runAutomaticBackup.mockResolvedValue({ outcome: 'skipped', prunedCount: 0, warnings: [] })
  mocks.checkAndStageAppUpdate.mockResolvedValue({ outcome: 'current', update: null })
  mocks.checkOnlyAppUpdate.mockResolvedValue({ outcome: 'current', update: null })
})

afterEach(() => {
  vi.useRealTimers()
})

describe('App.vue 更新生命线解耦与数据库恢复后置初始化回归测试', () => {
  it('启动数据库失败时在 1 秒后调用轻量 checkOnlyAppUpdate 立即点亮 availableUpdate（不发起后台整包下载），恢复健康后仅执行一次后置初始化', async () => {
    const updateInfo = {
      currentVersion: '0.1.112',
      version: '0.1.113',
      date: '2026-12-01T00:00:00Z',
      notes: '修复旧题库启动问题',
    }
    mocks.initialize.mockImplementationOnce(async () => {
      appStore.databaseHealthy = false
    })
    mocks.checkOnlyAppUpdate.mockResolvedValueOnce({ outcome: 'deferred', update: updateInfo })

    const wrapper = mountApp()
    try {
      await flushPromises()
      expect(mocks.initializeRecovery).not.toHaveBeenCalled()
      expect(mocks.runAutomaticBackup).not.toHaveBeenCalled()
      expect(mocks.checkOnlyAppUpdate).not.toHaveBeenCalled()
      expect(mocks.checkAndStageAppUpdate).not.toHaveBeenCalled()

      // 数据库异常时缩短至 1 秒调用轻量 checkOnlyAppUpdate，绝不触发静默整包下载
      await vi.advanceTimersByTimeAsync(1_000)
      await flushPromises()
      expect(mocks.checkOnlyAppUpdate).toHaveBeenCalledTimes(1)
      expect(mocks.checkAndStageAppUpdate).not.toHaveBeenCalled()
      expect(mocks.setAvailableUpdate).toHaveBeenCalledWith(updateInfo)
      expect(appStore.availableUpdate).toEqual(updateInfo)
      expect(mocks.initializeRecovery).not.toHaveBeenCalled()
      expect(mocks.runAutomaticBackup).not.toHaveBeenCalled()

      // 模拟用户点击“重新加载”后数据库恢复健康
      appStore.databaseHealthy = true
      await flushPromises()
      expect(mocks.initializeRecovery).toHaveBeenCalledTimes(1)
      expect(mocks.runAutomaticBackup).toHaveBeenCalledTimes(1)

      // 已调度过一次后台更新检查，恢复健康后不会重复调度
      await vi.advanceTimersByTimeAsync(10_000)
      expect(mocks.checkOnlyAppUpdate).toHaveBeenCalledTimes(1)
      expect(mocks.checkAndStageAppUpdate).not.toHaveBeenCalled()

      // 再次状态波动也不会重复执行后置初始化或后台更新
      appStore.databaseHealthy = false
      await flushPromises()
      appStore.databaseHealthy = true
      await flushPromises()
      await vi.advanceTimersByTimeAsync(10_000)
      expect(mocks.initializeRecovery).toHaveBeenCalledTimes(1)
      expect(mocks.runAutomaticBackup).toHaveBeenCalledTimes(1)
      expect(mocks.checkOnlyAppUpdate).toHaveBeenCalledTimes(1)
    } finally {
      wrapper.unmount()
    }
  })

  it('数据库健康启动时保持 8 秒延迟调用 checkAndStageAppUpdate，并在整包下载完成前通过 onUpdateDetected 先行写入 availableUpdate', async () => {
    const updateInfo = {
      currentVersion: '0.1.112',
      version: '0.1.114',
      date: '2026-12-02T00:00:00Z',
      notes: '常规功能升级',
    }
    let resolveStage!: (result: { outcome: 'staged'; update: typeof updateInfo }) => void
    mocks.checkAndStageAppUpdate.mockImplementationOnce((options?: { onUpdateDetected?: (u: typeof updateInfo | null) => void }) => {
      options?.onUpdateDetected?.(updateInfo)
      return new Promise((resolve) => {
        resolveStage = resolve
      })
    })

    const wrapper = mountApp()
    try {
      await flushPromises()
      expect(mocks.initializeRecovery).toHaveBeenCalledTimes(1)
      expect(mocks.runAutomaticBackup).toHaveBeenCalledTimes(1)

      await vi.advanceTimersByTimeAsync(7_999)
      expect(mocks.checkAndStageAppUpdate).not.toHaveBeenCalled()
      expect(mocks.checkOnlyAppUpdate).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(1)
      await flushPromises()
      expect(mocks.checkAndStageAppUpdate).toHaveBeenCalledTimes(1)
      expect(mocks.checkOnlyAppUpdate).not.toHaveBeenCalled()
      // 整包尚未下载完成时，前端已第一时间获知新版本
      expect(appStore.availableUpdate).toEqual(updateInfo)

      resolveStage({ outcome: 'staged', update: updateInfo })
      await flushPromises()
      expect(appStore.availableUpdate).toEqual(updateInfo)
    } finally {
      wrapper.unmount()
    }
  })

  it('组件卸载时清理未触发的自动更新定时器', async () => {
    const wrapper = mountApp()
    await flushPromises()
    expect(mocks.initializeRecovery).toHaveBeenCalledTimes(1)
    expect(mocks.runAutomaticBackup).toHaveBeenCalledTimes(1)

    wrapper.unmount()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(mocks.checkAndStageAppUpdate).not.toHaveBeenCalled()
  })

  it('index.html 不包含内联 <style> 以免触发 Tauri style-src nonce 拦截 canvas-editor 运行时样式', () => {
    const indexHtml = readFileSync(resolve(process.cwd(), 'index.html'), 'utf-8')
    expect(indexHtml).not.toMatch(/<style\b/i)
    expect(indexHtml).toContain('href="/theme-init.css"')
    const themeInitCss = readFileSync(resolve(process.cwd(), 'public/theme-init.css'), 'utf-8')
    expect(themeInitCss).toContain(':root[data-theme="dark"]')
  })
})

import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import DataManagementView from './DataManagementView.vue'
import type { DataMoveResult, RestoreResult } from '../types/domain'

const route = reactive<{ path: string; query: Record<string, string | undefined> }>({
  path: '/settings/backup',
  query: {},
})

const mocks = vi.hoisted(() => ({
  listBackups: vi.fn().mockResolvedValue([]),
  getSettings: vi.fn().mockResolvedValue({
    defaultExportDirectory: '',
    defaultTemplateId: null,
    exportFilenamePattern: '{title}_{date}',
    optionalConfirmations: true,
    recentUnusedDays: 90,
    recentAddedDays: 30,
    recentUsedDays: 30,
    recycleRetentionDays: 30,
    recyclePolicy: 'remind_only',
    automaticBackupEnabled: true,
    automaticBackupIntervalDays: 7,
    automaticBackupRetentionCount: 5,
  }),
  getLastRestoreResult: vi.fn().mockResolvedValue(null),
  acknowledgeRestoreResult: vi.fn().mockResolvedValue(undefined),
  getLastDataMoveResult: vi.fn().mockResolvedValue(null),
  acknowledgeDataMoveResult: vi.fn().mockResolvedValue(undefined),
  pickBackupFile: vi.fn().mockResolvedValue(null),
  prepareRestore: vi.fn(),
  cancelRestore: vi.fn().mockResolvedValue(undefined),
  openDataDirectory: vi.fn().mockResolvedValue(undefined),
  error: vi.fn(),
  success: vi.fn(),
  warning: vi.fn(),
  info: vi.fn(),
  push: vi.fn().mockResolvedValue(undefined),
  replace: vi.fn().mockResolvedValue(undefined),
  routeLeaveGuard: null as null | (() => Promise<boolean> | boolean),
  backupFormCanLeave: vi.fn().mockResolvedValue(true),
}))

const appStore = reactive({
  loading: false,
  dataRoot: 'C:\\OriginalData',
  databaseHealthy: true,
  databaseErrorCode: null as string | null,
  recoveryCapabilities: {
    canRetry: true,
    canOpenDataDir: true,
    canRescueRestore: true,
  },
  initialize: vi.fn(async () => {
    appStore.loading = true
    await Promise.resolve()
    appStore.loading = false
  }),
  refreshTaxonomy: vi.fn(async () => {
    appStore.dataRoot = 'D:\\MovedTKupData'
    return true
  }),
})

vi.mock('vue-router', () => ({
  useRoute: () => route,
  useRouter: () => ({ push: mocks.push, replace: mocks.replace }),
  onBeforeRouteLeave: (guard: () => Promise<boolean> | boolean) => {
    mocks.routeLeaveGuard = guard
  },
}))

vi.mock('../stores/app', () => ({
  useAppStore: () => appStore,
}))

vi.mock('../services/backend', () => ({
  isDesktopRuntime: () => true,
  backend: {
    listBackups: mocks.listBackups,
    getSettings: mocks.getSettings,
    getLastRestoreResult: mocks.getLastRestoreResult,
    acknowledgeRestoreResult: mocks.acknowledgeRestoreResult,
    getLastDataMoveResult: mocks.getLastDataMoveResult,
    acknowledgeDataMoveResult: mocks.acknowledgeDataMoveResult,
    pickBackupFile: mocks.pickBackupFile,
    prepareRestore: mocks.prepareRestore,
    cancelRestore: mocks.cancelRestore,
    openDataDirectory: mocks.openDataDirectory,
  },
}))

vi.mock('element-plus', async (importOriginal) => ({
  ...(await importOriginal<typeof import('element-plus')>()),
  ElMessage: {
    error: mocks.error,
    success: mocks.success,
    warning: mocks.warning,
    info: mocks.info,
  },
}))

function sampleMoveResult(): DataMoveResult {
  return {
    operationId: 'move-op-1',
    outcome: 'success',
    activeDataRoot: 'D:\\MovedTKupData',
    retainedDataRoot: 'C:\\OriginalData',
    copiedFileCount: 18,
    copiedByteSize: 4 * 1024 * 1024,
    durationMs: 1200,
    errorMessage: null,
    warnings: [],
  }
}

/** 模拟 AppShell.vue 中按 appStore.loading 条件渲染 router-view 的壳组件 */
const ShellHost = defineComponent({
  components: { DataManagementView },
  setup() {
    return { appStore }
  },
  template: `
    <div>
      <div v-if="appStore.loading" class="shell-loading-stub">加载中</div>
      <DataManagementView v-else />
    </div>
  `,
})

function mountInShell() {
  return mount(ShellHost, {
    global: {
      stubs: {
        AutomaticBackupSettingsForm: {
          template: '<div class="auto-backup-form-stub" />',
          methods: {
            canLeave: () => mocks.backupFormCanLeave(),
          },
        },
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
        ElDialog: true,
        ElDrawer: {
          props: ['modelValue'],
          template: '<div v-if="modelValue" class="el-drawer-stub"><slot /></div>',
        },
        ElTable: { template: '<div class="el-table-stub"><slot /></div>' },
        ElTableColumn: true,
        ElEmpty: true,
        ElProgress: true,
        ElIcon: true,
        ElTag: true,
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  route.path = '/settings/backup'
  route.query = {}
  appStore.loading = false
  appStore.dataRoot = 'C:\\OriginalData'
  appStore.databaseHealthy = true
  appStore.databaseErrorCode = null
  appStore.recoveryCapabilities = {
    canRetry: true,
    canOpenDataDir: true,
    canRescueRestore: true,
  }
  mocks.listBackups.mockResolvedValue([])
  mocks.getLastRestoreResult.mockResolvedValue(null)
  mocks.acknowledgeRestoreResult.mockResolvedValue(undefined)
  mocks.getLastDataMoveResult.mockResolvedValue(null)
  mocks.acknowledgeDataMoveResult.mockResolvedValue(undefined)
  mocks.pickBackupFile.mockResolvedValue(null)
  mocks.prepareRestore.mockReset()
  mocks.cancelRestore.mockResolvedValue(undefined)
  mocks.openDataDirectory.mockResolvedValue(undefined)
  mocks.routeLeaveGuard = null
  mocks.backupFormCanLeave.mockReset().mockResolvedValue(true)
})

afterEach(() => {
  vi.clearAllMocks()
})

describe('DataManagementView 数据迁移结果加载回归测试 (H4)', () => {
  it('存在未确认迁移结果时静默调用 refreshTaxonomy，不触发 initialize 导致视图卸载重挂载死循环，且可正常确认', async () => {
    const moveResult = sampleMoveResult()
    mocks.getLastDataMoveResult.mockResolvedValue(moveResult)

    const wrapper = mountInShell()
    try {
      await flushPromises()

      // 验证静默刷新，绝不调用 appStore.initialize() 或置 appStore.loading = true
      expect(appStore.initialize).not.toHaveBeenCalled()
      expect(appStore.refreshTaxonomy).toHaveBeenCalledTimes(1)
      expect(appStore.loading).toBe(false)
      expect(wrapper.find('.shell-loading-stub').exists()).toBe(false)
      // 仅挂载一次，不会出现无限卸载重挂载循环导致重复读取迁移结果
      expect(mocks.getLastDataMoveResult).toHaveBeenCalledTimes(1)
      expect(wrapper.text()).toContain('迁移成功')
      expect(wrapper.text()).toContain('D:\\MovedTKupData')

      // 用户点击“我知道了”可正常确认并返回空闲状态
      const ackButton = wrapper.findAll('button').find((button) => button.text().includes('我知道了'))
      expect(ackButton).toBeDefined()
      await ackButton!.trigger('click')
      await flushPromises()

      expect(mocks.acknowledgeDataMoveResult).toHaveBeenCalledWith('move-op-1')
      expect(wrapper.text()).not.toContain('迁移成功')
      expect(wrapper.find('.el-table-stub').exists()).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })

  it('在 refreshTaxonomy 等待期间页面卸载时安全退出，不弹出多余错误', async () => {
    let rejectRefresh!: (reason?: unknown) => void
    mocks.getLastDataMoveResult.mockResolvedValueOnce(sampleMoveResult())
    appStore.refreshTaxonomy.mockImplementationOnce(() => new Promise((_, reject) => {
      rejectRefresh = reject
    }))

    const wrapper = mountInShell()
    await flushPromises()
    expect(appStore.refreshTaxonomy).toHaveBeenCalledTimes(1)

    wrapper.unmount()
    rejectRefresh(new Error('late refresh failure'))
    await flushPromises()

    expect(mocks.error).not.toHaveBeenCalled()
  })

  it('在备份列表加载期间不锁死“创建备份”按钮并展示顶部概览摘要', async () => {
    let resolveBackups!: (value: unknown[]) => void
    mocks.listBackups.mockImplementationOnce(() => new Promise((resolve) => {
      resolveBackups = resolve
    }))

    const wrapper = mountInShell()
    try {
      await flushPromises()
      const createBtn = wrapper.findAll('button').find((button) => button.text().includes('创建备份'))
      expect(createBtn).toBeDefined()
      expect(createBtn!.attributes('disabled')).toBeUndefined()
      expect(wrapper.text()).toContain('C:\\OriginalData')
      expect(wrapper.text()).toContain('已开启 · 每 7 天 · 保留 5 份')
      resolveBackups([])
      await flushPromises()
    } finally {
      wrapper.unmount()
    }
  })

  it('delegates route leave check to open automatic backup form and blocks leaving when canLeave returns false (R-18)', async () => {
    const wrapper = mountInShell()
    try {
      await flushPromises()
      expect(typeof mocks.routeLeaveGuard).toBe('function')

      // 打开自动备份策略抽屉，使 AutomaticBackupSettingsForm 实例挂载
      const openBtn = wrapper.findAll('button').find((button) => button.text().includes('调整策略'))
      expect(openBtn).toBeDefined()
      await openBtn!.trigger('click')
      await flushPromises()
      expect(wrapper.find('.auto-backup-form-stub').exists()).toBe(true)

      // 表单存在未保存修改（canLeave 返回 false）：阻止离开
      mocks.backupFormCanLeave.mockResolvedValueOnce(false)
      await expect(mocks.routeLeaveGuard!()).resolves.toBe(false)
      expect(mocks.backupFormCanLeave).toHaveBeenCalledTimes(1)

      // 用户确认放弃修改或已保存（canLeave 返回 true）：允许离开
      mocks.backupFormCanLeave.mockResolvedValueOnce(true)
      await expect(mocks.routeLeaveGuard!()).resolves.toBe(true)
      expect(mocks.backupFormCanLeave).toHaveBeenCalledTimes(2)
    } finally {
      wrapper.unmount()
    }
  })

  it('enters rescue mode when database is unhealthy without querying backups/settings and allows restore preflight', async () => {
    appStore.databaseHealthy = false
    mocks.pickBackupFile.mockResolvedValueOnce('D:\\Backups\\rescue-2026.tqb')
    mocks.prepareRestore.mockResolvedValueOnce({
      restoreToken: 'rescue-token-1',
      sourceDisplayFilename: 'rescue-2026.tqb',
      currentDatabaseHealthy: false,
      currentSummary: null,
      incomingSummary: { questionCount: 120, paperCount: 6, templateCount: 2, resourceCount: 18 },
      archiveInspection: {
        archiveSha256Hex: 'a'.repeat(64),
        createdAt: Date.now(),
        payloadFileCount: 20,
        payloadByteSize: 2 * 1024 * 1024,
      },
      warnings: [],
    })

    const wrapper = mountInShell()
    try {
      await flushPromises()

      // 无库救援模式下绝不调用 listBackups / getSettings，且不弹错误红框
      expect(mocks.listBackups).not.toHaveBeenCalled()
      expect(mocks.getSettings).not.toHaveBeenCalled()
      expect(mocks.getLastRestoreResult).toHaveBeenCalledTimes(1)
      expect(mocks.error).not.toHaveBeenCalled()
      expect(wrapper.text()).toContain('安全救援恢复模式')

      // 需健康库的按钮全部禁用
      const buttonByText = (label: string) => wrapper.findAll('button').find((button) => button.text().includes(label))!
      expect(buttonByText('创建备份').attributes('disabled')).toBeDefined()
      expect(buttonByText('刷新').attributes('disabled')).toBeDefined()
      expect(buttonByText('自动备份').attributes('disabled')).toBeDefined()
      expect(buttonByText('数据位置').attributes('disabled')).toBeDefined()

      // “从文件恢复”与“打开备份目录”可用，且可走通恢复预检
      const restoreBtn = buttonByText('从文件恢复')
      expect(restoreBtn.attributes('disabled')).toBeUndefined()
      expect(buttonByText('打开备份目录').attributes('disabled')).toBeUndefined()

      await restoreBtn.trigger('click')
      await flushPromises()
      expect(mocks.pickBackupFile).toHaveBeenCalledTimes(1)
      expect(mocks.prepareRestore).toHaveBeenCalledWith('D:\\Backups\\rescue-2026.tqb')

      // 数据库恢复健康后自动刷新完整列表与自动备份策略
      appStore.databaseHealthy = true
      await flushPromises()
      expect(mocks.listBackups).toHaveBeenCalledTimes(1)
      expect(mocks.getSettings).toHaveBeenCalledTimes(1)
    } finally {
      wrapper.unmount()
    }
  })

  it('shows location-locked protection notice and disables restore when canRescueRestore is false', async () => {
    appStore.databaseHealthy = false
    appStore.recoveryCapabilities = { canRetry: false, canOpenDataDir: false, canRescueRestore: false }

    const wrapper = mountInShell()
    try {
      await flushPromises()
      expect(mocks.listBackups).not.toHaveBeenCalled()
      expect(mocks.getSettings).not.toHaveBeenCalled()
      expect(mocks.getLastRestoreResult).not.toHaveBeenCalled()
      expect(mocks.error).not.toHaveBeenCalled()

      expect(wrapper.text()).toContain('数据目录配置尚未确认（保护模式）')
      expect(wrapper.text()).not.toContain('您可以点击下方「从文件恢复」')

      const buttonByText = (label: string) => wrapper.findAll('button').find((button) => button.text().includes(label))!
      const restoreBtn = buttonByText('从文件恢复')
      expect(restoreBtn.attributes('disabled')).toBeDefined()
      expect(restoreBtn.classes()).not.toContain('el-button--primary')
      expect(buttonByText('打开备份目录').attributes('disabled')).toBeDefined()
    } finally {
      wrapper.unmount()
    }
  })

  it('gates ?panel=location drawer behind databaseHealthy and shows unconfirmed dataRoot when locked (A-02 & A-08)', async () => {
    appStore.databaseHealthy = false
    appStore.dataRoot = ''
    appStore.databaseErrorCode = 'LOCATION_UNCONFIRMED'
    appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: false, canRescueRestore: false }
    route.query = { panel: 'location' }

    const wrapper = mountInShell()
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('未确认（原数据目录配置待核实）')
      // 异常态即便携带 ?panel=location 也不允许打开数据位置抽屉
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(false)

      // 恢复健康且路由更新为 ?panel=location 时允许打开；再次跌入异常态时自动收起抽屉
      route.query = {}
      appStore.dataRoot = 'C:\\ConfirmedData'
      appStore.databaseErrorCode = null
      appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: true, canRescueRestore: true }
      appStore.databaseHealthy = true
      await flushPromises()

      route.query = { panel: 'location' }
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(true)

      appStore.databaseHealthy = false
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(false)
    } finally {
      wrapper.unmount()
    }
  })

  it('keeps user on rescue page after acknowledging failed restore receipt when database is unhealthy, and loads pending move receipt upon recovery (A-08)', async () => {
    appStore.databaseHealthy = false
    const rolledBackReceipt: RestoreResult = {
      operationId: 'restore-op-rollback',
      outcome: 'rolled_back',
      restoredDatabaseUuid: null,
      durationMs: 850,
      preRestoreBackupFilename: null,
      summary: null,
      errorMessage: '候选备份缺少受管资源，已回退原目录',
      warnings: [],
    }
    mocks.getLastRestoreResult.mockResolvedValueOnce(rolledBackReceipt).mockResolvedValue(null)
    mocks.getLastDataMoveResult.mockResolvedValueOnce(sampleMoveResult())

    const wrapper = mountInShell()
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('恢复失败，原数据已自动找回')
      // 救援模式下隐藏“返回题库”按钮，仅保留主按钮“我知道了，继续恢复”
      expect(wrapper.findAll('button').some((btn) => btn.text().includes('返回题库'))).toBe(false)
      const continueBtn = wrapper.findAll('button').find((btn) => btn.text().includes('我知道了，继续恢复'))
      expect(continueBtn).toBeDefined()

      await continueBtn!.trigger('click')
      await flushPromises()
      expect(mocks.acknowledgeRestoreResult).toHaveBeenCalledWith('restore-op-rollback')
      // 确认后留在当前救援恢复页，不跳转 /questions，也不在异常态查询迁移回执
      expect(mocks.push).not.toHaveBeenCalled()
      expect(mocks.getLastDataMoveResult).not.toHaveBeenCalled()
      expect(wrapper.text()).toContain('安全救援恢复模式')

      // 数据库恢复健康后自动补查未确认结果并展示迁移回执
      appStore.databaseHealthy = true
      await flushPromises()
      expect(mocks.getLastRestoreResult).toHaveBeenCalledTimes(2)
      expect(mocks.getLastDataMoveResult).toHaveBeenCalledTimes(1)
      expect(wrapper.text()).toContain('迁移成功')
    } finally {
      wrapper.unmount()
    }
  })

  it('strips ?panel=location when blocked or closed due to unhealthy database so subsequent /settings/data navigation reopens drawer (B-11)', async () => {
    mocks.replace.mockImplementation(async (target: { path: string; query: Record<string, string | undefined> }) => {
      route.path = target.path
      route.query = { ...target.query }
    })
    appStore.databaseHealthy = false
    route.query = { panel: 'location', from: 'diag' }

    const wrapper = mountInShell()
    try {
      await flushPromises()
      // 1. 异常态初始挂载携带 ?panel=location 时立即拦截并剥离 panel，保留其他 query 参数
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(false)
      expect(mocks.replace).toHaveBeenCalledWith({
        path: '/settings/backup',
        query: { from: 'diag' },
      })
      expect(route.query).toEqual({ from: 'diag' })

      // 2. 仍处于异常态时再次路由推送 ?panel=location 也会被拦截并剥离
      route.query = { panel: 'location' }
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(false)
      expect(route.query).toEqual({})

      // 3. 数据库恢复健康后再次跳转 /settings/data（重定向写入 ?panel=location），可正常触发 watch 打开抽屉
      appStore.databaseHealthy = true
      await flushPromises()
      route.query = { panel: 'location' }
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(true)

      // 4. 抽屉打开期间数据库转为异常态：自动关闭抽屉并同步清理 ?panel=location，再次恢复健康后仍可打开
      appStore.databaseHealthy = false
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(false)
      expect(route.query).toEqual({})

      appStore.databaseHealthy = true
      await flushPromises()
      route.query = { panel: 'location' }
      await flushPromises()
      expect(wrapper.find('.el-drawer-stub').exists()).toBe(true)
    } finally {
      wrapper.unmount()
    }
  })
})

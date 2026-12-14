import { flushPromises, mount } from '@vue/test-utils'
import { reactive } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SettingsView from './SettingsView.vue'
import type { AppSettings } from '../types/domain'
import { resetAppearanceForTest, setListDensity, setThemePreference } from '../utils/appearance'

const mocks = vi.hoisted(() => ({
  desktop: false,
  getSettings: vi.fn(),
  saveSettings: vi.fn(),
  listTemplates: vi.fn(),
  openDataDirectory: vi.fn(),
  checkAndOfferAppUpdate: vi.fn(),
  confirm: vi.fn(),
  push: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
}))
const appStore = reactive({
  appVersion: '0.1.85',
  dataRoot: 'C:/test/data',
  databaseHealthy: true,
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
  setAvailableUpdate: vi.fn((update) => {
    appStore.availableUpdate = update
  }),
})
vi.mock('../services/backend', () => ({ backend: mocks, isDesktopRuntime: () => mocks.desktop }))
vi.mock('../stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('../services/appUpdateFlow', () => ({ checkAndOfferAppUpdate: mocks.checkAndOfferAppUpdate }))
vi.mock('vue-router', () => ({ onBeforeRouteLeave: vi.fn(), useRouter: () => ({ push: mocks.push }) }))
vi.mock('element-plus', async (importOriginal) => ({
  ...await importOriginal<typeof import('element-plus')>(),
  ElMessage: { success: vi.fn(), error: mocks.error, warning: mocks.warning, info: vi.fn() },
  ElMessageBox: { confirm: mocks.confirm },
}))

const original: AppSettings = {
  defaultExportDirectory: 'C:/test/export', defaultTemplateId: 'template-original', exportFilenamePattern: '{title}_{date}',
  optionalConfirmations: true, recentUnusedDays: 90, recentAddedDays: 30, recentUsedDays: 30,
  recycleRetentionDays: 30, recyclePolicy: 'remind_only', automaticBackupEnabled: true,
  automaticBackupIntervalDays: 7, automaticBackupRetentionCount: 5,
}
function render(page: 'general' | 'backup' | 'maintenance' | 'about' = 'general') {
  return mount(SettingsView, {
    props: { page },
    global: {
      directives: { loading: () => undefined },
      stubs: {
        ElInput: { props: ['modelValue'], emits: ['update:modelValue'], template: '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />' },
        ElInputNumber: {
          props: ['modelValue', 'precision', 'stepStrictly', 'valueOnClear'],
          emits: ['update:modelValue'],
          template: '<input type="number" :value="modelValue" :data-precision="precision" :data-step-strictly="String(stepStrictly)" :data-value-on-clear="String(valueOnClear)" @input="$emit(\'update:modelValue\', $event.target.value === \'\' ? null : Number($event.target.value))" />',
        },
        ElButton: { props: ['disabled'], template: '<button :disabled="disabled"><slot /></button>' },
        ElSwitch: true, ElIcon: true,
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.desktop = false
  appStore.appVersion = '0.1.85'
  appStore.dataRoot = 'C:/test/data'
  appStore.databaseHealthy = true
  appStore.error = null
  appStore.databaseErrorCode = null
  appStore.databaseErrorSummary = null
  appStore.startupLogPath = null
  appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: true, canRescueRestore: true }
  appStore.availableUpdate = null
  appStore.checkingUpdate = false
  window.localStorage.clear()
  resetAppearanceForTest()
  mocks.getSettings.mockResolvedValue({ ...original })
  mocks.saveSettings.mockImplementation(async (settings: AppSettings) => settings)
  mocks.listTemplates.mockResolvedValue([])
  mocks.openDataDirectory.mockResolvedValue(undefined)
  mocks.checkAndOfferAppUpdate.mockResolvedValue({ outcome: 'current', update: null })
})

describe('merged settings', () => {
  it('preserves hidden legacy policies and other preferences when saving maintenance settings', async () => {
    const wrapper = render('maintenance')
    await flushPromises()
    await wrapper.get('[aria-label="回收站参考保留天数"]').setValue('60')
    mocks.getSettings.mockResolvedValue({ ...original, recyclePolicy: 'manual_only', optionalConfirmations: false, automaticBackupIntervalDays: 14 })
    await wrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
    await flushPromises()
    expect(mocks.saveSettings).toHaveBeenCalledWith({ ...original, recycleRetentionDays: 60, recyclePolicy: 'manual_only', optionalConfirmations: false, automaticBackupIntervalDays: 14 })
    wrapper.unmount()
  })

  it('preserves the latest template and backup choices when saving general settings', async () => {
    const wrapper = render()
    await flushPromises()
    await wrapper.get('#export-filename').setValue('{title}_新版')
    mocks.confirm.mockRejectedValueOnce('cancel')
    expect(await wrapper.vm.canLeave()).toBe(false)
    mocks.getSettings.mockResolvedValue({ ...original, defaultTemplateId: 'template-new', automaticBackupIntervalDays: 14 })
    await wrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
    await flushPromises()
    expect(mocks.saveSettings).toHaveBeenCalledWith({ ...original, defaultTemplateId: 'template-new', automaticBackupIntervalDays: 14, exportFilenamePattern: '{title}_新版' })
    expect(await wrapper.vm.canLeave()).toBe(true)
    wrapper.unmount()
  })

  it('saves only backup preferences from the embedded backup form', async () => {
    const wrapper = render('backup')
    await flushPromises()
    await wrapper.get('[aria-label="自动备份间隔天数"]').setValue('21')
    mocks.getSettings.mockResolvedValue({ ...original, defaultTemplateId: 'template-new', exportFilenamePattern: '{date}_{title}' })
    await wrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
    await flushPromises()
    expect(mocks.saveSettings).toHaveBeenCalledWith({ ...original, defaultTemplateId: 'template-new', exportFilenamePattern: '{date}_{title}', automaticBackupIntervalDays: 21 })
    wrapper.unmount()
  })

  it('supports keyboard ArrowLeft/ArrowRight navigation and roving tabindex on theme and density radio groups', async () => {
    setThemePreference('light')
    setListDensity('comfortable')
    const wrapper = render('general')
    try {
      await flushPromises()
      const themeRadios = wrapper.findAll('[role="radiogroup"][aria-label="外观主题"] [role="radio"]')
      expect(themeRadios).toHaveLength(3)
      expect(themeRadios.map((btn) => btn.attributes('tabindex'))).toEqual(['0', '-1', '-1'])
      expect(themeRadios.map((btn) => btn.attributes('aria-checked'))).toEqual(['true', 'false', 'false'])

      await themeRadios[0]!.trigger('keydown', { key: 'ArrowRight' })
      expect(themeRadios.map((btn) => btn.attributes('tabindex'))).toEqual(['-1', '0', '-1'])
      expect(themeRadios.map((btn) => btn.attributes('aria-checked'))).toEqual(['false', 'true', 'false'])

      await themeRadios[1]!.trigger('keydown', { key: 'ArrowLeft' })
      expect(themeRadios.map((btn) => btn.attributes('tabindex'))).toEqual(['0', '-1', '-1'])
      expect(themeRadios.map((btn) => btn.attributes('aria-checked'))).toEqual(['true', 'false', 'false'])

      const densityRadios = wrapper.findAll('[role="radiogroup"][aria-label="列表显示密度"] [role="radio"]')
      expect(densityRadios).toHaveLength(2)
      expect(densityRadios.map((btn) => btn.attributes('tabindex'))).toEqual(['0', '-1'])

      await densityRadios[0]!.trigger('keydown', { key: 'ArrowRight' })
      expect(densityRadios.map((btn) => btn.attributes('tabindex'))).toEqual(['-1', '0'])
      expect(densityRadios.map((btn) => btn.attributes('aria-checked'))).toEqual(['false', 'true'])

      // 带修饰键的快捷键组合不应触发单选切换
      for (const modifier of [{ altKey: true }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true }]) {
        await themeRadios[0]!.trigger('keydown', { key: 'ArrowRight', ...modifier })
        expect(themeRadios.map((btn) => btn.attributes('aria-checked'))).toEqual(['true', 'false', 'false'])
      }
    } finally {
      wrapper.unmount()
    }
  })

  it('allows saving export filename pattern when defaultExportDirectory is blank and inserts token chips', async () => {
    mocks.getSettings.mockResolvedValue({ ...original, defaultExportDirectory: '' })
    mocks.listTemplates.mockResolvedValue([{
      id: 'tpl-1',
      name: '标准考试试卷',
      fileName: '标准考试试卷.docx',
      fileSha256Hex: 'a'.repeat(64),
      fileByteSize: 4096,
      analysisStatus: 'ready',
      analysisSchemaVersion: 1,
      parserVersion: 'w1-opc-2',
      rowVersion: 1,
      createdAt: 1,
      updatedAt: 1,
      lastVerifiedAt: 1,
      isDefault: true,
      fileAvailable: true,
      regionConfigured: true,
      packageKind: 'document',
      anchors: [],
      diagnostics: [],
      builtinKey: 'standard_exam',
      layoutSummary: { paperLabel: 'B4(8K)', orientation: 'landscape', columnCount: 2, hasSideSeal: true },
    }])

    const wrapper = render('general')
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('标准考试试卷')
      expect(wrapper.text()).toContain('B4(8K) · 横向 · 2 栏 · 带密封线')

      await wrapper.get('#export-filename').setValue('期中_{title}')
      const dateChip = wrapper.findAll('.token-chip').find((chip) => chip.text().includes('{date}'))
      expect(dateChip).toBeDefined()
      await dateChip!.trigger('click')
      await wrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).toHaveBeenCalledWith(expect.objectContaining({
        defaultExportDirectory: '',
        exportFilenamePattern: '期中_{title}_{date}',
      }))
    } finally {
      wrapper.unmount()
    }
  })

  it('saves maintenance day windows while preserving hidden recentUnusedDays and exposes shortcut navigation', async () => {
    const wrapper = render('maintenance')
    try {
      await flushPromises()
      await wrapper.get('[aria-label="最近使用天数"]').setValue('45')
      mocks.getSettings.mockResolvedValue({ ...original, recentUnusedDays: 180 })
      await wrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).toHaveBeenCalledWith(expect.objectContaining({
        recentUnusedDays: 180,
        recentAddedDays: 30,
        recentUsedDays: 45,
        recycleRetentionDays: 30,
      }))
      const duplicateBtn = wrapper.findAll('button').find((button) => button.text() === '前往查重')
      expect(duplicateBtn).toBeDefined()
      await duplicateBtn!.trigger('click')
      expect(mocks.push).toHaveBeenCalledWith('/duplicate-check')
    } finally {
      wrapper.unmount()
    }
  })

  it('copies diagnostic summary from the about page', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    const wrapper = render('about')
    try {
      await flushPromises()
      const copyBtn = wrapper.findAll('button').find((button) => button.text().includes('复制诊断信息'))
      expect(copyBtn).toBeDefined()
      await copyBtn!.trigger('click')
      await flushPromises()
      expect(writeText).toHaveBeenCalledWith(expect.stringContaining('软件版本：v0.1.85'))
    } finally {
      wrapper.unmount()
    }
  })

  it('keeps about page operational during database errors with extended diagnostics, update button, and open-dir capability guard', async () => {
    mocks.desktop = true
    appStore.databaseHealthy = false
    appStore.databaseErrorCode = 'MIGRATION_FAILED'
    appStore.databaseErrorSummary = '本地题库版本升级失败，原文件已保留'
    appStore.error = 'SQLITE_BUSY: database is locked'
    appStore.startupLogPath = 'C:/test/data/logs/startup.log'
    appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: false, canRescueRestore: true }
    appStore.availableUpdate = {
      currentVersion: '0.1.85',
      version: '0.1.113',
      date: '2026-12-01T00:00:00Z',
      notes: '修复升级锁冲突',
    }
    mocks.checkAndOfferAppUpdate.mockResolvedValueOnce({ outcome: 'deferred', update: appStore.availableUpdate })
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    const wrapper = render('about')
    try {
      await flushPromises()
      // 关于软件页不请求 getSettings，绝不因库异常报错
      expect(mocks.getSettings).not.toHaveBeenCalled()
      expect(mocks.error).not.toHaveBeenCalled()
      expect(wrapper.text()).toContain('数据库异常')

      // 打开目录受 canOpenDataDir 限制，但打开日志目录始终可用且不受 canOpenDataDir 限制（A-07）
      const openDirBtn = wrapper.findAll('button').find((button) => button.text().trim() === '打开目录')!
      expect(openDirBtn.attributes('disabled')).toBeDefined()
      const openLogsBtn = wrapper.findAll('button').find((button) => button.text().includes('打开日志目录'))
      expect(openLogsBtn).toBeDefined()
      expect(openLogsBtn!.attributes('disabled')).toBeUndefined()
      await openLogsBtn!.trigger('click')
      await flushPromises()
      expect(mocks.openDataDirectory).toHaveBeenCalledWith('logs')

      // 复制诊断信息追加错误码、摘要、原始错误与启动日志路径
      const copyBtn = wrapper.findAll('button').find((button) => button.text().includes('复制诊断信息'))!
      await copyBtn.trigger('click')
      await flushPromises()
      const copied = writeText.mock.calls[0]?.[0] as string
      expect(copied).toContain('错误代码：MIGRATION_FAILED')
      expect(copied).toContain('错误摘要：本地题库版本升级失败，原文件已保留')
      expect(copied).toContain('错误详情：SQLITE_BUSY: database is locked')
      expect(copied).toContain('启动日志：C:/test/data/logs/startup.log')

      // 存在可用更新时显示“立即更新至 vX.Y.Z”并可触发手动更新流程
      const updateBtn = wrapper.findAll('button').find((button) => button.text().includes('立即更新至 v0.1.113'))
      expect(updateBtn).toBeDefined()
      expect(updateBtn!.attributes('disabled')).toBeUndefined()
      await updateBtn!.trigger('click')
      await flushPromises()
      expect(mocks.checkAndOfferAppUpdate).toHaveBeenCalledTimes(1)
      expect(appStore.availableUpdate?.version).toBe('0.1.113')
    } finally {
      wrapper.unmount()
    }
  })

  it('displays and copies explicit unconfirmed dataRoot label under LOCATION_UNCONFIRMED while keeping open-logs action enabled (A-02 & A-07)', async () => {
    mocks.desktop = true
    appStore.dataRoot = ''
    appStore.databaseHealthy = false
    appStore.databaseErrorCode = 'LOCATION_UNCONFIRMED'
    appStore.databaseErrorSummary = '原数据目录配置待核实，已阻止写入'
    appStore.startupLogPath = 'C:/Users/Test/AppData/Local/TKup/logs/startup.jsonl'
    appStore.recoveryCapabilities = { canRetry: true, canOpenDataDir: false, canRescueRestore: false }
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })

    const wrapper = render('about')
    try {
      await flushPromises()
      expect(wrapper.text()).toContain('未确认（原数据目录配置待核实）')
      expect(wrapper.text()).not.toContain('正在读取…')

      const copyBtn = wrapper.findAll('button').find((button) => button.text().includes('复制诊断信息'))!
      await copyBtn.trigger('click')
      await flushPromises()
      const copied = writeText.mock.calls[0]?.[0] as string
      expect(copied).toContain('数据目录：未确认（原数据目录配置待核实）')

      const openLogsBtn = wrapper.findAll('button').find((button) => button.text().includes('打开日志目录'))!
      expect(openLogsBtn.attributes('disabled')).toBeUndefined()
      await openLogsBtn.trigger('click')
      await flushPromises()
      expect(mocks.openDataDirectory).toHaveBeenCalledWith('logs')
    } finally {
      wrapper.unmount()
    }
  })

  it('enforces integer input props and rejects decimal/empty/out-of-range values on maintenance and backup pages (R-11)', async () => {
    const maintWrapper = render('maintenance')
    try {
      await flushPromises()
      const recentAddedInput = maintWrapper.get('[aria-label="最近新增天数"]')
      expect(recentAddedInput.attributes('data-precision')).toBe('0')
      expect(recentAddedInput.attributes('data-step-strictly')).toBe('true')
      expect(recentAddedInput.attributes('data-value-on-clear')).toBe('30')

      // 小数拦截
      await recentAddedInput.setValue('7.5')
      await maintWrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).not.toHaveBeenCalled()
      expect(mocks.warning).toHaveBeenCalledWith('最近新增天数必须是 1 到 3650 之间的整数')

      // 空值拦截
      mocks.warning.mockClear()
      await recentAddedInput.setValue('')
      await maintWrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).not.toHaveBeenCalled()
      expect(mocks.warning).toHaveBeenCalledWith('最近新增天数必须是 1 到 3650 之间的整数')
    } finally {
      maintWrapper.unmount()
    }

    const backupWrapper = render('backup')
    try {
      await flushPromises()
      const intervalInput = backupWrapper.get('[aria-label="自动备份间隔天数"]')
      const retentionInput = backupWrapper.get('[aria-label="自动备份保留数量"]')
      expect(intervalInput.attributes('data-precision')).toBe('0')
      expect(intervalInput.attributes('data-step-strictly')).toBe('true')
      expect(intervalInput.attributes('data-value-on-clear')).toBe('7')
      expect(retentionInput.attributes('data-value-on-clear')).toBe('5')

      mocks.warning.mockClear()
      await intervalInput.setValue('3.5')
      await backupWrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).not.toHaveBeenCalled()
      expect(mocks.warning).toHaveBeenCalledWith('自动备份间隔必须是 1 到 365 之间的整数天')

      mocks.warning.mockClear()
      await intervalInput.setValue('14')
      await retentionInput.setValue('')
      await backupWrapper.findAll('button').find((button) => button.text() === '保存设置')!.trigger('click')
      await flushPromises()
      expect(mocks.saveSettings).not.toHaveBeenCalled()
      expect(mocks.warning).toHaveBeenCalledWith('自动备份保留数量必须是 1 到 50 之间的整数份')
    } finally {
      backupWrapper.unmount()
    }
  })
})

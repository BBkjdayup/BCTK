import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  checkForAppUpdate: vi.fn(),
  downloadPendingAppUpdate: vi.fn(),
  hasDownloadedAppUpdate: vi.fn(),
  installDownloadedAppUpdate: vi.fn(),
  installPendingAppUpdate: vi.fn(),
  canCloseApplication: vi.fn(),
  confirm: vi.fn(),
  loadingService: vi.fn(),
  loadingClose: vi.fn(),
  loadingSetText: vi.fn(),
  success: vi.fn(),
}))

vi.mock('./appUpdater', () => ({
  checkForAppUpdate: mocks.checkForAppUpdate,
  downloadPendingAppUpdate: mocks.downloadPendingAppUpdate,
  hasDownloadedAppUpdate: mocks.hasDownloadedAppUpdate,
  installDownloadedAppUpdate: mocks.installDownloadedAppUpdate,
  installPendingAppUpdate: mocks.installPendingAppUpdate,
}))

vi.mock('./closeProtection', () => ({
  canCloseApplication: mocks.canCloseApplication,
}))

vi.mock('element-plus', () => ({
  ElLoading: { service: mocks.loadingService },
  ElMessage: { success: mocks.success },
  ElMessageBox: { confirm: mocks.confirm },
}))

const availableUpdate = {
  currentVersion: '0.1.87',
  version: '0.1.88',
  date: '2026-09-21T00:00:00Z',
  notes: '修复更新体验',
}

beforeEach(() => {
  vi.resetModules()
  vi.clearAllMocks()
  mocks.checkForAppUpdate.mockResolvedValue(null)
  mocks.downloadPendingAppUpdate.mockResolvedValue(undefined)
  mocks.hasDownloadedAppUpdate.mockReturnValue(false)
  mocks.installDownloadedAppUpdate.mockResolvedValue(undefined)
  mocks.installPendingAppUpdate.mockResolvedValue(undefined)
  mocks.canCloseApplication.mockResolvedValue(true)
  mocks.confirm.mockResolvedValue(undefined)
  mocks.loadingService.mockReturnValue({ close: mocks.loadingClose, setText: mocks.loadingSetText })
})

describe('app update flow', () => {
  it('stages an available update in the background without showing a prompt', async () => {
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    const { checkAndStageAppUpdate, installStagedAppUpdateOnClose } = await import('./appUpdateFlow')

    await expect(checkAndStageAppUpdate()).resolves.toEqual({ outcome: 'staged', update: availableUpdate })
    expect(mocks.downloadPendingAppUpdate).toHaveBeenCalledTimes(1)
    expect(mocks.confirm).not.toHaveBeenCalled()
    expect(mocks.canCloseApplication).not.toHaveBeenCalled()

    mocks.hasDownloadedAppUpdate.mockReturnValue(true)
    await expect(installStagedAppUpdateOnClose()).resolves.toBe(true)
    expect(mocks.installDownloadedAppUpdate).toHaveBeenCalledTimes(1)
  })

  it('lets normal closing continue when background download failed', async () => {
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    mocks.downloadPendingAppUpdate.mockRejectedValueOnce(new Error('network unavailable'))
    const { checkAndStageAppUpdate, installStagedAppUpdateOnClose } = await import('./appUpdateFlow')

    await expect(checkAndStageAppUpdate()).resolves.toEqual({ outcome: 'deferred', update: availableUpdate })
    await expect(installStagedAppUpdateOnClose()).resolves.toBe(false)
    expect(mocks.installDownloadedAppUpdate).not.toHaveBeenCalled()
  })

  it('keeps the Settings update action explicit and respects unsaved-work protection', async () => {
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    mocks.canCloseApplication.mockResolvedValue(false)
    const { checkAndOfferAppUpdate } = await import('./appUpdateFlow')

    await expect(checkAndOfferAppUpdate()).resolves.toEqual({ outcome: 'deferred', update: availableUpdate })
    expect(mocks.confirm).toHaveBeenCalledTimes(1)
    expect(mocks.canCloseApplication).toHaveBeenCalledTimes(1)
    expect(mocks.installPendingAppUpdate).not.toHaveBeenCalled()
  })

  it('honors a manual install requested while background staging is still running', async () => {
    let completeDownload!: () => void
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    mocks.downloadPendingAppUpdate.mockReturnValue(new Promise<void>((resolve) => {
      completeDownload = resolve
    }))
    const { checkAndStageAppUpdate, checkAndOfferAppUpdate } = await import('./appUpdateFlow')

    const background = checkAndStageAppUpdate()
    await vi.waitFor(() => expect(mocks.downloadPendingAppUpdate).toHaveBeenCalledTimes(1))
    const manual = checkAndOfferAppUpdate()
    expect(checkAndOfferAppUpdate()).toBe(manual)
    // 后台预下载仍在运行时，点击手动检查立即展示同步进度遮罩，不再无提示干等
    expect(mocks.loadingService).toHaveBeenCalledWith(expect.objectContaining({
      text: '正在同步后台更新进度…',
    }))
    expect(mocks.confirm).not.toHaveBeenCalled()

    completeDownload()
    await expect(background).resolves.toEqual({ outcome: 'staged', update: availableUpdate })
    await expect(manual).resolves.toEqual({ outcome: 'installing', update: availableUpdate })
    expect(mocks.loadingClose).toHaveBeenCalled()
    expect(mocks.confirm).toHaveBeenCalledTimes(1)
    expect(mocks.installPendingAppUpdate).toHaveBeenCalledTimes(1)
  })

  it('invokes onUpdateDetected immediately before background bundle download finishes (A-01)', async () => {
    let completeDownload!: () => void
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    mocks.downloadPendingAppUpdate.mockReturnValue(new Promise<void>((resolve) => {
      completeDownload = resolve
    }))
    const onUpdateDetected = vi.fn()
    const { checkAndStageAppUpdate } = await import('./appUpdateFlow')

    const background = checkAndStageAppUpdate({ onUpdateDetected })
    await vi.waitFor(() => expect(mocks.downloadPendingAppUpdate).toHaveBeenCalledTimes(1))
    expect(onUpdateDetected).toHaveBeenCalledTimes(1)
    expect(onUpdateDetected).toHaveBeenCalledWith(availableUpdate)

    completeDownload()
    await expect(background).resolves.toEqual({ outcome: 'staged', update: availableUpdate })
  })

  it('checks metadata only in checkOnlyAppUpdate without downloading or blocking manual checkAndOfferAppUpdate (A-01)', async () => {
    mocks.checkForAppUpdate.mockResolvedValue(availableUpdate)
    const { checkOnlyAppUpdate, checkAndOfferAppUpdate } = await import('./appUpdateFlow')

    await expect(checkOnlyAppUpdate()).resolves.toEqual({
      outcome: 'deferred',
      update: availableUpdate,
    })
    expect(mocks.downloadPendingAppUpdate).not.toHaveBeenCalled()

    // 紧接着用户手动点击“立即更新”零阻塞直达确认弹窗，无需同步等待遮罩
    let resolveConfirm!: () => void
    mocks.confirm.mockReturnValueOnce(new Promise<void>((resolve) => {
      resolveConfirm = resolve
    }))
    const manual = checkAndOfferAppUpdate()
    await vi.waitFor(() => expect(mocks.confirm).toHaveBeenCalledTimes(1))
    expect(mocks.loadingService).not.toHaveBeenCalledWith(expect.objectContaining({
      text: '正在同步后台更新进度…',
    }))

    resolveConfirm()
    await expect(manual).resolves.toEqual({ outcome: 'installing', update: availableUpdate })

    // 远端异常时 checkOnlyAppUpdate 安全吞错返回 deferred + null
    mocks.checkForAppUpdate.mockRejectedValueOnce(new Error('timeout'))
    await expect(checkOnlyAppUpdate()).resolves.toEqual({ outcome: 'deferred', update: null })
  })

  it('never throws from checkAndStageAppUpdate even when an in-flight manual check rejects', async () => {
    let rejectCheck!: (reason?: unknown) => void
    mocks.checkForAppUpdate.mockImplementationOnce(() => new Promise((_, reject) => {
      rejectCheck = reject
    }))
    const { checkAndStageAppUpdate, checkAndOfferAppUpdate } = await import('./appUpdateFlow')

    const manual = checkAndOfferAppUpdate()
    const background = checkAndStageAppUpdate()
    await vi.waitFor(() => expect(mocks.checkForAppUpdate).toHaveBeenCalledTimes(1))
    rejectCheck(new Error('update server offline'))

    await expect(manual).rejects.toThrow('update server offline')
    await expect(background).resolves.toEqual({ outcome: 'deferred', update: null })
  })
})

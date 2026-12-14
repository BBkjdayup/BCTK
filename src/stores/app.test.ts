import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { backend } from '../services/backend'
import { QUESTION_TYPES, type BootstrapData, type PaperItem, type Question, type QuestionType } from '../types/domain'
import { useAppStore } from './app'
import { configurePaperQuestionTypeOrder, normalizePaperItems } from './paper'

function bootstrap(questionCount: number): BootstrapData {
  return {
    initialized: true,
    dataRoot: 'C:\\TeacherData',
    subjects: [{
      id: 'subject-1',
      name: '计算机网络',
      sortOrder: 1,
      questionCount,
      chapters: [{
        id: 'chapter-1',
        subjectId: 'subject-1',
        name: '第一章',
        sortOrder: 1,
        questionCount,
      }],
    }],
    tags: [],
    questionTypes: [],
    pendingDraftCount: 0,
    databaseHealthy: true,
    appVersion: '0.1.0',
  }
}

describe('application taxonomy refresh', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
  })

  afterEach(() => {
    configurePaperQuestionTypeOrder(QUESTION_TYPES)
    vi.restoreAllMocks()
  })

  it('keeps a newer taxonomy snapshot when an older initialization finishes later', async () => {
    let finishOldRequest!: (value: BootstrapData) => void
    let finishNewRequest!: (value: BootstrapData) => void
    vi.spyOn(backend, 'initialize')
      .mockImplementationOnce(() => new Promise((resolve) => { finishOldRequest = resolve }))
      .mockImplementationOnce(() => new Promise((resolve) => { finishNewRequest = resolve }))
    const store = useAppStore()

    const oldRequest = store.initialize()
    const newRequest = store.refreshTaxonomy()
    finishNewRequest(bootstrap(2))
    await newRequest
    finishOldRequest(bootstrap(1))
    await oldRequest

    expect(store.questionCount).toBe(2)
    expect(store.subjects[0]?.chapters[0]?.questionCount).toBe(2)
    expect(store.loading).toBe(false)
  })

  it('preserves the last good snapshot when a background refresh fails', async () => {
    vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce(bootstrap(3))
      .mockRejectedValueOnce(new Error('temporary failure'))
    const store = useAppStore()
    await store.initialize()

    await expect(store.refreshTaxonomy()).resolves.toBe(false)

    expect(store.questionCount).toBe(3)
    expect(store.databaseHealthy).toBe(true)
    expect(store.error).toBeNull()
  })

  it('tracks bootstrapped state even after deleting the last empty subject flips initialized to false (P0-5)', async () => {
    const emptyBootstrap: BootstrapData = {
      ...bootstrap(0),
      initialized: false,
      subjects: [],
    }
    vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce(bootstrap(0))
      .mockResolvedValueOnce(emptyBootstrap)
    vi.spyOn(backend, 'deleteSubject').mockResolvedValueOnce()

    const store = useAppStore()
    expect(store.bootstrapped).toBe(false)

    await store.initialize()
    expect(store.bootstrapped).toBe(true)
    expect(store.initialized).toBe(true)

    await store.deleteSubject('subject-1')
    expect(store.initialized).toBe(false)
    expect(store.bootstrapped).toBe(true)
  })

  it('syncs custom question type ordering during cold-start bootstrap without mounting PaperBuilderView (P0-7)', async () => {
    const customBootstrap: BootstrapData = {
      ...bootstrap(1),
      questionTypes: [
        {
          code: 'custom_calc',
          name: '计算题',
          behavior: 'open_response',
          aliases: [],
          defaultOptions: [],
          isBuiltin: false,
          isEnabled: true,
          sortOrder: 10,
          questionCount: 0,
          paperItemCount: 0,
          createdAt: 1,
          updatedAt: 1,
        },
        {
          code: 'short_answer',
          name: '简答题',
          behavior: 'open_response',
          aliases: [],
          defaultOptions: [],
          isBuiltin: true,
          isEnabled: true,
          sortOrder: 20,
          questionCount: 0,
          paperItemCount: 0,
          createdAt: 1,
          updatedAt: 1,
        },
        {
          code: 'single_choice',
          name: '单选题',
          behavior: 'single_choice',
          aliases: [],
          defaultOptions: [],
          isBuiltin: true,
          isEnabled: true,
          sortOrder: 30,
          questionCount: 0,
          paperItemCount: 0,
          createdAt: 1,
          updatedAt: 1,
        },
      ],
    }
    vi.spyOn(backend, 'initialize').mockResolvedValueOnce(customBootstrap)
    const store = useAppStore()
    await store.initialize()

    const makeItem = (id: string, type: QuestionType, position: number): PaperItem => ({
      id,
      sourceQuestionId: id,
      position,
      snapshot: { id, type } as Question,
    })
    const normalized = normalizePaperItems([
      makeItem('q-single', 'single_choice', 0),
      makeItem('q-short', 'short_answer', 1),
      makeItem('q-calc', 'custom_calc', 2),
    ])
    expect(normalized.map((entry) => entry.sourceQuestionId)).toEqual(['q-calc', 'q-short', 'q-single'])
    expect(normalized.map((entry) => entry.position)).toEqual([0, 1, 2])
  })

  it('maps degraded bootstrap diagnostics, handles IPC startup errors without throwing, and clears errors on recovery', async () => {
    const store = useAppStore()
    vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce({
        ...bootstrap(0),
        initialized: false,
        subjects: [],
        databaseHealthy: false,
        databaseError: 'SQLITE_CORRUPT',
        databaseErrorCode: 'DB_CORRUPT',
        databaseErrorSummary: '本地题库损坏，已停止写入保护原数据',
        startupLogPath: 'C:\\TeacherData\\logs\\startup.log',
        recoveryCapabilities: { canRetry: true, canOpenDataDir: true, canRescueRestore: false },
      })
      .mockRejectedValueOnce(new Error('IPC channel closed'))
      .mockResolvedValueOnce(bootstrap(2))

    await store.initialize()
    expect(store.databaseHealthy).toBe(false)
    expect(store.databaseErrorCode).toBe('DB_CORRUPT')
    expect(store.databaseErrorSummary).toBe('本地题库损坏，已停止写入保护原数据')
    expect(store.startupLogPath).toBe('C:\\TeacherData\\logs\\startup.log')
    expect(store.recoveryCapabilities).toEqual({ canRetry: true, canOpenDataDir: true, canRescueRestore: false })

    store.openDiagnosticDialog()
    expect(store.diagnosticDialogOpen).toBe(true)

    // 极端 IPC 抛错时仍不向外抛未捕获异常，落入 STARTUP_FAILED 保守安全态（仅保留重试能力）
    await expect(store.initialize()).resolves.toBeUndefined()
    expect(store.databaseHealthy).toBe(false)
    expect(store.databaseErrorCode).toBe('STARTUP_FAILED')
    expect(store.databaseErrorSummary).toContain('原数据已受保护')
    expect(store.recoveryCapabilities).toEqual({ canRetry: true, canOpenDataDir: false, canRescueRestore: false })

    // 恢复健康后自动关闭诊断弹窗并清空所有错误字段
    await store.initialize()
    expect(store.databaseHealthy).toBe(true)
    expect(store.diagnosticDialogOpen).toBe(false)
    expect(store.error).toBeNull()
    expect(store.databaseErrorCode).toBeNull()
    expect(store.databaseErrorSummary).toBeNull()
    expect(store.startupLogPath).toBeNull()
  })

  it('refreshes latest backend error classification and capabilities when retryDatabase fails with a different error', async () => {
    const store = useAppStore()
    vi.spyOn(backend, 'retryDatabaseInitialize').mockRejectedValueOnce(new Error('migration 33 failed'))
    vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce({
        ...bootstrap(0),
        initialized: false,
        subjects: [],
        databaseHealthy: false,
        databaseError: 'database is locked',
        databaseErrorCode: 'DATABASE_LOCKED',
        databaseErrorSummary: '本地题库文件正被其他程序占用，请关闭可能占用文件的程序后点击重新加载。',
        startupLogPath: 'C:\\TeacherData\\logs\\startup-1.jsonl',
        recoveryCapabilities: { canRetry: true, canOpenDataDir: true, canRescueRestore: true },
      })
      .mockResolvedValueOnce({
        ...bootstrap(0),
        initialized: false,
        subjects: [],
        databaseHealthy: false,
        databaseError: 'database migration failed: migration 33',
        databaseErrorCode: 'MIGRATION_FAILED',
        databaseErrorSummary: '本地题库版本升级校验未通过，原有题库文件完好未受损。建议先检查软件更新以获取修复版本。',
        startupLogPath: 'C:\\TeacherData\\logs\\startup-2.jsonl',
        recoveryCapabilities: { canRetry: false, canOpenDataDir: false, canRescueRestore: false },
      })

    await store.initialize()
    expect(store.databaseErrorCode).toBe('DATABASE_LOCKED')

    await store.retryDatabase()
    expect(store.loading).toBe(false)
    expect(store.retrying).toBe(false)
    expect(store.databaseHealthy).toBe(false)
    expect(store.databaseErrorCode).toBe('MIGRATION_FAILED')
    expect(store.databaseErrorSummary).toContain('版本升级校验未通过')
    expect(store.startupLogPath).toBe('C:\\TeacherData\\logs\\startup-2.jsonl')
    expect(store.recoveryCapabilities).toEqual({ canRetry: false, canOpenDataDir: false, canRescueRestore: false })
  })

  it('sets retrying without flipping loading to true when retryDatabase runs after initial bootstrap (A-09)', async () => {
    const store = useAppStore()
    let resolveRetry!: () => void
    vi.spyOn(backend, 'retryDatabaseInitialize').mockImplementationOnce(
      () => new Promise<void>((resolve) => { resolveRetry = resolve }),
    )
    vi.spyOn(backend, 'initialize')
      .mockResolvedValueOnce({
        ...bootstrap(0),
        initialized: false,
        subjects: [],
        databaseHealthy: false,
        databaseError: 'database is locked',
        databaseErrorCode: 'DATABASE_LOCKED',
        databaseErrorSummary: '题库被短暂占用',
      })
      .mockResolvedValueOnce(bootstrap(2))

    await store.initialize()
    expect(store.bootstrapped).toBe(true)
    expect(store.loading).toBe(false)
    expect(store.retrying).toBe(false)

    const retryTask = store.retryDatabase()
    expect(store.retrying).toBe(true)
    expect(store.loading).toBe(false)

    resolveRetry()
    await retryTask
    expect(store.retrying).toBe(false)
    expect(store.loading).toBe(false)
    expect(store.databaseHealthy).toBe(true)
  })
})

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { QUESTION_TYPES, type BootstrapData, type Paper, type PaperItem, type Question, type QuestionType } from '../types/domain'
import { useAppStore } from './app'
import {
  configurePaperQuestionTypeOrder,
  movePaperItemWithinType,
  normalizePaperItems,
  reorderPaperItemsWithinType,
  usePaperStore,
} from './paper'

const mocks = vi.hoisted(() => ({ initialize: vi.fn(), savePaper: vi.fn(), confirm: vi.fn(), getPaper: vi.fn(), copyPaper: vi.fn(),
  listPapers: vi.fn(),
  getPaperRecovery: vi.fn(), savePaperRecovery: vi.fn(), clearPaperRecovery: vi.fn() }))

vi.mock('../services/backend', () => ({
  backend: mocks,
}))

vi.mock('element-plus', () => ({
  ElMessageBox: { confirm: mocks.confirm },
  ElMessage: { error: vi.fn(), warning: vi.fn() },
}))

function question(id: string, type: QuestionType): Question {
  const content = { schemaVersion: 1 as const, html: `<p>${id}</p>`, plainText: id }
  return {
    id,
    type,
    stem: content,
    options: [],
    answer: content,
    explanation: content,
    subjectId: 'subject',
    chapterId: 'chapter',
    subjectName: '学科',
    chapterName: '章节',
    tags: [],
    resourceRefs: [],
    lastUsedAt: null,
    deletedAt: null,
    createdAt: 1,
    updatedAt: 1,
    contentVersion: 1,
  }
}

function item(id: string, type: QuestionType, position: number): PaperItem {
  return { id: `item-${id}`, sourceQuestionId: id, position, snapshot: question(id, type) }
}

describe('paper item ordering', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    configurePaperQuestionTypeOrder(QUESTION_TYPES)
    mocks.initialize.mockReset()
    mocks.savePaper.mockReset()
    mocks.listPapers.mockReset()
    mocks.confirm.mockReset()
    mocks.getPaperRecovery.mockResolvedValue(null)
    mocks.clearPaperRecovery.mockResolvedValue(undefined)
    mocks.savePaperRecovery.mockImplementation(async (paper: Paper) => ({ paper, revision: crypto.randomUUID(), autosavedAt: 10 }))
  })

  afterEach(() => {
    configurePaperQuestionTypeOrder(QUESTION_TYPES)
  })

  it('cancel preserves the title, selected questions and layout when starting another paper', async () => {
    const store = usePaperStore()
    store.current.title = '不能丢失'
    store.addQuestions([question('q1', 'single_choice')])
    mocks.confirm.mockRejectedValueOnce('close')
    const before = JSON.stringify(store.current)
    expect(await store.newPaper()).toBe(false)
    expect(JSON.stringify(store.current)).toBe(before)
  })

  it('discard starts a clean new paper and removes only its recovery checkpoint', async () => {
    const store = usePaperStore()
    await store.initializeRecovery()
    store.current.title = '可放弃'
    await store.checkpoint()
    mocks.confirm.mockRejectedValueOnce('cancel')
    expect(await store.newPaper()).toBe(true)
    expect(store.current.title).toBe('未命名试卷')
    expect(store.isDirty).toBe(false)
    expect(mocks.clearPaperRecovery).toHaveBeenCalled()
  })

  it('clears only the owned checkpoint when an edit is undone during its write', async () => {
    const store = usePaperStore()
    await store.initializeRecovery()
    let release!: () => void
    const saving = new Promise<void>(resolve => {release = resolve})
    const initial = store.current.title
    mocks.savePaperRecovery.mockImplementationOnce(async paper => {
      await saving
      return {paper, revision:'undone', autosavedAt:1}
    })
    store.current.title = '已撤销'
    const pending = store.checkpoint()
    await Promise.resolve()
    store.current.title = initial
    const clean = store.checkpoint()
    release()
    await Promise.all([pending, clean])
    expect(store.isDirty).toBe(false)
    expect(mocks.clearPaperRecovery).toHaveBeenCalledWith('undone')
    expect(store.recoverySavedAt).toBeNull()
  })

  it('save failure cancels replacement and native close', async () => {
    const store = usePaperStore()
    store.current.title = '写盘失败仍保留'
    mocks.confirm.mockResolvedValue(undefined)
    mocks.savePaper.mockRejectedValue(new Error('disk full'))
    expect(await store.newPaper()).toBe(false)
    expect(await store.prepareToClose()).toBe(false)
    expect(store.current.title).toBe('写盘失败仍保留')
  })

  it('saves successfully before starting a new paper', async () => {
    const store = usePaperStore()
    store.current.title = '先保存'
    mocks.confirm.mockResolvedValueOnce(undefined)
    mocks.savePaper.mockImplementation(async (paper: Paper) => ({ ...paper, rowVersion: 1 }))
    expect(await store.newPaper()).toBe(true)
    expect(mocks.savePaper.mock.calls[0]![0].title).toBe('先保存')
    expect(store.current.title).toBe('未命名试卷')
  })

  it('cancel never opens or creates the requested history copy', async () => {
    const store = usePaperStore()
    store.current.title = '当前试卷'
    mocks.confirm.mockRejectedValue('close')
    expect(await store.loadPaper('other')).toBeNull()
    expect(await store.copyAndLoad('other', 1)).toBeNull()
    expect(mocks.getPaper).not.toHaveBeenCalled()
    expect(mocks.copyPaper).not.toHaveBeenCalled()
  })

  it('retains edits made while the next history paper is loading', async () => {
    const store = usePaperStore()
    const target = JSON.parse(JSON.stringify(store.current)) as Paper
    target.id = 'another-paper'
    let finish!: (paper: Paper) => void
    mocks.getPaper.mockImplementationOnce(() => new Promise<Paper>((resolve) => { finish = resolve }))
    const loading = store.loadPaper(target.id)
    await Promise.resolve()
    await Promise.resolve()
    store.current.title = '等待载入时的修改'
    finish(target)
    expect(await loading).toBeNull()
    expect(store.current.title).toBe('等待载入时的修改')
  })

  it('keeps the working copy when opening the next paper fails', async () => {
    const store = usePaperStore()
    store.current.title = '仍要保留'
    mocks.confirm.mockRejectedValueOnce('cancel')
    mocks.getPaper.mockRejectedValueOnce(new Error('read failed'))
    await expect(store.loadPaper('missing')).rejects.toThrow('read failed')
    expect(store.current.title).toBe('仍要保留')
    expect(store.isDirty).toBe(true)
  })

  it('restores a checkpoint as an unsaved draft without overwriting the old history row', async () => {
    const previous = usePaperStore()
    previous.current.title = '异常退出前的试卷'
    previous.addQuestions([question('q1', 'single_choice')])
    const original = JSON.parse(JSON.stringify(previous.current)) as Paper
    mocks.getPaperRecovery.mockResolvedValue({ paper: original, revision: 'old-checkpoint', autosavedAt: 1 })
    setActivePinia(createPinia())
    const store = usePaperStore()
    await store.initializeRecovery()
    expect(await store.recoverPaper()).toBe(true)
    expect(store.current.id).not.toBe(original.id)
    expect(store.current.title).toBe(original.title)
    expect(store.current.items[0]!.snapshot).toEqual(original.items[0]!.snapshot)
    expect(store.current.rowVersion).toBe(0)
    expect(store.isDirty).toBe(true)
  })

  it('keeps edits made while a save request is pending and merges the saved row version', async () => {
    let finishSave!: (paper: Paper) => void
    mocks.savePaper.mockImplementationOnce(() => new Promise<Paper>((resolve) => {
      finishSave = resolve
    }))
    const store = usePaperStore()
    store.current.title = '保存开始时的标题'
    const pending = store.save('draft')
    const sent = mocks.savePaper.mock.calls[0]?.[0] as Paper

    store.current.title = '等待保存时继续修改的标题'
    store.addQuestions([question('latest-question', 'single_choice')])
    finishSave({
      ...sent,
      rowVersion: 3,
      updatedAt: sent.updatedAt + 100,
      lastSavedAt: sent.updatedAt + 100,
    })

    await pending
    expect(store.current.title).toBe('等待保存时继续修改的标题')
    expect(store.current.items.map((entry) => entry.sourceQuestionId)).toEqual(['latest-question'])
    expect(store.current.rowVersion).toBe(3)
    expect(store.current.lastSavedAt).toBe(sent.updatedAt + 100)
  })

  it('uses QUESTION_TYPES order, preserves within-type order and reindexes continuously', () => {
    const ordered = normalizePaperItems([
      item('short-1', 'short_answer', 0),
      item('single-1', 'single_choice', 1),
      item('case-1', 'case_analysis', 2),
      item('single-2', 'single_choice', 3),
      item('multi-1', 'multiple_choice', 4),
    ])

    expect(ordered.map((entry) => entry.sourceQuestionId)).toEqual([
      'single-1', 'single-2', 'multi-1', 'short-1', 'case-1',
    ])
    expect(ordered.map((entry) => entry.position)).toEqual([0, 1, 2, 3, 4])
  })

  it('normalizes numbering immediately after adding interleaved question types', () => {
    const store = usePaperStore()

    expect(store.current.generationConfig).toBeNull()

    store.addQuestions([
      question('short-1', 'short_answer'),
      question('single-1', 'single_choice'),
      question('multi-1', 'multiple_choice'),
      question('single-2', 'single_choice'),
    ])

    expect(store.current.items.map((entry) => entry.sourceQuestionId)).toEqual([
      'single-1', 'single-2', 'multi-1', 'short-1',
    ])
    expect(store.current.items.map((entry) => entry.position)).toEqual([0, 1, 2, 3])
  })

  it('adds more than ten questions offline and still excludes duplicates', () => {
    const store = usePaperStore()
    const candidates = Array.from({ length: 12 }, (_, index) => (
      question(`single-${index + 1}`, 'single_choice')
    ))

    expect(store.addQuestions(candidates)).toBe(12)
    expect(store.current.items).toHaveLength(12)
    expect(store.addQuestions([...candidates, question('single-13', 'single_choice')])).toBe(1)
    expect(store.current.items).toHaveLength(13)
  })

  it('moves only inside the same question type and respects both boundaries', () => {
    const source = normalizePaperItems([
      item('single-1', 'single_choice', 0),
      item('single-2', 'single_choice', 1),
      item('multi-1', 'multiple_choice', 2),
      item('multi-2', 'multiple_choice', 3),
    ])

    const moved = movePaperItemWithinType(source, 'item-single-2', -1)
    expect(moved.moved).toBe(true)
    expect(moved.items.map((entry) => entry.sourceQuestionId)).toEqual([
      'single-2', 'single-1', 'multi-1', 'multi-2',
    ])
    expect(moved.items.map((entry) => entry.position)).toEqual([0, 1, 2, 3])

    const firstMultiple = movePaperItemWithinType(moved.items, 'item-multi-1', -1)
    const lastSingle = movePaperItemWithinType(moved.items, 'item-single-1', 1)
    expect(firstMultiple.moved).toBe(false)
    expect(lastSingle.moved).toBe(false)
    expect(firstMultiple.items.map((entry) => entry.sourceQuestionId)).toEqual(
      moved.items.map((entry) => entry.sourceQuestionId),
    )
  })

  it('applies a dragged order only inside its question type', () => {
    const source = normalizePaperItems([
      item('single-1', 'single_choice', 0),
      item('single-2', 'single_choice', 1),
      item('single-3', 'single_choice', 2),
      item('multi-1', 'multiple_choice', 3),
    ])

    const reordered = reorderPaperItemsWithinType(source, 'single_choice', [
      'item-single-3',
      'item-single-1',
      'item-single-2',
    ])
    expect(reordered.moved).toBe(true)
    expect(reordered.items.map((entry) => entry.sourceQuestionId)).toEqual([
      'single-3', 'single-1', 'single-2', 'multi-1',
    ])
    expect(reordered.items.map((entry) => entry.position)).toEqual([0, 1, 2, 3])

    const invalid = reorderPaperItemsWithinType(source, 'single_choice', [
      'item-single-3',
      'item-single-1',
    ])
    expect(invalid.moved).toBe(false)
    expect(invalid.items.map((entry) => entry.sourceQuestionId)).toEqual([
      'single-1', 'single-2', 'single-3', 'multi-1',
    ])
  })

  it('guards loadPapers and loadAllPapers against stale out-of-order responses and errors (L3)', async () => {
    const store = usePaperStore()
    let resolveFirst!: (value: { items: Array<{ id: string; title: string }>; total: number; page: number; pageSize: number }) => void
    let resolveSecond!: (value: { items: Array<{ id: string; title: string }>; total: number; page: number; pageSize: number }) => void
    let rejectStale!: (reason?: unknown) => void

    mocks.listPapers
      .mockImplementationOnce(() => new Promise((resolve) => { resolveFirst = resolve }))
      .mockImplementationOnce(() => new Promise((resolve) => { resolveSecond = resolve }))

    const firstCall = store.loadPapers({ keyword: '旧查询', status: 'all', page: 1, pageSize: 20 })
    const secondCall = store.loadAllPapers({ keyword: '新查询', status: 'all', page: 1, pageSize: 20 })
    expect(store.historyLoading).toBe(true)

    // 较晚发起的第二次请求先返回（fetchAllPaperSummaries 固定按 pageSize=100 校验分页响应）
    resolveSecond({ items: [{ id: 'p-new', title: '最新试卷' }], total: 1, page: 1, pageSize: 100 })
    await secondCall
    expect(store.papers.map((entry) => entry.id)).toEqual(['p-new'])
    expect(store.historyTotal).toBe(1)
    expect(store.historyLoading).toBe(false)

    // 第一次慢请求迟到返回，不得覆盖最新结果
    resolveFirst({ items: [{ id: 'p-old', title: '过期试卷' }], total: 99, page: 1, pageSize: 20 })
    await firstCall
    expect(store.papers.map((entry) => entry.id)).toEqual(['p-new'])
    expect(store.historyTotal).toBe(1)

    // 慢请求迟到失败时不得覆写 error，也不得提前将仍在运行的最新请求 loading 置为 false
    mocks.listPapers
      .mockImplementationOnce(() => new Promise((_, reject) => { rejectStale = reject }))
      .mockImplementationOnce(() => new Promise((resolve) => { resolveSecond = resolve }))
    const failedOld = store.loadPapers({ keyword: '失败旧请求', status: 'all', page: 1, pageSize: 20 })
    const activeNew = store.loadPapers({ keyword: '进行中新请求', status: 'all', page: 1, pageSize: 20 })

    rejectStale(new Error('stale timeout'))
    await expect(failedOld).rejects.toThrow('stale timeout')
    expect(store.error).toBeNull()
    expect(store.historyLoading).toBe(true)

    resolveSecond({ items: [{ id: 'p-final', title: '最终试卷' }], total: 1, page: 1, pageSize: 20 })
    await activeNew
    expect(store.papers.map((entry) => entry.id)).toEqual(['p-final'])
    expect(store.historyLoading).toBe(false)
    expect(store.error).toBeNull()
  })

  it('sets transitioning during discardPendingRecovery to prevent re-entry and concurrent recovery (L8)', async () => {
    const previous = usePaperStore()
    previous.current.title = '待丢弃草稿'
    const original = JSON.parse(JSON.stringify(previous.current)) as Paper
    mocks.getPaperRecovery.mockResolvedValueOnce({
      paper: original,
      revision: 'rev-to-discard',
      autosavedAt: 1,
    })

    setActivePinia(createPinia())
    const store = usePaperStore()
    await store.initializeRecovery()
    expect(store.pendingRecovery?.revision).toBe('rev-to-discard')

    let resolveConfirm!: () => void
    let resolveClear!: () => void
    mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))
    mocks.clearPaperRecovery.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveClear = resolve }))

    // 确认弹窗挂起期间 transitioning 必须为 true，拦截双按钮重入与并发 recoverPaper
    const discarding = store.discardPendingRecovery()
    expect(store.transitioning).toBe(true)
    await store.discardPendingRecovery()
    expect(await store.recoverPaper()).toBe(false)
    expect(mocks.confirm).toHaveBeenCalledTimes(1)

    // 确认后在 clearPaperRecovery 异步清理期间仍保持 transitioning = true
    resolveConfirm()
    await Promise.resolve()
    await Promise.resolve()
    expect(store.transitioning).toBe(true)
    expect(mocks.clearPaperRecovery).toHaveBeenCalledWith('rev-to-discard')
    expect(await store.recoverPaper()).toBe(false)

    // 当前工作区有新修改时，丢弃完成并复位 transitioning 后应正常落盘新检查点
    store.current.title = '丢弃旧草稿后的新试卷'
    resolveClear()
    await discarding

    expect(store.transitioning).toBe(false)
    expect(store.pendingRecovery).toBeNull()
    expect(mocks.savePaperRecovery).toHaveBeenCalledTimes(1)
    expect(mocks.savePaperRecovery.mock.calls[0]![0].title).toBe('丢弃旧草稿后的新试卷')
  })

  it('resets transitioning when discardPendingRecovery is cancelled or fails (L8)', async () => {
    const previous = usePaperStore()
    const original = JSON.parse(JSON.stringify(previous.current)) as Paper
    mocks.getPaperRecovery.mockResolvedValueOnce({
      paper: original,
      revision: 'rev-keep',
      autosavedAt: 1,
    })

    setActivePinia(createPinia())
    const store = usePaperStore()
    await store.initializeRecovery()

    // 取消确认：复位 transitioning 且保留 pendingRecovery
    mocks.confirm.mockRejectedValueOnce('cancel')
    await store.discardPendingRecovery()
    expect(store.transitioning).toBe(false)
    expect(store.pendingRecovery?.revision).toBe('rev-keep')
    expect(mocks.clearPaperRecovery).not.toHaveBeenCalled()

    // 清理抛错：复位 transitioning 且保留 pendingRecovery
    mocks.confirm.mockResolvedValueOnce(undefined)
    mocks.clearPaperRecovery.mockRejectedValueOnce(new Error('sqlite locked'))
    await expect(store.discardPendingRecovery()).rejects.toThrow('sqlite locked')
    expect(store.transitioning).toBe(false)
    expect(store.pendingRecovery?.revision).toBe('rev-keep')
  })

  it('catches trailing checkpoint failure after discardPendingRecovery clears the old draft (P2-4)', async () => {
    const previous = usePaperStore()
    const original = JSON.parse(JSON.stringify(previous.current)) as Paper
    mocks.getPaperRecovery.mockResolvedValueOnce({
      paper: original,
      revision: 'rev-discard-ok',
      autosavedAt: 1,
    })

    setActivePinia(createPinia())
    const store = usePaperStore()
    await store.initializeRecovery()
    store.current.title = '已有未保存新编辑'

    mocks.confirm.mockResolvedValueOnce(undefined)
    mocks.clearPaperRecovery.mockResolvedValueOnce(undefined)
    mocks.savePaperRecovery.mockRejectedValueOnce(new Error('checkpoint disk full'))

    await expect(store.discardPendingRecovery()).resolves.toBeUndefined()
    expect(store.pendingRecovery).toBeNull()
    expect(store.transitioning).toBe(false)
    expect(store.recoveryError).toContain('checkpoint disk full')
  })

  it('keeps sessionSequence unchanged across archive fork save and increments only on real paper switches or recovery (P0-6)', async () => {
    const store = usePaperStore()
    expect(store.sessionSequence).toBe(0)

    store.current.title = '已归档初版'
    store.addQuestions([question('q1', 'single_choice')])
    mocks.savePaper.mockImplementation(async (paper: Paper) => ({ ...paper, rowVersion: paper.rowVersion + 1 }))
    const archived = await store.save('saved')
    expect(store.sessionSequence).toBe(0)

    // 修改已保存试卷再次另存会触发 fork 换 ID，但属于同一编辑会话，sessionSequence 不得递增
    store.current.title = '排版预览另存新版'
    const forked = await store.save('saved')
    expect(forked.id).not.toBe(archived.id)
    expect(store.current.id).toBe(forked.id)
    expect(store.sessionSequence).toBe(0)

    // 真正切换新试卷 / 加载历史卷 / 恢复草稿时递增 sessionSequence
    expect(await store.newPaper()).toBe(true)
    expect(store.sessionSequence).toBe(1)

    mocks.getPaper.mockResolvedValueOnce({ ...forked, id: 'loaded-paper' })
    expect(await store.loadPaper('loaded-paper')).not.toBeNull()
    expect(store.sessionSequence).toBe(2)

    mocks.copyPaper.mockResolvedValueOnce({ ...forked, id: 'copied-paper' })
    expect(await store.copyAndLoad('loaded-paper', 1)).not.toBeNull()
    expect(store.sessionSequence).toBe(3)

    // 取消切换时不递增
    store.current.title = '待取消切换'
    mocks.confirm.mockRejectedValueOnce('close')
    expect(await store.newPaper()).toBe(false)
    expect(store.sessionSequence).toBe(3)

    // 恢复草稿时递增
    const recoveredSeed = JSON.parse(JSON.stringify(forked)) as Paper
    mocks.getPaperRecovery.mockResolvedValueOnce({ paper: recoveredSeed, revision: 'rev-recover', autosavedAt: 2 })
    await store.initializeRecovery()
    mocks.confirm.mockRejectedValueOnce('cancel')
    expect(await store.recoverPaper()).toBe(true)
    expect(store.sessionSequence).toBe(4)
  })

  it('applies custom question type order immediately after cold-start bootstrap without mounting PaperBuilderView (P0-7)', async () => {
    const bootstrapData: BootstrapData = {
      initialized: true,
      dataRoot: 'C:\\TeacherData',
      subjects: [],
      tags: [],
      questionTypes: [
        {
          code: 'short_answer',
          name: '简答题',
          behavior: 'open_response',
          aliases: [],
          defaultOptions: [],
          isBuiltin: true,
          isEnabled: true,
          sortOrder: 10,
          questionCount: 0,
          paperItemCount: 0,
          createdAt: 1,
          updatedAt: 1,
        },
        {
          code: 'custom_proof',
          name: '证明题',
          behavior: 'open_response',
          aliases: [],
          defaultOptions: [],
          isBuiltin: false,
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
      pendingDraftCount: 0,
      databaseHealthy: true,
      appVersion: '0.1.0',
    }
    mocks.initialize.mockResolvedValueOnce(bootstrapData)

    await useAppStore().initialize()
    const normalized = normalizePaperItems([
      item('s1', 'single_choice', 0),
      item('p1', 'custom_proof', 1),
      item('a1', 'short_answer', 2),
    ])
    expect(normalized.map((entry) => entry.sourceQuestionId)).toEqual(['a1', 'p1', 's1'])
    expect(normalized.map((entry) => entry.position)).toEqual([0, 1, 2])
  })
})

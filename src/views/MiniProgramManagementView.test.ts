import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { reactive } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ElMessage } from 'element-plus'
import MiniProgramManagementView from './MiniProgramManagementView.vue'
import { useMiniProgramCloudStore } from '../stores/miniProgramCloud'
import { useMiniProgramStore } from '../stores/miniProgram'

const mocks = vi.hoisted(() => ({ desktop: true, request: vi.fn(), login: vi.fn(), logout: vi.fn(), listPapers: vi.fn(), getPaper: vi.fn(), confirm: vi.fn() }))
const appStore = reactive({ questionTypes: [] as unknown[], databaseHealthy: true })
vi.mock('../services/miniProgramCloud', () => ({ miniCloud: mocks }))
vi.mock('../services/backend', () => ({ backend: mocks, isDesktopRuntime: () => mocks.desktop }))
vi.mock('../stores/app', () => ({ useAppStore: () => appStore }))
vi.mock('element-plus', async original => ({
  ...await original<typeof import('element-plus')>(),
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: vi.fn() },
  ElMessageBox: { confirm: mocks.confirm },
}))

const publication = (paperId = 'remote') => ({ paperId, title: '另一台电脑发布的试卷', questionCount: 5, paperRowVersion: 2, published: true, publishedAt: Date.now() })
let active = [publication()]
let history = [{ ...publication('old'), title: '旧的撤回记录', published: false }]
let members: Array<Record<string, unknown>> = []
let wrapper: VueWrapper | undefined
const state = () => ({ title: '我的题库', settings: { quota: 10, usedQuota: 0, serviceStarts: '2020-01-01', serviceEnds: '2099-12-31', paused: false }, publications: active, invites: [], members })

beforeEach(() => {
  vi.clearAllMocks()
  mocks.desktop = true
  appStore.databaseHealthy = true
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  setActivePinia(createPinia())
  active = [publication()]; history = [{ ...publication('old'), title: '旧的撤回记录', published: false }]
  members = []
  mocks.login.mockResolvedValue({ id: 'teacher', username: 'teacher' })
  mocks.confirm.mockResolvedValue('confirm')
  mocks.listPapers.mockResolvedValue({ items: [], total: 0, page: 1, pageSize: 500 })
  mocks.request.mockImplementation(async (method: string, path: string, body?: { page: number; pageSize: number; keyword: string }) => {
    if (method === 'GET') return state()
    if (method === 'DELETE' && path.startsWith('/members/')) { members = members.filter(m => m.id !== path.slice('/members/'.length)); return { ok: true } }
    if (method === 'DELETE') { history.unshift(...active.map(p => ({ ...p, published: false }))); active = []; return { ok: true } }
    if (path === '/publications/search' && body) {
      const found = history.filter(p => p.title.includes(body.keyword))
      return { items: found.slice((body.page - 1) * body.pageSize, body.page * body.pageSize), total: found.length, page: body.page, pageSize: body.pageSize }
    }
    throw new Error('Unexpected request')
  })
})
afterEach(() => { wrapper?.unmount(); wrapper = undefined; vi.unstubAllGlobals() })

async function render() {
  await useMiniProgramCloudStore().login('teacher', 'synthetic-only')
  wrapper = mount(MiniProgramManagementView, { global: { stubs: { QuestionStemSummary: true } } })
  await flushPromises()
  return wrapper
}
async function showHistory(view: VueWrapper) {
  await view.get('input[type="radio"][value="withdrawn"]').setValue()
  await new Promise(resolve => setTimeout(resolve, 230))
  await flushPromises()
}

it('withdraws a cloud-only row and hides it by default while keeping it searchable in history', async () => {
  const view = await render()
  expect(view.text()).toContain('另一台电脑发布的试卷')
  expect(view.text()).toContain('本机无原稿')
  expect(view.text()).not.toContain('旧的撤回记录')
  expect(mocks.request.mock.calls.some(call => call[1] === '/publications/search')).toBe(false)
  await view.findAll('button').find(button => button.text() === '取消公开')!.trigger('click')
  await flushPromises()
  expect(mocks.request).toHaveBeenCalledWith('DELETE', '/publications/remote')
  expect(mocks.getPaper).not.toHaveBeenCalled()
  expect(view.text()).not.toContain('另一台电脑发布的试卷')
  await showHistory(view)
  expect(view.text()).toContain('另一台电脑发布的试卷')
  expect(view.text()).toContain('旧的撤回记录')
  expect(view.findAll('button').some(button => button.text() === '取消公开')).toBe(false)
})

it('offers both update and withdrawal when the local original is newer', async () => {
  mocks.listPapers.mockResolvedValue({ items: [{ id: 'remote', title: '本机改名', questionCount: 6, rowVersion: 3, updatedAt: Date.now(), status: 'saved' }], total: 1, page: 1, pageSize: 500 })
  const view = await render()
  expect(view.findAll('tr.el-table__row')).toHaveLength(1)
  expect(view.text()).toContain('本机名称：本机改名')
  const buttons = view.findAll('button').map(button => button.text())
  expect(buttons).toContain('更新公开'); expect(buttons).toContain('取消公开')
  await view.findAll('button').find(button => button.text() === '取消公开')!.trigger('click')
  await flushPromises()
  expect(view.text()).toContain('本机改名'); expect(view.text()).toContain('未公开')
})

it('requests a second history page instead of loading all withdrawn records into the table', async () => {
  history = Array.from({ length: 25 }, (_, i) => ({ ...publication(`old-${i}`), title: `历史试卷-${i}`, published: false }))
  const view = await render(); await showHistory(view)
  expect(view.findAll('tr.el-table__row')).toHaveLength(20)
  await view.get('button.btn-next').trigger('click')
  await new Promise(resolve => setTimeout(resolve, 230)); await flushPromises()
  expect(mocks.request).toHaveBeenLastCalledWith('POST', '/publications/search', { published: false, keyword: '', page: 2, pageSize: 20 })
  expect(view.findAll('tr.el-table__row')).toHaveLength(5)
  expect(view.text()).toContain('历史试卷-24')
})

it('still shows remote publications if the local paper database cannot be read', async () => {
  mocks.listPapers.mockRejectedValue(new Error('Local database unavailable'))
  const view = await render()
  expect(view.text()).toContain('另一台电脑发布的试卷')
  expect(view.findAll('button').find(button => button.text() === '取消公开')!.attributes('disabled')).toBeUndefined()
})

it('keeps expired authorized members out of pending review and lets the owner remove them', async () => {
  members = [{ id: 'expired-member', name: '过期学员', account: 'student-id', inviteId: 'invite',
    status: 'active', accessStatus: 'expired', countedInCycle: false,
    requestedAt: Date.now(), joinedAt: Date.now(), stoppedAt: null, reason: null }]
  const view = await render()
  await view.findAll('button').find(button => button.text() === '成员审核')!.trigger('click')
  await flushPromises()
  expect(view.text()).toContain('待审核 0')
  expect(view.findAll('tr.el-table__row')).toHaveLength(0)
  await view.get('input[type="radio"][value="active"]').setValue()
  await new Promise(resolve => setTimeout(resolve, 230)); await flushPromises()
  expect(view.text()).toContain('过期学员')
  expect(view.text()).toContain('套餐已到期')
  expect(view.findAll('button').some(button => button.text() === '驳回')).toBe(false)
  await view.findAll('button').find(button => button.text() === '移除')!.trigger('click')
  await flushPromises()
  expect(mocks.confirm).toHaveBeenCalled()
  expect(mocks.request).toHaveBeenCalledWith('DELETE', '/members/expired-member')
  expect(view.text()).not.toContain('过期学员')
})

it('catches invalid demo member submission and warns instead of throwing unhandled error (L5)', async () => {
  mocks.desktop = false
  const demoStore = useMiniProgramStore()
  const invite = demoStore.createInvite({ label: '测试邀请码', validDays: 7 })
  wrapper = mount(MiniProgramManagementView, { global: { stubs: { QuestionStemSummary: true } } })
  await flushPromises()

  const state = (wrapper.vm as unknown as {
    $: {
      setupState: {
        memberForm: { name: string; account: string; inviteId: string }
        memberDialogOpen: boolean
        saveMember: () => void
      }
    }
  }).$.setupState

  state.memberDialogOpen = true
  state.memberForm.inviteId = invite.id
  state.memberForm.name = '   '
  state.memberForm.account = ''

  expect(() => state.saveMember()).not.toThrow()
  expect(ElMessage.warning).toHaveBeenCalledWith('请填写学员姓名和账号。')
  expect(ElMessage.success).not.toHaveBeenCalled()
  expect(state.memberDialogOpen).toBe(true)
})

it('aborts destructive withdraw after unmount even if confirmation resolves late (P2-6)', async () => {
  let resolveConfirm!: () => void
  mocks.confirm.mockImplementationOnce(() => new Promise<void>((resolve) => { resolveConfirm = resolve }))
  const view = await render()
  const withdrawBtn = view.findAll('button').find((button) => button.text() === '取消公开')!
  const pending = withdrawBtn.trigger('click')
  await flushPromises()
  expect(mocks.confirm).toHaveBeenCalledTimes(1)

  view.unmount()
  wrapper = undefined
  resolveConfirm()
  await pending
  await flushPromises()
  expect(mocks.request.mock.calls.some((call) => call[0] === 'DELETE')).toBe(false)
})

it('skips local paper reads silently when database is unhealthy and reloads once healthy again', async () => {
  appStore.databaseHealthy = false
  mocks.listPapers.mockResolvedValue({ items: [{ id: 'local-1', title: '本机恢复后的试卷', questionCount: 3, rowVersion: 1, updatedAt: Date.now(), status: 'saved' }], total: 1, page: 1, pageSize: 500 })

  const view = await render()
  expect(mocks.listPapers).not.toHaveBeenCalled()
  expect(ElMessage.error).not.toHaveBeenCalled()
  expect(view.text()).toContain('另一台电脑发布的试卷')

  // 数据库恢复健康后自动拉取本机试卷
  appStore.databaseHealthy = true
  await flushPromises()
  expect(mocks.listPapers).toHaveBeenCalledTimes(1)
  expect(view.text()).toContain('本机恢复后的试卷')
})

it('queues a follow-up reload when databaseHealthy flips to true while initial refreshCloud is still in flight (A-09)', async () => {
  appStore.databaseHealthy = false
  mocks.listPapers.mockResolvedValue({
    items: [{
      id: 'local-after-inflight',
      title: '云刷新在途恢复的本机试卷',
      questionCount: 4,
      rowVersion: 1,
      updatedAt: Date.now(),
      status: 'saved',
    }],
    total: 1,
    page: 1,
    pageSize: 500,
  })

  await useMiniProgramCloudStore().login('teacher', 'synthetic-only')
  let resolveSlowCloudRefresh!: () => void
  let getCount = 0
  mocks.request.mockImplementation(async (method: string) => {
    if (method === 'GET') {
      getCount += 1
      if (getCount === 1) {
        await new Promise<void>((resolve) => {
          resolveSlowCloudRefresh = resolve
        })
      }
      return state()
    }
    throw new Error('Unexpected request')
  })

  wrapper = mount(MiniProgramManagementView, { global: { stubs: { QuestionStemSummary: true } } })
  await Promise.resolve()
  // 首次挂载时 databaseHealthy 为 false 且 refreshCloud 仍在途（papersLoading === true）
  expect(mocks.listPapers).not.toHaveBeenCalled()

  // 在 refreshCloud 完成前，数据库通过重新加载恢复健康
  appStore.databaseHealthy = true
  await Promise.resolve()
  expect(mocks.listPapers).not.toHaveBeenCalled()

  // 首个在途批次完成后，pendingPapersReload 自动补偿再跑一次加载本机试卷
  resolveSlowCloudRefresh()
  await flushPromises()
  expect(mocks.listPapers).toHaveBeenCalledTimes(1)
  expect(wrapper.text()).toContain('云刷新在途恢复的本机试卷')
})

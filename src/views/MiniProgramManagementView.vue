<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, reactive, ref, shallowRef, watch } from 'vue'
import { ElMessage } from 'element-plus'
import {
  Check,
  CopyDocument,
  DataBoard,
  Delete,
  Document,
  Key,
  Link,
  Plus,
  Refresh,
  SwitchButton,
  User,
  View,
} from '@element-plus/icons-vue'
import MiniLearningReport from '../components/MiniLearningReport.vue'
import QuestionStemSummary from '../components/QuestionStemSummary.vue'
import SupportContactDialog from '../components/SupportContactDialog.vue'
import miniProgramCode from '../assets/miniprogram-code.jpg'
import { useConfirmedAction } from '../composables/useConfirmedAction'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { backend, isDesktopRuntime } from '../services/backend'
import { useAppStore } from '../stores/app'
import { useMiniProgramCloudStore } from '../stores/miniProgramCloud'
import { errorMessage } from '../services/errors'
import type { useMiniProgramStore } from '../stores/miniProgram'
import type { Paper, PaperSummary } from '../types/domain'
import type { MiniProgramMember, MiniProgramMemberStatus, MiniProgramPublication } from '../types/miniProgram'
import { readAllPages } from '../utils/boundedPages'
import { formatDate, formatDateTime as formatZhDateTime } from '../utils/formatters'
import { currentPublicationRows, publicationActions, publicationRow, type PublicationRow } from '../utils/miniProgramPublicationRows'

type Section = 'papers' | 'invites' | 'members' | 'plan' | 'learning'
type MemberFilter = 'all' | MiniProgramMemberStatus

type DemoMiniProgramStore = ReturnType<typeof useMiniProgramStore>
type MiniProgramViewStore = ReturnType<typeof useMiniProgramCloudStore> | DemoMiniProgramStore

const live = isDesktopRuntime()
const appStore = useAppStore()
const databaseHealthy = computed(() => appStore.databaseHealthy !== false)
const cloudStore = useMiniProgramCloudStore()
const demoStore = shallowRef<DemoMiniProgramStore | null>(null)
const lifecycle = useLifecycleGuard()
onBeforeUnmount(() => {
  cloudStore.cancelPublication()
})

/** 仅在浏览器预览模式下按需动态加载演示 Store，确保桌面正式包 0 字节包含预览代码 */
async function ensureDemoStore(): Promise<DemoMiniProgramStore> {
  if (demoStore.value) return demoStore.value
  if (__BROWSER_PREVIEW__) {
    const { useMiniProgramStore } = await import('../stores/miniProgram')
    const store = useMiniProgramStore()
    if (lifecycle.isActive()) demoStore.value = store
    return store
  }
  throw new Error('无法连接软件服务，请重新打开软件。')
}

async function resolveStore(): Promise<MiniProgramViewStore> {
  return live ? cloudStore : ensureDemoStore()
}

if (!live && __BROWSER_PREVIEW__) {
  void ensureDemoStore()
}

const miniStore = computed<MiniProgramViewStore>(() => (live ? cloudStore : (demoStore.value ?? cloudStore)))
const authForm = reactive({ account: '', password: '', register: false })
const authBusy = ref(false)
const cloudError = ref('')
const supportOpen = ref(false)
const supportRefreshing = ref(false)
const miniProgramCodeOpen = ref(false)
async function refreshAuthorization() {
  if (!lifecycle.isActive() || supportRefreshing.value || !cloudStore.user) return
  supportRefreshing.value = true
  try { await cloudStore.refresh(); if (!lifecycle.isActive()) return; cloudError.value = ''; ElMessage.success('授权状态已刷新') }
  catch (reason) { if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '授权状态刷新失败')) }
  finally { supportRefreshing.value = false }
}
async function connectAccount() {
  if (!lifecycle.isActive() || authBusy.value) return
  authBusy.value = true
  cloudError.value = ''
  try { await cloudStore.login(authForm.account, authForm.password, authForm.register) }
  catch (reason) { if (lifecycle.isActive()) cloudError.value = errorMessage(reason, '登录未完成') }
  finally { authForm.password = ''; authBusy.value = false }
}
async function refreshCloud() {
  if (!lifecycle.isActive() || !live || !cloudStore.user) return
  try { await cloudStore.refresh(); if (!lifecycle.isActive()) return; cloudError.value = ''; if (paperFilter.value === 'withdrawn') await loadWithdrawn() }
  catch (reason) { if (lifecycle.isActive()) cloudError.value = errorMessage(reason, '服务状态读取失败') }
}
async function signOut() {
  if (!lifecycle.isActive()) return
  try { await cloudStore.logout() }
  catch (reason) { if (lifecycle.isActive()) ElMessage.warning(errorMessage(reason, '已退出本机账号，服务端退出暂未确认')) }
}
const actionBusy = ref(false)
const { runConfirmed } = useConfirmedAction({ busy: actionBusy, lifecycle })
async function perform(action: () => unknown | Promise<unknown>, message: string) {
  if (!lifecycle.isActive() || actionBusy.value) return false
  actionBusy.value = true
  try { await action(); if (!lifecycle.isActive()) return false; ElMessage.success(message); return true }
  catch (reason) { if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '操作未完成')); return false }
  finally { actionBusy.value = false }
}
const activeSection = ref<Section>('papers')
const papers = ref<PaperSummary[]>([])
const papersLoading = ref(false)
const paperKeyword = ref('')
const paperFilter = ref<'current' | 'withdrawn'>('current')
const paperPage = ref(1)
const paperPageSize = 20
const withdrawn = ref<MiniProgramPublication[]>([])
const withdrawnTotal = ref(0)
const withdrawnLoading = ref(false)
const withdrawnError = ref('')
const memberFilter = ref<MemberFilter>('pending')
const memberKeyword = ref(''), inviteKeyword = ref('')
const inviteFilter = ref('all')
const memberPage = ref(1), invitePage = ref(1), countedPage = ref(1)
const managementPageSize = 20
const managementError = ref('')
const previewOpen = ref(false)
const previewLoading = ref(false)
const previewPaper = ref<Paper | null>(null)
const inviteDialogOpen = ref(false)
const memberDialogOpen = ref(false)
const inviteForm = reactive({ label: '', validDays: 30 })
const memberForm = reactive({ name: '', account: '', inviteId: '' })

const sections: Array<{ id: Section; label: string; icon: typeof Document }> = [
  { id: 'papers', label: '发布试卷', icon: Document },
  { id: 'invites', label: '邀请码', icon: Link },
  { id: 'members', label: '成员审核', icon: User },
  { id: 'learning', label: '学习情况', icon: DataBoard },
  { id: 'plan', label: '名额与授权', icon: Key },
]

function toBoundary(value: string, endOfDay = false) {
  if (!value) return null
  const timestamp = new Date(`${value}T${endOfDay ? '23:59:59.999' : '00:00:00'}`).getTime()
  return Number.isFinite(timestamp) ? timestamp : null
}

const serviceStatus = computed(() => {
  const settings = miniStore.value.settings
  if (settings.freeQuota === 1) return { label: '使用中', type: 'success' as const }
  if (settings.paused) return { label: '已暂停', type: 'warning' as const }
  const starts = toBoundary(settings.serviceStarts)
  const ends = toBoundary(settings.serviceEnds, true)
  if (!starts || !ends || ends < starts) return { label: '未配置', type: 'info' as const }
  const now = Date.now()
  if (now < starts) return { label: '未开始', type: 'info' as const }
  if (now > ends) return { label: '已到期', type: 'danger' as const }
  return { label: '使用中', type: 'success' as const }
})

const serviceAvailable = computed(() => serviceStatus.value.label === '使用中')
const quotaPercent = computed(() => miniStore.value.settings.quota
  ? Math.min(100, Math.round((miniStore.value.usedQuota / miniStore.value.settings.quota) * 100))
  : 0)
const pendingCount = computed(() => live ? cloudStore.pendingCount : miniStore.value.members.filter((member) => member.status === 'pending').length)
const servicePeriodLabel = computed(() => {
  const settings = miniStore.value.settings
  if (settings.freeQuota === 1) {
    const paid = settings.paidStatus
    const ending = settings.paidServiceEnds
    return paid === 'active' && ending ? `免费名额永久有效 · 付费名额至 ${ending}` : '免费名额永久有效'
  }
  const starts = settings.serviceStarts || '未设置'
  const ends = settings.serviceEnds || '未设置'
  return `${starts} 至 ${ends}`
})

const currentRows = computed(() => currentPublicationRows(papers.value, miniStore.value.publications, paperKeyword.value))
const demoWithdrawn = computed(() => miniStore.value.publications.filter(p => p.published === false)
  .map(p => publicationRow(papers.value.find(local => local.id === p.paperId) ?? null, p))
  .filter(row => row.title.toLocaleLowerCase('zh-CN').includes(paperKeyword.value.trim().toLocaleLowerCase('zh-CN')))
  .sort((a, b) => b.updatedAt - a.updatedAt || a.id.localeCompare(b.id)))
const paperTotal = computed(() => paperFilter.value === 'current' ? currentRows.value.length : live ? withdrawnTotal.value : demoWithdrawn.value.length)
const filteredPapers = computed(() => {
  if (paperFilter.value === 'withdrawn' && live) {
    const locals = new Map(papers.value.map(p => [p.id, p]))
    return withdrawn.value.map(p => publicationRow(locals.get(p.paperId) ?? null, p))
  }
  const rows = paperFilter.value === 'current' ? currentRows.value : demoWithdrawn.value
  return rows.slice((paperPage.value - 1) * paperPageSize, paperPage.value * paperPageSize)
})
const publicationReady = computed(() => !live || (cloudStore.ready && !cloudStore.busy))
const paperListLoading = computed(() => papersLoading.value || withdrawnLoading.value)

async function loadWithdrawn() {
  const request = lifecycle.nextToken('withdrawn')
  if (!live || !cloudStore.user || paperFilter.value !== 'withdrawn') return
  withdrawnLoading.value = true; withdrawnError.value = ''
  try {
    const result = await cloudStore.searchWithdrawn(paperKeyword.value.trim(), paperPage.value, paperPageSize)
    if (!lifecycle.isCurrent(request, 'withdrawn')) return
    withdrawn.value = result.items; withdrawnTotal.value = result.total
    paperPage.value = Math.min(paperPage.value, Math.max(1, Math.ceil(result.total / paperPageSize)))
  } catch (reason) {
    if (!lifecycle.isCurrent(request, 'withdrawn')) return
    withdrawn.value = []; withdrawnTotal.value = 0
    withdrawnError.value = errorMessage(reason, '读取已取消公开记录失败')
  } finally {
    if (lifecycle.isCurrent(request, 'withdrawn')) withdrawnLoading.value = false
  }
}
watch([paperFilter, paperKeyword], () => { paperPage.value = 1 })
watch(() => cloudStore.user?.id, () => { withdrawn.value = []; withdrawnTotal.value = 0; withdrawnError.value = ''; paperPage.value = 1 })
watch([paperFilter, paperKeyword, paperPage, () => cloudStore.user?.id], (_, __, onCleanup) => {
  lifecycle.invalidate('withdrawn'); withdrawnLoading.value = false
  if (paperFilter.value !== 'withdrawn' || !live || !cloudStore.user) return
  withdrawnLoading.value = true
  const timer = setTimeout(() => { void loadWithdrawn() }, 200)
  onCleanup(() => { clearTimeout(timer); lifecycle.invalidate('withdrawn') })
})
watch(paperTotal, total => {
  if (paperFilter.value === 'current' || !live) paperPage.value = Math.min(paperPage.value, Math.max(1, Math.ceil(total / paperPageSize)))
})

const filteredInvites = computed(() => live ? cloudStore.invites : [...miniStore.value.invites]
  .sort((left, right) => right.createdAt - left.createdAt))

const filteredMembers = computed(() => live ? cloudStore.members : miniStore.value.members
  .filter((member) => memberFilter.value === 'all' || member.status === memberFilter.value)
  .sort((left, right) => right.requestedAt - left.requestedAt))

const countedMembers = computed(() => live ? cloudStore.countedMembers : [...miniStore.value.countedMembers]
  .sort((left, right) => (right.joinedAt ?? right.requestedAt) - (left.joinedAt ?? left.requestedAt)))

watch([memberFilter, memberKeyword], () => { memberPage.value = 1 })
watch([inviteFilter, inviteKeyword], () => { invitePage.value = 1 })
watch(() => cloudStore.user?.id, () => { memberPage.value = 1; invitePage.value = 1; countedPage.value = 1; managementError.value = '' })
watch([activeSection, memberFilter, memberKeyword, memberPage, inviteFilter, inviteKeyword, invitePage, countedPage, () => cloudStore.ready], (_, __, onCleanup) => {
  if (!live || !cloudStore.ready || !cloudStore.user || ['papers','learning'].includes(activeSection.value)) return
  const section = activeSection.value === 'plan' ? 'counted' : activeSection.value as 'members' | 'invites'
  cloudStore.invalidateManagement(section)
  let current = true
  const timer = setTimeout(async () => {
    managementError.value = ''
    try {
      await cloudStore.loadManagement(section, section === 'members'
        ? { keyword: memberKeyword.value, status: memberFilter.value, page: memberPage.value, pageSize: managementPageSize }
        : section === 'invites' ? { keyword: inviteKeyword.value, status: inviteFilter.value, page: invitePage.value, pageSize: managementPageSize }
        : { keyword: '', status: 'all', countedOnly: true, page: countedPage.value, pageSize: managementPageSize })
    } catch (reason) { if (current) managementError.value = errorMessage(reason, '列表读取失败，请刷新重试') }
  }, 200)
  onCleanup(() => { current = false; clearTimeout(timer); cloudStore.invalidateManagement(section) })
})
for (const [section, page] of [['members', memberPage], ['invites', invitePage], ['counted', countedPage]] as const) {
  watch(() => cloudStore.totals[section], total => { page.value = Math.min(page.value, Math.max(1, Math.ceil(total / managementPageSize))) })
}

function formatDateTime(value: number | null) {
  return value ? formatZhDateTime(value) : '—'
}

function inviteExpired(invite: { expiresAt: number }) {
  return invite.expiresAt < Date.now()
}

function inviteStatus(invite: { active: boolean; expiresAt: number }) {
  if (!invite.active) return { label: '已停用', type: 'info' as const }
  if (inviteExpired(invite)) return { label: '已到期', type: 'danger' as const }
  return { label: '使用中', type: 'success' as const }
}

function memberStatus(member: MiniProgramMember) {
  if (member.status === 'active') {
    const access = {
      paused: { label: '套餐已暂停', type: 'warning' as const },
      scheduled: { label: '套餐未生效', type: 'info' as const },
      expired: { label: '套餐已到期', type: 'danger' as const },
      unseated: { label: '待重新授权', type: 'warning' as const },
    }
    if (member.accessStatus && member.accessStatus in access) {
      return access[member.accessStatus as keyof typeof access]
    }
  }
  const status: MiniProgramMemberStatus = member.status
  const labels: Record<MiniProgramMemberStatus, string> = {
    pending: '待审核', active: '使用中', stopped: '已停用', rejected: '已驳回',
  }
  const types: Record<MiniProgramMemberStatus, 'warning' | 'success' | 'info' | 'danger'> = {
    pending: 'warning', active: 'success', stopped: 'info', rejected: 'danger',
  }
  return { label: labels[status], type: types[status] }
}

function publicationStatus(row: PublicationRow) {
  if (live && !cloudStore.ready) return { label: '状态未确认', type: 'warning' as const }
  if (!row.publication) return { label: '未公开', type: 'info' as const }
  if (row.publication.published === false) return { label: '已取消公开', type: 'info' as const }
  return { label: '已公开', type: 'success' as const }
}

let pendingPapersReload = false

/** 加载云端发布与本机试卷；若加载期间题库恢复健康触发重入请求，在当前批次收束后自动补跑一次 */
async function loadPapers() {
  if (papersLoading.value) {
    pendingPapersReload = true
    return
  }
  papersLoading.value = true
  try {
    const localPapersTask = databaseHealthy.value
      ? (async () => {
          try {
            const loaded = await readAllPages(
              (page, pageSize) => backend.listPapers({ keyword: '', status: 'saved', page, pageSize }),
              { pageSize: 500, maxPages: 200, maxItems: 100_000 },
              {},
              (_code, reason, { maxItems, maxPages }) => {
                const messages = {
                  parameters: '本机试卷分页读取参数无效。',
                  response: '本机试卷返回了无效的分页数据，请重试。',
                  limit: `本机试卷超过安全读取上限（${maxItems} 份或 ${maxPages} 页），请稍后重试。`,
                  total: '读取期间本机试卷发生变化，请刷新重试。',
                  duplicate: '读取期间本机试卷顺序发生变化，请刷新重试。',
                  incomplete: '本机试卷分页数据不完整，请刷新重试。',
                  pages: `本机试卷超过安全页数上限（${maxPages} 页），请稍后重试。`,
                }
                return new Error(messages[reason])
              },
            )
            if (lifecycle.isActive()) papers.value = loaded
          } catch (reason) {
            if (lifecycle.isActive()) {
              papers.value = []
              ElMessage.error(errorMessage(reason, '读取本机试卷失败'))
            }
          }
        })()
      : Promise.resolve().then(() => {
          if (lifecycle.isActive()) papers.value = []
        })
    await Promise.all([refreshCloud(), localPapersTask])
  } finally {
    papersLoading.value = false
    if (pendingPapersReload && lifecycle.isActive()) {
      pendingPapersReload = false
      void loadPapers()
    } else {
      pendingPapersReload = false
    }
  }
}

watch(
  () => appStore.databaseHealthy,
  (healthy) => {
    if (healthy) void loadPapers()
  },
)

function ensureService() {
  if (serviceAvailable.value) return true
  ElMessage.warning(`当前服务状态为“${serviceStatus.value.label}”，请联系管理员确认授权。`)
  activeSection.value = 'plan'
  return false
}

async function withdrawRow(row: PublicationRow) {
  if (!publicationReady.value || !publicationActions(row).withdraw) return
  const account = cloudStore.user?.id
  await runConfirmed({
    message: `取消公开后，学员端将不能继续打开“${row.title}”。`,
    title: '取消公开试卷',
    confirmOptions: { type: 'warning', confirmButtonText: '取消公开', cancelButtonText: '保留公开' },
    beforeExecute: () => account === cloudStore.user?.id && publicationReady.value,
    action: async () => (await resolveStore()).withdrawPaper(row.id),
    successMessage: '已取消公开',
  })
}

async function publishRow(row: PublicationRow) {
  if (!lifecycle.isActive() || !publicationReady.value || !row.local || !publicationActions(row).publish || !ensureService()) return
  const local = row.local
  const success = await perform(async () => {
    if (live) return cloudStore.publishPaper(local.id, local.rowVersion)
    const demo = await ensureDemoStore()
    return demo.publishPaper(local.id, local.rowVersion, local)
  }, row.publication?.published !== false && row.publication ? '已用最新版本更新公开内容' : '已公开整份试卷')
  if (lifecycle.isActive() && success && paperFilter.value === 'withdrawn') await loadWithdrawn()
}

async function openLearnerPreview(summary: PaperSummary) {
  const sequence = lifecycle.nextToken('preview')
  previewLoading.value = true
  previewOpen.value = true
  try {
    const loaded = await backend.getPaper(summary.id)
    if (!lifecycle.isCurrent(sequence, 'preview')) return
    previewPaper.value = loaded
  } catch (reason) {
    if (!lifecycle.isCurrent(sequence, 'preview')) return
    previewPaper.value = null
    ElMessage.error(errorMessage(reason, '读取学员端预览失败'))
  } finally {
    if (lifecycle.isCurrent(sequence, 'preview')) previewLoading.value = false
  }
}

function openInviteDialog() {
  inviteForm.label = ''
  inviteForm.validDays = 30
  inviteDialogOpen.value = true
}

async function saveInvite() {
  if (!ensureService()) return
  await perform(async () => {
    await (await resolveStore()).createInvite(inviteForm)
    inviteDialogOpen.value = false
  }, '邀请码已创建，请复制保存')
}

async function copyInvite(code: string) {
  try {
    await navigator.clipboard.writeText(code)
    ElMessage.success('邀请码已复制')
  } catch {
    ElMessage.info(`邀请码：${code}`)
  }
}

async function stopInvite(id: string) {
  const account = cloudStore.user?.id
  await runConfirmed({
    message: '停用后，新学员不能再使用此邀请码；已加入成员不受影响。',
    title: '停用邀请码',
    confirmOptions: { type: 'warning', confirmButtonText: '停用', cancelButtonText: '取消' },
    beforeExecute: () => account === cloudStore.user?.id,
    action: async () => (await resolveStore()).stopInvite(id),
    successMessage: '邀请码已停用',
  })
}

async function rotateInvite(id: string) {
  const account = cloudStore.user?.id
  await runConfirmed({
    message: '换新码会立即让旧邀请码失效，已加入成员不受影响。',
    title: '更换邀请码',
    confirmOptions: { type: 'warning', confirmButtonText: '换新码', cancelButtonText: '取消' },
    beforeExecute: () => account === cloudStore.user?.id,
    action: async () => (await resolveStore()).rotateInvite(id, 30),
    successMessage: '已更换邀请码，请复制保存',
  })
}

function openMemberDialog() {
  memberForm.name = ''
  memberForm.account = ''
  memberForm.inviteId = miniStore.value.invites.find((invite) => invite.active && !inviteExpired(invite))?.id ?? ''
  memberDialogOpen.value = true
}

function saveMember() {
  if (!miniStore.value.invites.some((invite) => invite.id === memberForm.inviteId && invite.active && !inviteExpired(invite))) {
    ElMessage.warning('请选择有效邀请码。')
    return
  }
  try {
    miniStore.value.addMember(memberForm)
  } catch (reason) {
    ElMessage.warning(errorMessage(reason, '请填写学员姓名和账号。'))
    return
  }
  memberDialogOpen.value = false
  memberFilter.value = 'pending'
  activeSection.value = 'members'
  ElMessage.success('已登记成员申请，等待审核')
}

async function approveMember(id: string) {
  if (!lifecycle.isActive() || actionBusy.value) return
  actionBusy.value = true
  try {
    if (await (await resolveStore()).approveMember(id) && lifecycle.isActive()) ElMessage.success('成员已授权，名额已更新')
  } catch (reason) {
    if (lifecycle.isActive()) ElMessage.warning(errorMessage(reason, '成员未能通过审核'))
  } finally {
    actionBusy.value = false
  }
}

async function rejectMember(id: string) {
  const account = cloudStore.user?.id
  await runConfirmed({
    message: '驳回后，本次申请不会计入名额。',
    title: '驳回申请',
    confirmOptions: { type: 'warning', confirmButtonText: '确认驳回', cancelButtonText: '取消' },
    beforeExecute: () => account === cloudStore.user?.id,
    action: async () => (await resolveStore()).rejectMember(id),
    successMessage: '申请已驳回',
  })
}

async function stopMember(id: string) {
  const account = cloudStore.user?.id
  await runConfirmed({
    message: '停用后成员暂时不能访问学员端，但已计入的名额不会释放。',
    title: '停用成员',
    confirmOptions: { type: 'warning', confirmButtonText: '停用', cancelButtonText: '取消' },
    beforeExecute: () => account === cloudStore.user?.id,
    action: async () => (await resolveStore()).stopMember(id),
    successMessage: '成员已停用，已占用名额不会释放',
  })
}

async function removeMember(id: string) {
  const account = cloudStore.user?.id
  await runConfirmed({
    message: '移除后，该成员立即失去题库访问权限，免费或付费名额会立即释放；其练题记录仍保留。重新加入需要再次申请和审核。',
    title: '移除成员',
    confirmOptions: { type: 'warning', confirmButtonText: '确认移除', cancelButtonText: '取消' },
    beforeExecute: () => account === cloudStore.user?.id,
    action: async () => (await resolveStore()).removeMember(id),
    successMessage: '成员已移除，名额已释放',
  })
}

async function restoreMember(id: string) {
  await perform(async () => (await resolveStore()).restoreMember(id), '成员已恢复')
}

onMounted(() => {
  void loadPapers()
})
</script>

<template>
  <div class="app-page mini-program-page">
    <aside class="page-sidebar mini-sidebar">
      <div class="sidebar-title">小程序管理</div>
      <nav class="sidebar-menu" aria-label="小程序管理模块">
        <button
          v-for="item in sections"
          :key="item.id"
          class="sidebar-menu__item"
          :class="{ 'is-active': activeSection === item.id }"
          type="button"
          @click="activeSection = item.id"
        >
          <el-icon><component :is="item.icon" /></el-icon>
          <span>{{ item.label }}</span>
          <el-badge v-if="item.id === 'members' && pendingCount" :value="pendingCount" :max="99" />
        </button>
      </nav>
      <div class="mini-sidebar__footer">
        <button class="mini-program-code-entry" type="button" aria-label="查看小程序码" @click="miniProgramCodeOpen = true">
          <img :src="miniProgramCode" alt="TK试题题库微信小程序码" width="160" height="160">
          <strong>微信扫码使用</strong>
          <span>点击放大</span>
        </button>
        <div class="mini-sidebar__note">
          <template v-if="live"><strong>{{ cloudStore.user?.username || '小程序管理账号' }}</strong><div v-if="cloudStore.user"><el-button link :disabled="cloudStore.busy" @click="refreshCloud">刷新状态</el-button><el-button link :disabled="cloudStore.busy" @click="signOut">退出登录</el-button></div></template>
          <strong v-else>本地界面预览</strong>
        </div>
      </div>
    </aside>

    <main class="page-main mini-main" v-loading="live && cloudStore.busy && !cloudStore.publicationProgress">
      <div v-if="live && cloudStore.publicationProgress" class="surface" role="status" aria-live="polite">
        <p v-if="cloudStore.publicationProgress.phase === 'waiting'">资源已完成 {{ cloudStore.publicationProgress.completed }}/{{ cloudStore.publicationProgress.total }}；上传较多，等待 {{ cloudStore.publicationProgress.retryAfterSeconds }} 秒后自动继续。</p>
        <p v-else-if="cloudStore.publicationProgress.phase === 'submitting'">资源已准备完成，正在提交试卷，请稍候。</p>
        <p v-else>正在准备发布资源 {{ cloudStore.publicationProgress.completed }}/{{ cloudStore.publicationProgress.total }}</p>
        <el-progress :percentage="cloudStore.publicationProgress.total ? Math.floor(100 * cloudStore.publicationProgress.completed / cloudStore.publicationProgress.total) : 0" />
        <el-button v-if="cloudStore.publicationProgress.phase !== 'submitting'" @click="cloudStore.cancelPublication">取消发布</el-button>
      </div>
      <div v-if="cloudError" class="mini-cloud-error" role="alert">{{ cloudError }}<el-button v-if="cloudStore.user" link @click="refreshCloud">重试</el-button></div>
      <el-alert v-if="managementError && activeSection !== 'papers'" :title="managementError" type="error" :closable="false" />
      <el-alert v-if="live && cloudStore.user && cloudStore.managementMode === 'legacy' && activeSection !== 'papers'" title="云服务尚未升级分页接口，目前邀请码最多显示最近 500 条。升级云服务后可查询全部记录。" type="warning" :closable="false" />
      <section v-if="live && !cloudStore.user" class="surface mini-account">
        <h3>{{ authForm.register ? '注册题库拥有者账号' : '登录题库拥有者账号' }}</h3>
        <el-form label-position="top" @submit.prevent="connectAccount">
          <el-form-item label="用户名"><el-input v-model="authForm.account" autocomplete="username" maxlength="64" /></el-form-item>
          <el-form-item label="密码"><el-input v-model="authForm.password" type="password" show-password :autocomplete="authForm.register ? 'new-password' : 'current-password'" maxlength="128" /></el-form-item>
          <el-button type="primary" native-type="submit" :loading="authBusy">{{ authForm.register ? '注册并登录' : '登录' }}</el-button>
          <el-button link :disabled="authBusy" @click="authForm.register = !authForm.register">{{ authForm.register ? '已有账号，去登录' : '注册账号' }}</el-button>
        </el-form>
        <el-button class="mini-contact-entry" @click="supportOpen = true">联系开通</el-button>
      </section>
      <MiniLearningReport v-else-if="activeSection === 'learning' && live" :key="cloudStore.user?.id"/>
      <el-empty v-else-if="activeSection === 'learning'" description="登录桌面端的小程序管理账号后查看真实学习数据"/>
      <section v-else-if="activeSection === 'papers'" class="mini-section">
        <div class="surface mini-table-wrap mini-table-card">
          <div class="mini-table-toolbar" role="group" aria-label="试卷操作">
            <el-radio-group v-model="paperFilter" class="mini-paper-filter" size="small" aria-label="试卷范围">
              <el-radio-button value="current">当前试卷</el-radio-button>
              <el-radio-button value="withdrawn">已取消公开</el-radio-button>
            </el-radio-group>
            <el-button :icon="Refresh" :loading="paperListLoading" :disabled="live && cloudStore.busy" @click="loadPapers">刷新试卷</el-button>
            <el-input v-model="paperKeyword" class="mini-paper-search" clearable maxlength="200" placeholder="搜索试卷名称" aria-label="搜索试卷名称" />
          </div>
          <div v-if="paperFilter === 'withdrawn' && withdrawnError" class="mini-cloud-error" role="alert">{{ withdrawnError }}<el-button link @click="loadWithdrawn">重试</el-button></div>
          <div class="mini-table-body" v-loading="paperListLoading">
          <el-table :data="filteredPapers" row-key="id" height="100%">
            <el-table-column label="试卷名称" min-width="260">
              <template #default="{ row }">
                <strong>{{ row.title }}</strong>
                <span class="mini-table-sub">{{ row.local ? row.local.subjectSummaryText || '本机试卷' : '本机无原稿' }}</span>
                <span v-if="row.local && row.local.title !== row.title" class="mini-table-sub">本机名称：{{ row.local.title }}</span>
              </template>
            </el-table-column>
            <el-table-column label="题目数" width="90"><template #default="{ row }">{{ row.questionCount === null ? '—' : `${row.questionCount} 题` }}</template></el-table-column>
            <el-table-column label="版本" width="105"><template #default="{ row }">v{{ row.publication?.paperRowVersion ?? row.local?.rowVersion }}<span v-if="row.local && row.publication && row.local.rowVersion !== row.publication.paperRowVersion" class="mini-table-sub">本机 v{{ row.local.rowVersion }}</span></template></el-table-column>
            <el-table-column label="公开状态" width="110">
              <template #default="{ row }"><el-tag size="small" :type="publicationStatus(row).type">{{ publicationStatus(row).label }}</el-tag><span v-if="publicationActions(row).newerLocal" class="mini-table-sub">本机有更新</span><span v-else-if="publicationActions(row).olderLocal" class="mini-table-sub">本机版本较旧</span></template>
            </el-table-column>
            <el-table-column label="更新时间" width="130"><template #default="{ row }">{{ formatDate(row.updatedAt) }}</template></el-table-column>
            <el-table-column label="操作" width="270" fixed="right">
              <template #default="{ row }">
                <el-button v-if="row.local" link type="primary" :icon="View" @click="openLearnerPreview(row.local)">本机预览</el-button>
                <el-button v-if="publicationActions(row).publish" link type="primary" :disabled="!publicationReady || paperListLoading" @click="publishRow(row)">{{ publicationActions(row).withdraw ? '更新公开' : '公开试卷' }}</el-button>
                <el-button v-if="publicationActions(row).withdraw" link type="danger" :disabled="!publicationReady || paperListLoading" @click="withdrawRow(row)">取消公开</el-button>
                <span v-if="!row.local && !publicationActions(row).withdraw" class="mini-muted">—</span>
              </template>
            </el-table-column>
            <template #empty><el-empty :description="withdrawnError && paperFilter === 'withdrawn' ? '记录读取失败，请重试' : paperKeyword ? '没有匹配的试卷' : paperFilter === 'withdrawn' ? '暂无已取消公开记录' : '暂无本机已保存试卷或云端已公开试卷'" :image-size="72" /></template>
          </el-table>
          </div>
          <div v-if="paperTotal > paperPageSize" class="mini-pagination"><el-pagination v-model:current-page="paperPage" :page-size="paperPageSize" :total="paperTotal" layout="total, prev, pager, next" /></div>
        </div>
      </section>

      <section v-else-if="activeSection === 'invites'" class="mini-section">
        <div class="surface mini-table-wrap mini-table-card">
          <div class="mini-table-toolbar" role="group" aria-label="邀请码操作">
            <el-input v-if="live" v-model="inviteKeyword" placeholder="搜索邀请码备注" clearable style="max-width: 220px" />
            <el-select v-if="live" v-model="inviteFilter" style="width: 110px"><el-option label="全部" value="all" /><el-option label="使用中" value="active" /><el-option label="已到期" value="expired" /><el-option label="已停用" value="stopped" /></el-select>
            <el-button type="primary" :icon="Plus" @click="openInviteDialog">新建邀请码</el-button>
          </div>
          <div class="mini-table-body">
          <el-table v-loading="live && cloudStore.managementLoading.invites" :data="filteredInvites" row-key="id" height="100%">
            <el-table-column label="邀请码" min-width="180">
              <template #default="{ row }"><strong class="mini-code">{{ row.code || '仅创建时显示，请换新码' }}</strong><span class="mini-table-sub">{{ row.label }}</span></template>
            </el-table-column>
            <el-table-column label="到期日期" width="135"><template #default="{ row }">{{ formatDate(row.expiresAt) }}</template></el-table-column>
            <el-table-column label="状态" width="105"><template #default="{ row }"><el-tag size="small" :type="inviteStatus(row).type">{{ inviteStatus(row).label }}</el-tag></template></el-table-column>
            <el-table-column label="操作" width="245" fixed="right">
              <template #default="{ row }">
                <el-button :disabled="!row.code" link type="primary" :icon="CopyDocument" @click="copyInvite(row.code)">复制</el-button>
                <el-button v-if="row.active" link type="primary" @click="rotateInvite(row.id)">换新码</el-button>
                <el-button v-if="row.active" link type="danger" :icon="SwitchButton" @click="stopInvite(row.id)">停用</el-button>
              </template>
            </el-table-column>
            <template #empty><el-empty description="还没有邀请码" :image-size="72" /></template>
          </el-table>
          </div>
          <div v-if="live" class="mini-pagination"><el-pagination v-model:current-page="invitePage" :page-size="managementPageSize" :total="cloudStore.totals.invites" layout="total, prev, pager, next" /></div>
        </div>
      </section>

      <section v-else-if="activeSection === 'members'" class="mini-section">
        <div class="surface mini-table-wrap mini-table-card">
          <div class="mini-table-toolbar mini-table-toolbar--members" role="group" aria-label="成员筛选与操作">
            <el-input v-if="live" v-model="memberKeyword" placeholder="搜索成员姓名或账号" clearable style="max-width: 220px" />
            <el-radio-group v-model="memberFilter" size="small">
              <el-radio-button value="pending">待审核 {{ pendingCount }}</el-radio-button>
              <el-radio-button value="active">已授权</el-radio-button>
              <el-radio-button value="stopped">已停用</el-radio-button>
              <el-radio-button value="all">全部</el-radio-button>
            </el-radio-group>
            <el-button v-if="!live" type="primary" :icon="Plus" @click="openMemberDialog">登记成员</el-button><el-button v-else :icon="Refresh" @click="refreshCloud">刷新成员</el-button>
          </div>
          <div class="mini-table-body">
          <el-table v-loading="live && cloudStore.managementLoading.members" :data="filteredMembers" row-key="id" height="100%">
            <el-table-column label="成员" min-width="220"><template #default="{ row }"><strong>{{ row.name }}</strong><span class="mini-table-sub">{{ row.account }}</span></template></el-table-column>
            <el-table-column label="申请时间" width="145"><template #default="{ row }">{{ formatDateTime(row.requestedAt) }}</template></el-table-column>
            <el-table-column label="状态" width="120"><template #default="{ row }"><el-tag size="small" :type="memberStatus(row).type">{{ memberStatus(row).label }}</el-tag></template></el-table-column>
            <el-table-column label="操作" width="265" fixed="right">
              <template #default="{ row }">
                <template v-if="row.status === 'pending'"><el-button link type="primary" :icon="Check" @click="approveMember(row.id)">通过</el-button><el-button link type="danger" :icon="Delete" @click="rejectMember(row.id)">驳回</el-button></template>
                <template v-else-if="row.status === 'active'"><el-button v-if="row.accessStatus && row.accessStatus !== 'active' && miniStore.remainingQuota > 0" link type="primary" @click="approveMember(row.id)">重新授权</el-button><el-button link @click="stopMember(row.id)">停用</el-button><el-button link type="danger" :icon="Delete" @click="removeMember(row.id)">移除</el-button></template>
                <template v-else-if="row.status === 'stopped'"><el-button link type="primary" @click="restoreMember(row.id)">恢复</el-button><el-button link type="danger" :icon="Delete" @click="removeMember(row.id)">移除</el-button></template>
                <span v-else class="mini-muted">无需操作</span>
              </template>
            </el-table-column>
            <template #empty><el-empty description="当前筛选下没有成员记录" :image-size="72" /></template>
          </el-table>
          </div>
          <div v-if="live" class="mini-pagination"><el-pagination v-model:current-page="memberPage" :page-size="managementPageSize" :total="cloudStore.totals.members" layout="total, prev, pager, next" /></div>
        </div>
      </section>

      <section v-else class="mini-section">
        <div class="mini-plan-grid">
          <section class="surface mini-plan-details">
            <h3>名额概览</h3>
            <dl class="mini-plan-values">
              <div><dt>当前总名额</dt><dd>{{ miniStore.settings.quota }} 位</dd></div>
              <div v-if="miniStore.settings.freeQuota === 1"><dt>永久免费</dt><dd>1 位</dd></div>
              <div v-if="miniStore.settings.freeQuota === 1"><dt>付费套餐</dt><dd>{{ miniStore.settings.paidQuota || 0 }} 位{{ miniStore.settings.paidStatus === 'active' ? ' · 使用中' : miniStore.settings.paidStatus === 'paused' ? ' · 已暂停' : miniStore.settings.paidStatus === 'expired' ? ' · 已到期' : miniStore.settings.paidStatus === 'scheduled' ? ' · 未开始' : '' }}</dd></div>
              <div v-if="miniStore.settings.paidServiceStarts || miniStore.settings.freeQuota !== 1"><dt>开始日期</dt><dd>{{ miniStore.settings.paidServiceStarts || miniStore.settings.serviceStarts || '—' }}</dd></div>
              <div v-if="miniStore.settings.paidServiceEnds || miniStore.settings.freeQuota !== 1"><dt>到期日期</dt><dd>{{ miniStore.settings.paidServiceEnds || miniStore.settings.serviceEnds || '—' }}</dd></div>
              <div><dt>服务状态</dt><dd><el-tag :type="serviceStatus.type">{{ serviceStatus.label }}</el-tag></dd></div>
            </dl>
            <el-button type="primary" plain class="mini-contact-entry" @click="supportOpen = true">开通 / 续费</el-button>
          </section>
          <section class="surface mini-quota-card">
            <div class="mini-quota-card__head"><div><span class="mini-caption">已占用名额</span><strong>{{ miniStore.usedQuota }} <small>/ {{ miniStore.settings.quota }} 位</small></strong></div><el-tag :type="serviceStatus.type">{{ serviceStatus.label }}</el-tag></div>
            <el-progress :percentage="quotaPercent" :stroke-width="12" :color="quotaPercent >= 100 ? 'var(--tk-danger)' : 'var(--tk-brand-600)'" />
            <div class="mini-quota-card__foot"><span>剩余 {{ miniStore.remainingQuota }} 位</span><span>{{ servicePeriodLabel }}</span></div>
            <p>免费名额永久有效；付费名额仅在套餐有效期内可用。停用成员不会释放名额，移除成员会立即释放名额并撤销访问。</p>
          </section>
        </div>
        <div class="surface mini-table-wrap mini-table-card mini-ledger">
          <div class="mini-ledger__head"><h3>授权记录</h3><span>共 {{ live ? cloudStore.totals.counted : countedMembers.length }} 条计入记录</span></div>
          <div class="mini-table-body">
          <el-table v-loading="live && cloudStore.managementLoading.counted" :data="countedMembers" row-key="id" height="100%">
            <el-table-column label="成员" min-width="220"><template #default="{ row }"><strong>{{ row.name }}</strong><span class="mini-table-sub">{{ row.account }}</span></template></el-table-column>
            <el-table-column v-if="miniStore.settings.freeQuota === 1" label="名额" width="115"><template #default="{ row }">{{ row.seatType === 'free' ? '永久免费' : row.seatType === 'paid' ? '付费套餐' : '—' }}</template></el-table-column>
            <el-table-column label="通过时间" width="155"><template #default="{ row }">{{ formatDateTime(row.joinedAt) }}</template></el-table-column>
            <el-table-column label="状态" width="120"><template #default="{ row }"><el-tag size="small" :type="memberStatus(row).type">{{ memberStatus(row).label }}</el-tag></template></el-table-column>
          </el-table>
          </div>
          <div v-if="live" class="mini-pagination"><el-pagination v-model:current-page="countedPage" :page-size="managementPageSize" :total="cloudStore.totals.counted" layout="total, prev, pager, next" /></div>
        </div>
      </section>
    </main>

    <SupportContactDialog v-model="supportOpen" :account="cloudStore.user?.username || ''" :live="live" :refreshing="supportRefreshing" @refresh="refreshAuthorization" />

    <el-dialog v-model="miniProgramCodeOpen" title="微信扫码使用" width="360px" align-center>
      <div class="mini-program-code-preview">
        <img :src="miniProgramCode" alt="TK试题题库微信小程序码大图" width="258" height="258">
      </div>
    </el-dialog>

    <el-dialog v-model="inviteDialogOpen" title="新建邀请码" width="480px">
      <el-form label-position="top" @submit.prevent="saveInvite">
        <el-form-item label="备注"><el-input v-model="inviteForm.label" maxlength="30" placeholder="例如：秋季一班" /></el-form-item>
        <el-form-item label="有效期"><el-select v-model="inviteForm.validDays" style="width: 100%"><el-option :value="7" label="7 天" /><el-option :value="30" label="30 天" /><el-option :value="90" label="90 天" /></el-select></el-form-item>
      </el-form>
      <template #footer><el-button @click="inviteDialogOpen = false">取消</el-button><el-button type="primary" @click="saveInvite">创建邀请码</el-button></template>
    </el-dialog>

    <el-dialog v-model="memberDialogOpen" title="登记成员申请" width="480px">
      <el-form label-position="top">
        <el-form-item label="成员姓名"><el-input v-model="memberForm.name" maxlength="40" placeholder="例如：张同学" /></el-form-item>
        <el-form-item label="成员账号"><el-input v-model="memberForm.account" maxlength="120" placeholder="小程序登录账号或编号" /></el-form-item>
        <el-form-item label="申请来源"><el-select v-model="memberForm.inviteId" placeholder="选择邀请码" style="width: 100%"><el-option v-for="invite in miniStore.invites.filter((item) => item.active && !inviteExpired(item))" :key="invite.id" :label="`${invite.code} · ${invite.label}`" :value="invite.id" /></el-select></el-form-item>
      </el-form>
      <template #footer><el-button @click="memberDialogOpen = false">取消</el-button><el-button type="primary" @click="saveMember">登记并待审核</el-button></template>
    </el-dialog>

    <el-dialog v-model="previewOpen" title="学员端预览" width="760px">
      <div v-loading="previewLoading" class="learner-preview">
        <template v-if="previewPaper">
          <div class="learner-preview__head"><div><h2>{{ previewPaper.title }}</h2><p>{{ previewPaper.subjectSummaryText || '未分类' }} · {{ previewPaper.items.length }} 题</p></div><el-tag type="success">整份试卷</el-tag></div>
          <ol class="learner-preview__list"><li v-for="item in previewPaper.items.slice(0, 12)" :key="item.id"><QuestionStemSummary :content="item.snapshot.stem" :lines="2" /><span>{{ item.snapshot.subjectName }} · {{ item.snapshot.chapterName }}</span></li></ol>
          <p v-if="previewPaper.items.length > 12" class="mini-muted">仅展示前 12 题预览，实际公开内容包含整份试卷。</p>
        </template>
        <el-empty v-else-if="!previewLoading" description="试卷内容暂时无法读取" />
      </div>
      <template #footer><el-button @click="previewOpen = false">关闭预览</el-button></template>
    </el-dialog>
  </div>
</template>

<style scoped>
.mini-account { width: min(460px, 100%); padding: 28px; margin: 30px auto; }
.mini-account h3 { margin: 0 0 24px; color: var(--tk-ink-primary); }
.mini-cloud-error { color: var(--tk-danger); background: var(--tk-danger-soft); border: 1px solid var(--tk-danger-border); border-radius: var(--tk-radius-sm); padding: 10px 16px; margin-bottom: 12px; font-size: var(--tk-text-sm); }
.mini-program-page { min-height: 0; }
.mini-sidebar { display: flex; flex-direction: column; }
.mini-sidebar .sidebar-menu__item { font-size: var(--tk-text-sm); }
.mini-sidebar .el-icon { margin-right: 2px; font-size: 16px; }
.mini-sidebar .el-badge { margin-left: auto; }
.mini-sidebar__footer { margin: auto 12px 14px; padding-top: 16px; display: flex; flex-direction: column; gap: 12px; flex-shrink: 0; }
.mini-program-code-entry { display: flex; flex-direction: column; align-items: center; gap: 8px; width: 100%; padding: 12px; border: 1px solid var(--tk-border-base); border-radius: var(--tk-radius-md); background: var(--tk-bg-surface); color: var(--tk-ink-primary); cursor: zoom-in; transition: border-color var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease; }
.mini-program-code-entry:hover { border-color: var(--tk-brand-300); background: var(--tk-bg-hover); }
.mini-program-code-entry:focus-visible { outline: 2px solid var(--tk-brand-600); outline-offset: 3px; }
.mini-program-code-entry img { display: block; width: 156px; max-width: 100%; height: auto; border-radius: 8px; background: var(--tk-paper-bg); padding: 6px; box-shadow: inset 0 0 0 1px rgb(15 23 42 / 6%); }
.mini-program-code-entry strong { font-size: var(--tk-text-sm); font-weight: 600; }
.mini-program-code-entry span { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.mini-program-code-preview { display: flex; justify-content: center; padding: 8px 0 16px; }
.mini-program-code-preview img { display: block; width: 258px; max-width: 100%; height: auto; border-radius: 10px; background: var(--tk-paper-bg); padding: 10px; box-shadow: inset 0 0 0 1px rgb(15 23 42 / 8%); }
.mini-sidebar__note { padding: 12px 14px; border: 1px solid var(--tk-brand-200); border-radius: var(--tk-radius-md); background: var(--tk-brand-50); color: var(--tk-ink-secondary); font-size: var(--tk-text-xs); line-height: 1.65; overflow-wrap: anywhere; }
.mini-sidebar__note strong { color: var(--tk-brand-700); font-size: var(--tk-text-xs); }
.mini-sidebar__note p { margin: 6px 0 0; }
.mini-main { display: flex; flex-direction: column; overflow: hidden; }
.mini-caption { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.mini-section { min-height: 0; display: flex; flex-direction: column; flex: 1; }
.mini-table-wrap { min-height: 0; flex: 1; overflow: hidden; }
.mini-table-card { display: flex; flex-direction: column; }
.mini-table-toolbar { display: flex; align-items: center; justify-content: flex-end; flex-wrap: wrap; gap: 10px; padding: 12px 16px; border-bottom: 1px solid var(--tk-border-subtle); flex: 0 0 auto; }
.mini-table-toolbar--members { justify-content: space-between; }
.mini-paper-search { width: 230px; max-width: 100%; }
.mini-paper-filter { margin-right: auto; }
.mini-pagination { padding: 10px 16px; border-top: 1px solid var(--tk-border-subtle); background: var(--tk-bg-sidebar); display: flex; justify-content: flex-end; flex-shrink: 0; }
.mini-table-body { flex: 1; min-height: 0; overflow: hidden; }
.mini-table-wrap :deep(.el-table) { height: 100%; }
.mini-table-sub { display: block; margin-top: 3px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); font-weight: 400; }
.mini-code { color: var(--tk-brand-600); font-family: var(--tk-font-mono); letter-spacing: 0.08em; font-variant-numeric: tabular-nums; }
.mini-muted { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.mini-plan-grid { display: grid; grid-template-columns: minmax(300px, 0.78fr) minmax(360px, 1.22fr); gap: 14px; margin-bottom: 14px; flex: 0 0 auto; }
.mini-plan-details, .mini-quota-card { padding: 20px; }
.mini-plan-details h3 { margin: 0 0 16px; color: var(--tk-ink-primary); font-size: var(--tk-text-md); }
.mini-plan-values { margin: 0; display: grid; gap: 14px; font-size: var(--tk-text-sm); }
.mini-plan-values > div { display: flex; align-items: center; justify-content: space-between; gap: 16px; }
.mini-plan-values dt { color: var(--tk-ink-muted); }
.mini-plan-values dd { margin: 0; color: var(--tk-ink-primary); font-weight: 600; font-variant-numeric: tabular-nums; }
.mini-contact-entry { margin-top: 20px; }
.mini-quota-card { display: flex; flex-direction: column; justify-content: center; gap: 18px; }
.mini-quota-card__head { display: flex; align-items: flex-start; justify-content: space-between; gap: 10px; }
.mini-quota-card__head strong { display: block; margin-top: 4px; color: var(--tk-ink-primary); font-size: 32px; line-height: 1.1; font-weight: 750; font-variant-numeric: tabular-nums; }
.mini-quota-card__head small { color: var(--tk-ink-muted); font-size: var(--tk-text-base); font-weight: 500; }
.mini-quota-card__foot { display: flex; justify-content: space-between; gap: 12px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.mini-quota-card p { margin: 0; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); line-height: 1.7; }
.mini-ledger { min-height: 230px; }
.mini-ledger__head { flex: 0 0 auto; height: 48px; padding: 0 16px; display: flex; align-items: center; justify-content: space-between; border-bottom: 1px solid var(--tk-border-subtle); }
.mini-ledger__head h3 { margin: 0; color: var(--tk-ink-primary); font-size: var(--tk-text-base); }
.mini-ledger__head span { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.learner-preview { min-height: 240px; }
.learner-preview__head { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; margin-bottom: 14px; }
.learner-preview__head h2 { margin: 0; color: var(--tk-ink-primary); font-size: 18px; }
.learner-preview__head p { margin: 5px 0 0; color: var(--tk-ink-muted); font-size: var(--tk-text-sm); }
.learner-preview__list { margin: 14px 0 0; padding: 0 0 0 28px; color: var(--tk-ink-secondary); }
.learner-preview__list li { padding: 10px 8px; border-bottom: 1px solid var(--tk-border-subtle); }
.learner-preview__list li > span { display: block; margin-top: 4px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
@media (max-width: 1050px) {
  .mini-plan-grid { grid-template-columns: 1fr; }
}
</style>

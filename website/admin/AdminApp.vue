<script setup>
import { computed, nextTick, onMounted, onUnmounted, reactive, ref } from 'vue'
import { createAdminClient } from './api.js'
import AdminIcon from './AdminIcon.vue'

const client = createAdminClient()
const logoUrl = import.meta.env.BASE_URL + 'tk-logo.png'
const session = ref(null)
const starting = ref(true)
const busy = ref(false)
const loading = ref(false)
const error = ref('')
const notice = ref('')
const view = ref('users')
const items = ref([])
const plans = ref([])
const support = ref(null)
const imageReading = ref(false)
const page = ref(1)
const hasMore = ref(false)
const search = ref('')
const searchInput = ref(null)
const status = ref('all')
const statusCounts = ref(null)
const sort = ref('')
const sorting = ref(false)
// Matches the page size of GET /admin-api/v1/users.
const USERS_PER_PAGE = 25
const auditTarget = ref('')
const auditName = ref('')
const login = reactive({ account: '', password: '', code: '' })
const modal = ref(null)
const dialog = ref(null)
const draft = reactive({})
const formError = ref('')
const verificationCode = ref('')
const requireReauth = ref(false)
let loadSequence = 0
let editorSequence = 0
let lastActivity = Date.now()
let activityTimer
let searchTimer
let pendingLogout = null
const activity = () => { lastActivity = Date.now() }

const titles = { users: '用户管理', plans: '套餐设置', support: '客服信息', audit: '变更记录' }
const descriptions = {
  users: '管理题库拥有者的学员名额与付费授权',
  plans: '修改套餐模板仅影响后续开通的授权',
  support: '维护教师端展示的客服信息',
  audit: '查阅管理操作与变更详情',
}
const EMPTY_QR_SHA256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
const hasQrFingerprint = fp => Boolean(fp && fp !== EMPTY_QR_SHA256)
/** 与云端 `cloud/src/web_admin/support.rs`、`cloud/src/support_contact.rs` 及 `api.rs` 严格对齐的校验常量 */
const SUPPORT_DISPLAY_NAME_MAX_CHARS = 40
const SUPPORT_SERVICE_HOURS_MAX_CHARS = 80
const SUPPORT_WECHAT_ID_PATTERN = /^[A-Za-z][A-Za-z0-9_-]{5,19}$/
const SUPPORT_QR_MAX_LENGTH = 1_398_128
const REASON_MAX_CHARS = 300
/** 按 Unicode 码点计数，对齐 Rust `str::chars().count()` */
const codePointLength = value => Array.from(value).length
/** 检测是否包含 Unicode 控制字符（U+0000–U+001F、U+007F–U+009F），可选豁免换行符 */
function hasControlChar(value, allowNewline = false) {
  for (const ch of value) {
    const code = ch.codePointAt(0)
    if (allowNewline && code === 0x0a) continue
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}
const statuses = { active: '付费有效', free: '免费使用', expired: '已到期', paused: '已暂停', scheduled: '未生效', disabled: '账号停用' }
const filters = { all: '全部用户', ...statuses }
const sortLabels = { seats: '当前可用名额', ends: '付费到期日' }
const userCount = computed(() => statusCounts.value?.[status.value])
const avatarText = user => Array.from(user.username || '用')[0]
const avatarColor = user => `avatar-${parseInt(user.id.slice(0, 8), 16) % 6}`
function currentSeats(user) {
  if (user.status === 'disabled' || user.account_status !== 'active') return 0
  return user.total_seats ?? (user.status === 'active' ? (user.seat_limit || 0) + 1 : 1)
}
function seatSummary(user) {
  const seats = currentSeats(user)
  if (!seats) return '账号停用'
  return seats > 1 ? `永久免费 1 位 + 付费 ${seats - 1} 位` : '仅免费名额'
}
const actions = { grant_create: '开通授权', grant_update: '修改授权', plan_create: '新增套餐', plan_update: '修改套餐',
  support_update: '修改客服信息',
  admin_login: '管理员登录', admin_logout: '退出登录', admin_reauth: '身份复核', admin_role_set: '调整管理权限' }
const dateText = value => value ? value.replaceAll('-', '/') : '—'
const timeText = value => new Intl.DateTimeFormat('zh-CN', { timeZone: 'Asia/Shanghai', year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false }).format(new Date(value))
const today = () => new Intl.DateTimeFormat('sv-SE', { timeZone: 'Asia/Shanghai' }).format(new Date())
const planOptions = computed(() => plans.value.filter(p => p.enabled || p.id === modal.value?.original?.plan_id))
const dialogTitle = computed(() => {
  const { kind, step, original } = modal.value
  if (step === 'review') return '核对变更'
  if (kind === 'seats') return '名额说明'
  if (kind === 'audit') return '变更详情'
  if (kind === 'support') return '编辑客服信息'
  if (kind === 'grant') return original.version ? '编辑授权' : '开通授权'
  return original ? '编辑套餐' : '新增套餐'
})

function resetDraft() {
  for (const key of Object.keys(draft)) delete draft[key]
}
function clearSession() {
  window.clearTimeout(searchTimer)
  editorSequence++
  session.value = null; client.clear(); items.value = []; plans.value = []; loadSequence++
  support.value = null; imageReading.value = false
  view.value = 'users'; page.value = 1; hasMore.value = false
  search.value = ''; status.value = 'all'; auditTarget.value = ''; auditName.value = ''
  statusCounts.value = null; sort.value = ''
  notice.value = ''; formError.value = ''; verificationCode.value = ''; requireReauth.value = false
  resetDraft()
  modal.value = null; if (dialog.value?.open) dialog.value.close()
}
function handleError(err, inForm = false) {
  if (err.status === 401) { clearSession(); error.value = '登录已失效，请重新登录'; return }
  if (err.code === 'REAUTH_REQUIRED') { requireReauth.value = true; formError.value = '请输入动态验证码后重新保存'; return }
  if (inForm) formError.value = err.message
  else error.value = err.message
}
async function load({ keepSortHeader = false, recoverEmptyPage = true } = {}) {
  window.clearTimeout(searchTimer)
  editorSequence++
  const sequence = ++loadSequence
  loading.value = true; sorting.value = keepSortHeader
  error.value = ''; items.value = []; hasMore.value = false
  try {
    if (view.value === 'support') {
      support.value = null
      const result = await client.request('/support-contact')
      if (sequence !== loadSequence) return
      support.value = result; hasMore.value = false
    } else if (view.value === 'plans') {
      const result = await client.request('/plans')
      if (sequence !== loadSequence) return
      plans.value = result.items; items.value = result.items; hasMore.value = false
    } else {
      const query = new URLSearchParams({ page: String(page.value) })
      if (view.value === 'users') {
        query.set('q', search.value.trim()); query.set('status', status.value)
        if (statusCounts.value && sort.value) query.set('sort', sort.value)
      }
      if (view.value === 'audit' && auditTarget.value) query.set('target', auditTarget.value)
      const endpoint = '/' + view.value
      let result
      try {
        result = await client.request(`${endpoint}?${query}`)
      } catch (err) {
        // A server rolled back during this session may reject the new sort parameter.
        if (!query.has('sort') || ![400, 422].includes(err.status) || sequence !== loadSequence) throw err
        query.delete('sort')
        query.set('page', '1')
        page.value = 1
        sort.value = ''
        statusCounts.value = null
        result = await client.request(`${endpoint}?${query}`)
        if (sequence !== loadSequence) return
        notice.value = '当前服务暂不支持排序，已按默认顺序返回第一页。'
      }
      if (sequence !== loadSequence) return
      if (view.value === 'users') {
        // Counts cover the whole search, not the current status or page. Older servers omit them.
        const counts = result.status_counts
        statusCounts.value = counts && Object.keys(filters).every(key =>
          Number.isSafeInteger(counts[key]) && counts[key] >= 0) ? counts : null
        if (!statusCounts.value) sort.value = ''
        // Changing a grant may remove the only match on this page. Reload at most
        // once so concurrent changes or an older server cannot cause a request loop.
        if (page.value > 1 && !result.items.length) {
          const lastPage = userCount.value == null ? page.value - 1 : Math.ceil(userCount.value / USERS_PER_PAGE)
          if (!lastPage) page.value = 1
          else if (recoverEmptyPage && lastPage < page.value) {
            page.value = lastPage
            return load({ recoverEmptyPage: false })
          }
        }
      }
      items.value = result.items; hasMore.value = result.has_more
    }
  } catch (err) { if (sequence === loadSequence) handleError(err) }
  finally { if (sequence === loadSequence) { loading.value = false; sorting.value = false } }
}
function queryUsers(options) {
  page.value = 1
  notice.value = ''
  return load(options)
}
function scheduleSearch(event) {
  if (event.isComposing || event.target.composing) return
  window.clearTimeout(searchTimer)
  // Invalidate older replies and editor requests during the input delay.
  loadSequence++; editorSequence++
  loading.value = true; sorting.value = false; items.value = []; error.value = ''; notice.value = ''
  searchTimer = window.setTimeout(queryUsers, 300)
}
function escapeSearch(event) {
  // Escape belongs to the IME until Vue has committed the composed text.
  if (event.isComposing || event.target.composing) return
  event.preventDefault()
  clearSearch()
}
function clearSearch() {
  search.value = ''
  searchInput.value?.focus()
  queryUsers()
}
function focusSearch(event) {
  if (event.key !== '/' || !searchInput.value || busy.value || modal.value || event.isComposing ||
      event.altKey || event.ctrlKey || event.metaKey || event.target === searchInput.value) return
  event.preventDefault()
  searchInput.value.focus()
}
function sortDirection(key) {
  if (sort.value === key + '_asc') return 'ascending'
  if (sort.value === key + '_desc') return 'descending'
  return undefined
}
function toggleSort(key) {
  const direction = sortDirection(key)
  sort.value = !direction ? key + '_asc' : direction === 'ascending' ? key + '_desc' : ''
  queryUsers({ keepSortHeader: true })
}
async function navigate(next) {
  view.value = next; page.value = 1; notice.value = ''; auditTarget.value = ''; auditName.value = ''
  await load()
}
async function signIn() {
  if (busy.value) return
  busy.value = true; error.value = ''
  try {
    if (pendingLogout) {
      await pendingLogout
    }
    session.value = await client.request('/session/login', 'POST', { ...login }); lastActivity = Date.now(); await load()
  }
  catch (err) { error.value = err.status === 401 ? '账号、密码或动态验证码无效；已用过的验证码需等待更新' : err.message }
  finally { login.password = ''; login.code = ''; busy.value = false }
}
async function signOut() {
  if (busy.value) return
  busy.value = true
  try { await client.request('/session/logout', 'POST'); clearSession(); error.value = ''; notice.value = '' }
  catch (err) { handleError(err) }
  finally { busy.value = false }
}
async function showModal(value) {
  const opening = ++editorSequence
  modal.value = value; formError.value = ''; verificationCode.value = ''; requireReauth.value = false
  await nextTick()
  if (opening !== editorSequence || !modal.value || !dialog.value) return
  if (!dialog.value.open) dialog.value.showModal()
}
function closeModal(force = false) { if (force !== true && busy.value) return; editorSequence++; if (dialog.value?.open) dialog.value.close(); modal.value = null; formError.value = ''; imageReading.value = false; resetDraft() }
function onCancel(event) { if (busy.value) event.preventDefault(); else closeModal() }
async function editGrant(user) {
  const opening = ++editorSequence
  try {
    const result = await client.request('/plans')
    if (opening !== editorSequence || view.value !== 'users' || !session.value) return
    plans.value = result.items
    Object.assign(draft, { plan_id: user.plan_id || '', seat_limit: user.seat_limit || 5,
      starts_on: user.starts_on || today(), ends_on: user.ends_on || '', paused: !!user.paused,
      expected_version: user.version, reason: '' })
    await showModal({ kind: 'grant', step: 'edit', original: { ...user } })
  } catch (err) { if (opening === editorSequence) handleError(err) }
}
function selectPlan() {
  const chosen = plans.value.find(p => p.id === draft.plan_id)
  if (chosen?.kind === 'fixed') draft.seat_limit = chosen.seats
}
async function editPlan(plan) {
  Object.assign(draft, { name: plan?.name || '', kind: plan?.kind || 'fixed', seats: plan?.seats ?? 5,
    enabled: plan?.enabled ?? true, expected_version: plan?.version || 0, reason: '' })
  await showModal({ kind: 'plan', step: 'edit', original: plan ? { ...plan } : null })
}
function safeQr(value) {
  return typeof value === 'string' && value.length <= SUPPORT_QR_MAX_LENGTH && /^data:image\/(?:jpeg|png);base64,[A-Za-z0-9+/]+={0,2}$/.test(value) ? value : ''
}
async function editSupport() {
  Object.assign(draft, { ...support.value, expected_version: support.value.version, reason: '' })
  await showModal({ kind: 'support', step: 'edit', original: { ...support.value } })
}
function selectSupportQr(event) {
  const file = event.target.files?.[0]
  event.target.value = ''
  if (!file) return
  if (!['image/png', 'image/jpeg'].includes(file.type) || file.size > 1024 * 1024) { formError.value = '请选择不超过 1 MB 的 JPG 或 PNG 图片'; return }
  const editing = modal.value
  const reader = new FileReader()
  imageReading.value = true; formError.value = ''
  reader.onload = () => {
    if (modal.value !== editing) return
    imageReading.value = false
    if (!safeQr(reader.result)) { formError.value = '二维码图片格式无效'; return }
    draft.qr_code = reader.result
  }
  reader.onerror = () => { if (modal.value === editing) { imageReading.value = false; formError.value = '图片读取失败，请重新选择' } }
  reader.readAsDataURL(file)
}
function review() {
  formError.value = ''
  if (imageReading.value) { formError.value = '请等待图片读取完成'; return }
  const reasonText = String(draft.reason ?? '')
  if (!reasonText.trim() || codePointLength(reasonText.trim()) > REASON_MAX_CHARS || hasControlChar(reasonText, true)) {
    formError.value = `请填写 1 至 ${REASON_MAX_CHARS} 字的调整原因`
    return
  }
  if (modal.value.kind === 'grant') {
    if (!draft.plan_id || !Number.isInteger(draft.seat_limit) || draft.seat_limit < 1 || draft.seat_limit > 10000) { formError.value = '请选择套餐并填写 1 至 10000 的付费名额'; return }
    if (!draft.starts_on || !draft.ends_on || draft.ends_on < draft.starts_on) { formError.value = '请检查开始日期和到期日期'; return }
  } else if (modal.value.kind === 'support') {
    const displayName = String(draft.display_name ?? '')
    const wechatId = String(draft.wechat_id ?? '').trim()
    const serviceHours = String(draft.service_hours ?? '')
    if (
      !displayName.trim()
      || codePointLength(displayName.trim()) > SUPPORT_DISPLAY_NAME_MAX_CHARS
      || hasControlChar(displayName)
      || codePointLength(serviceHours.trim()) > SUPPORT_SERVICE_HOURS_MAX_CHARS
      || hasControlChar(serviceHours)
    ) {
      formError.value = `客服名称需为 1 至 ${SUPPORT_DISPLAY_NAME_MAX_CHARS} 字，联系时间最多 ${SUPPORT_SERVICE_HOURS_MAX_CHARS} 字`
      return
    }
    if (!SUPPORT_WECHAT_ID_PATTERN.test(wechatId)) {
      formError.value = '请填写正确的微信号'
      return
    }
    if (draft.qr_code && !safeQr(draft.qr_code)) {
      formError.value = '二维码图片格式无效'
      return
    }
  } else if (!draft.name.trim() || (draft.kind === 'fixed' && (!Number.isInteger(draft.seats) || draft.seats < 1 || draft.seats > 10000))) { formError.value = '请检查套餐名称和人数'; return }
  if (diffRows.value.every(r => !r.changed)) { formError.value = '没有需要保存的变更'; return }
  requireReauth.value = Date.now() >= new Date(session.value.write_authorized_until).getTime()
  modal.value.step = 'review'
}
const diffRows = computed(() => {
  if (!modal.value || modal.value.kind === 'audit') return []
  const before = modal.value.original
  const row = (label, old, value, changed = (old ?? '—') !== (value ?? '—')) =>
    ({ label, before: old ?? '—', after: value ?? '—', changed })
  if (modal.value.kind === 'support') {
    const oldHours = before.service_hours ?? ''
    const newHours = draft.service_hours.trim()
    return [row('客服名称', before.display_name, draft.display_name.trim()), row('微信号', before.wechat_id, draft.wechat_id.trim()),
      row('联系时间', oldHours || '（未填写）', newHours || '（未填写）', oldHours !== newHours),
      row(
        '添加好友二维码',
        before.qr_code ? '已设置' : '未设置',
        draft.qr_code === before.qr_code
          ? (before.qr_code ? '已设置' : '未设置')
          : draft.qr_code ? (before.qr_code ? '已更换' : '已设置') : '未设置',
      )]
  }
  if (modal.value.kind === 'grant') {
    const planName = draft.plan_id === before.plan_id ? before.plan_name : plans.value.find(p => p.id === draft.plan_id)?.name
    const changedPlan = before.plan_id !== draft.plan_id
    const sameName = changedPlan && before.plan_name === planName
    return [row('套餐', sameName ? before.plan_name + ' (' + before.plan_id + ')' : before.plan_name,
      sameName ? planName + ' (' + draft.plan_id + ')' : planName, changedPlan), row('付费名额', before.seat_limit, draft.seat_limit), row('付费生效后总名额', before.seat_limit == null ? 1 : before.seat_limit + 1, draft.seat_limit + 1),
      row('开始日期', dateText(before.starts_on), dateText(draft.starts_on)), row('到期日期', dateText(before.ends_on), dateText(draft.ends_on)),
      row('访问设置', before.version ? (before.paused ? '暂停' : '正常') : '未开通', draft.paused ? '暂停' : '正常')]
  }
  return [row('套餐名称', before?.name, draft.name.trim()), row('类型', before ? (before.kind === 'fixed' ? '固定人数' : '自定义人数') : null, draft.kind === 'fixed' ? '固定人数' : '自定义人数'),
    row('人数', before?.kind === 'custom' ? '自定义' : before?.seats, draft.kind === 'custom' ? '自定义' : draft.seats),
    row('状态', before ? (before.enabled ? '可选' : '已停用') : null, draft.enabled ? '可选' : '已停用')]
})
async function save() {
  if (busy.value) return
  busy.value = true; formError.value = ''
  try {
    if (requireReauth.value) {
      const result = await client.request('/session/reauth', 'POST', { code: verificationCode.value })
      session.value.write_authorized_until = result.write_authorized_until; requireReauth.value = false; verificationCode.value = ''
    }
    if (modal.value.kind === 'support') {
      const { display_name, wechat_id, service_hours, qr_code, expected_version, reason } = draft
      await client.request('/support-contact', 'PUT', { display_name: display_name.trim(), wechat_id: wechat_id.trim(), service_hours: service_hours.trim(), qr_code, expected_version, reason: reason.trim() })
    } else if (modal.value.kind === 'grant') {
      const { plan_id, seat_limit, starts_on, ends_on, paused, expected_version, reason } = draft
      await client.request(`/users/${modal.value.original.id}/grant`, 'PUT', { plan_id, seat_limit, starts_on, ends_on, paused, expected_version, reason: reason.trim() })
    } else {
      const { name, kind, seats, enabled, expected_version, reason } = draft
      const id = modal.value.original?.id
      await client.request(`/plans${id ? `/${id}` : ''}`, id ? 'PUT' : 'POST', { name: name.trim(), kind, seats: kind === 'custom' ? null : seats, enabled, expected_version, reason: reason.trim() })
    }
    closeModal(true); notice.value = '已保存，变更记录已同步写入'; await load()
  } catch (err) { handleError(err, true) }
  finally { busy.value = false }
}
async function userAudit(user) {
  view.value = 'audit'; page.value = 1; auditTarget.value = user.id; auditName.value = user.username; notice.value = ''; await load()
}
const startsOnChangedForExistingGrant = computed(() => Boolean(
  modal.value?.kind === 'grant'
  && modal.value.original?.version
  && modal.value.original?.starts_on
  && draft.starts_on
  && draft.starts_on !== modal.value.original.starts_on,
))
const auditRows = computed(() => {
  const record = modal.value?.record
  if (!record) return []
  const labels = { name: '套餐名称', kind: '类型', seats: '付费名额', enabled: '启用', plan_name: '套餐', seat_limit: '付费名额', starts_on: '开始日期', ends_on: '到期日期', paused: '暂停付费名额', display_name: '客服名称', wechat_id: '微信号', service_hours: '联系时间', version: '版本' }
  const format = (key, value) => {
    if (value == null) return '—'
    if (typeof value === 'boolean') return value ? '是' : '否'
    if (key === 'kind') return value === 'fixed' ? '固定人数' : value === 'custom' ? '自定义人数' : String(value)
    return String(value)
  }
  const rows = Object.entries(labels).filter(([key]) => key in (record.before_value || {}) || key in (record.after_value || {}))
    .map(([key, label]) => ({ label, before: format(key, record.before_value?.[key]), after: format(key, record.after_value?.[key]) }))
  if (record.action === 'support_update') {
    const beforeFp = record.before_value?.qr_fingerprint || ''
    const afterFp = record.after_value?.qr_fingerprint || ''
    const beforeHasQr = hasQrFingerprint(beforeFp)
    const afterHasQr = hasQrFingerprint(afterFp)
    rows.push({
      label: '添加好友二维码',
      before: beforeHasQr ? '已设置' : '未设置',
      after: !beforeHasQr && !afterHasQr
        ? '未设置'
        : beforeFp === afterFp
          ? '已设置'
          : afterHasQr ? (beforeHasQr ? '已更换' : '已设置') : '已移除',
    })
  }
  return rows
})
onMounted(async () => {
  window.addEventListener('pointerdown', activity, { passive: true })
  window.addEventListener('keydown', activity)
  window.addEventListener('keydown', focusSearch)
  activityTimer = window.setInterval(async () => {
    if (!session.value || busy.value) return
    if (Date.now() - lastActivity >= 15 * 60 * 1000 || Date.now() >= new Date(session.value.expires_at).getTime()) {
      // Hide sensitive data immediately; track the in-flight logout so a fast re-login cannot be evicted by a late Set-Cookie.
      const logoutTask = client.request('/session/logout', 'POST').catch(() => {}).finally(() => {
        if (pendingLogout === logoutTask) pendingLogout = null
      })
      pendingLogout = logoutTask
      clearSession(); error.value = '登录已超时，请重新登录'
    }
  }, 15000)
  try { session.value = await client.request('/session'); await load() }
  catch (err) { if (err.status !== 401) error.value = err.message }
  finally { starting.value = false }
})
onUnmounted(() => {
  window.clearInterval(activityTimer)
  window.clearTimeout(searchTimer)
  window.removeEventListener('pointerdown', activity)
  window.removeEventListener('keydown', activity)
  window.removeEventListener('keydown', focusSearch)
})
</script>

<template>
  <div class="admin-shell">
    <header v-if="starting || !session" class="topbar">
      <a class="brand" href="https://tktiku.cn/" aria-label="TK 官网"><img :src="logoUrl" alt="TK"><span>管理控制台</span></a>
    </header>
    <main v-if="starting" class="login-area" aria-live="polite">正在检查登录状态…</main>
    <main v-else-if="!session" class="login-area">
      <form class="login-form" @submit.prevent="signIn">
        <h1>管理员登录</h1>
        <label>账号<input v-model="login.account" name="username" autocomplete="username" maxlength="320" required></label>
        <label>密码<input v-model="login.password" name="password" type="password" autocomplete="current-password" maxlength="1024" required></label>
        <label>动态验证码<input v-model="login.code" name="otp" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" placeholder="验证器中的 6 位数字" required></label>
        <p v-if="error" class="error-message" role="alert">{{ error }}</p>
        <button class="primary" :disabled="busy">{{ busy ? '正在验证…' : '登录' }}</button>
        <p class="muted small">仅限已开通管理权限的账号</p>
      </form>
    </main>
    <div v-else class="workspace">
      <aside class="sidebar">
        <a class="brand" href="https://tktiku.cn/" aria-label="TK 官网"><img :src="logoUrl" alt="TK"><span>管理控制台</span></a>
        <nav aria-label="管理功能">
          <p class="sidebar-label">小程序服务</p>
          <button v-for="(title, key) in titles" :key="key" :title="title" :aria-label="title" :aria-current="view === key ? 'page' : undefined" @click="navigate(key)">
            <AdminIcon :name="key" /><span>{{ title }}</span>
          </button>
        </nav>
        <div class="account">
          <span class="account-icon"><AdminIcon name="account" /></span>
          <span class="account-name" :title="session.username">{{ session.username }}</span>
          <button class="icon-button" title="退出" :disabled="busy" @click="signOut"><AdminIcon name="logout" /><span class="sr-only">退出</span></button>
        </div>
      </aside>
      <main class="content" :aria-busy="loading">
        <div class="page-heading">
          <div><h1>{{ titles[view] }}</h1><p class="muted small">{{ descriptions[view] }}</p></div>
          <form v-if="view === 'users'" class="search" role="search" @submit.prevent="queryUsers()">
            <button class="icon-button" aria-label="查询" title="查询"><AdminIcon name="search" /></button>
            <input ref="searchInput" v-model="search" type="search" aria-label="搜索用户" aria-keyshortcuts="/" placeholder="搜索用户名、邮箱或编号" maxlength="100" autocomplete="off" @input="scheduleSearch" @keydown.esc="escapeSearch">
            <button v-if="search" class="icon-button" type="button" aria-label="清空搜索" @click="clearSearch"><AdminIcon name="close" :size="16" /></button>
            <kbd v-else aria-hidden="true">/</kbd>
          </form>
          <button v-else-if="view === 'plans'" class="primary" @click="editPlan(null)">新增套餐</button>
        </div>
        <p v-if="notice" class="notice" role="status">{{ notice }}</p>
        <p v-if="error" class="error-message" role="alert">{{ error }} <button class="text-button" @click="load()">重试</button></p>
        <div v-if="view === 'users'" class="user-tools">
          <div class="filters" role="group" aria-label="授权状态">
            <button v-for="(label, key) in filters" :key="key" :aria-pressed="status === key" @click="status = key; queryUsers()">
              {{ label }}<span v-if="statusCounts && !error" :class="{ pending: loading }">{{ statusCounts[key] }}</span>
            </button>
          </div>
          <button class="text-button muted seat-help" @click="showModal({ kind: 'seats' })"><AdminIcon name="info" :size="16" />名额说明</button>
          <select v-if="statusCounts" v-model="sort" class="mobile-sort" aria-label="用户排序" @change="queryUsers()">
            <option value="">默认排序</option>
            <option value="seats_asc">名额从少到多</option><option value="seats_desc">名额从多到少</option>
            <option value="ends_asc">到期日从早到晚</option><option value="ends_desc">到期日从晚到早</option>
          </select>
        </div>
        <div v-else-if="view === 'audit'" class="toolbar"><span>{{ auditName ? `${auditName} 的记录` : '全部记录' }}</span><button v-if="auditTarget" class="text-button" @click="auditTarget = ''; auditName = ''; page = 1; load()">查看全部</button><button class="align-right" @click="load()">刷新</button></div>
        <p v-if="loading && !sorting" class="empty" role="status">正在加载…</p>
        <section v-else-if="view === 'support' && support" class="support-settings">
          <img v-if="safeQr(support.qr_code)" class="support-qr-preview" :src="safeQr(support.qr_code)" alt="客服添加好友二维码">
          <div class="support-settings-details">
            <dl class="details"><dt>客服名称</dt><dd>{{ support.display_name }}</dd><dt>微信号</dt><dd>{{ support.wechat_id }}</dd><dt>联系时间</dt><dd>{{ support.service_hours || '未设置' }}</dd></dl>
            <button class="primary" @click="editSupport">编辑客服信息</button>
          </div>
        </section>
        <div v-else-if="!items.length && !error && !sorting" class="empty">
          <template v-if="view === 'users' && page > 1">
            <p>当前页已无记录</p>
            <button class="text-button" @click="page = 1; load()">返回第一页</button>
          </template>
          <p v-else>{{ view === 'audit' ? '暂无变更记录' : '没有符合条件的记录' }}</p>
          <button v-if="view === 'users' && (search || status !== 'all')" class="text-button" @click="status = 'all'; clearSearch()">清空筛选</button>
        </div>
        <div v-else-if="items.length || sorting" class="table-wrap">
          <table v-if="view === 'users'" class="data-table users-table">
            <thead><tr>
              <th>用户 / 账号</th><th>授权状态</th>
              <th :aria-sort="sortDirection('seats')">
                <button v-if="statusCounts" @click="toggleSort('seats')">{{ sortLabels.seats }}<AdminIcon :name="sortDirection('seats') || 'sort'" :size="14" /></button>
                <template v-else>{{ sortLabels.seats }}</template>
              </th>
              <th>付费套餐</th>
              <th :aria-sort="sortDirection('ends')">
                <button v-if="statusCounts" @click="toggleSort('ends')">{{ sortLabels.ends }}<AdminIcon :name="sortDirection('ends') || 'sort'" :size="14" /></button>
                <template v-else>{{ sortLabels.ends }}</template>
              </th>
              <th class="right">操作</th>
            </tr></thead>
            <tbody v-if="sorting"><tr><td colspan="6" class="empty" role="status">正在加载…</td></tr></tbody>
            <tbody v-else><tr v-for="user in items" :key="user.id">
              <td>
                <div class="identity">
                  <span class="avatar" aria-hidden="true" :class="avatarColor(user)">{{ avatarText(user) }}</span>
                  <div><strong>{{ user.username }}</strong><span class="secondary">{{ user.email || `ID ${user.id.slice(0, 8)}` }}</span></div>
                </div>
              </td>
              <td data-label="授权状态"><span class="status" :class="user.status">{{ statuses[user.status] }}</span></td>
              <td data-label="当前可用名额" class="numeric"><strong class="seats">{{ currentSeats(user) }}</strong> 位<span class="secondary">{{ seatSummary(user) }}</span></td>
              <td data-label="付费套餐">{{ user.plan_name || '未购买' }}<span v-if="user.seat_limit && user.status !== 'active'" class="secondary">付费 {{ user.seat_limit }} 位</span></td>
              <td data-label="付费到期日" class="numeric">
                {{ dateText(user.ends_on) }}
                <span v-if="user.starts_on" class="secondary">{{ dateText(user.starts_on) }} 起</span>
                <span v-else-if="user.status === 'free'" class="secondary">免费名额永久有效</span>
              </td>
              <td class="row-actions"><button class="text-button" :disabled="user.account_status !== 'active'" @click="editGrant(user)">{{ user.version ? '编辑授权' : '开通授权' }}</button><button class="text-button muted" @click="userAudit(user)">记录</button></td>
            </tr></tbody>
          </table>
          <table v-else-if="view === 'plans'" class="data-table">
            <thead><tr><th>套餐名称</th><th>类型</th><th>人数</th><th>状态</th><th class="right">操作</th></tr></thead>
            <tbody><tr v-for="plan in items" :key="plan.id"><td data-label="套餐">{{ plan.name }}</td><td data-label="类型">{{ plan.kind === 'fixed' ? '固定人数' : '自定义人数' }}</td><td data-label="人数">{{ plan.seats ?? '开通时填写' }}</td><td data-label="状态"><span class="status" :class="plan.enabled ? 'active' : 'paused'">{{ plan.enabled ? '可选' : '已停用' }}</span></td><td class="row-actions"><button class="text-button" @click="editPlan(plan)">编辑</button></td></tr></tbody>
          </table>
          <table v-else class="data-table">
            <thead><tr><th>时间 / 操作人</th><th>对象</th><th>操作</th><th>原因</th><th class="right">操作</th></tr></thead>
            <tbody><tr v-for="record in items" :key="record.id"><td data-label="时间 / 操作人" class="numeric">{{ timeText(record.created_at) }}<span class="secondary">{{ record.actor_name }}</span></td><td data-label="对象">{{ record.target_name }}</td><td data-label="操作">{{ actions[record.action] || record.action }}</td><td data-label="原因" class="reason-cell">{{ record.reason }}</td><td class="row-actions"><button class="text-button" @click="showModal({ kind: 'audit', record })">详情</button></td></tr></tbody>
          </table>
        </div>
        <div v-if="view === 'users' || view === 'audit'" class="pagination">
          <span class="muted small" role="status">{{ view === 'users' && userCount != null && !loading && !error ? `共 ${userCount} 位用户` : `第 ${page} 页` }}</span>
          <button :disabled="page === 1 || loading" title="上一页" @click="page--; load()"><AdminIcon name="previous" :size="16" /><span class="sr-only">上一页</span></button>
          <span class="page-number" aria-current="page">{{ page }}</span>
          <button :disabled="!hasMore || loading" title="下一页" @click="page++; load()"><AdminIcon name="next" :size="16" /><span class="sr-only">下一页</span></button>
        </div>
      </main>
    </div>
    <dialog ref="dialog" aria-labelledby="dialog-title" @cancel="onCancel">
      <template v-if="modal">
        <div class="dialog-heading"><h2 id="dialog-title">{{ dialogTitle }}</h2><button class="icon-button" :disabled="busy" aria-label="关闭" @click="closeModal()"><AdminIcon name="close" /><span class="sr-only">关闭</span></button></div>
        <div v-if="modal.kind === 'grant'" class="dialog-subtitle identity">
          <span class="avatar" :class="avatarColor(modal.original)" aria-hidden="true">{{ avatarText(modal.original) }}</span>
          <div><strong>{{ modal.original.username }}</strong><span class="secondary">{{ modal.original.email || modal.original.id }}</span></div>
        </div>
        <template v-if="modal.kind === 'seats'">
          <div class="seat-explanation">
            <strong>当前可用名额</strong>
            <p>每个正常账号有 1 位永久免费名额。付费授权生效后，另加实际开通的付费名额。这里显示名额上限，不扣除已经加入的学员。</p>
            <strong>付费名额</strong>
            <p>付费授权到期、暂停或尚未生效时，仅保留免费名额。停用的账号没有可用名额。有效期按北京时间计算，包含到期当天。</p>
          </div>
          <div class="dialog-actions"><button class="primary" :disabled="busy" @click="closeModal()">知道了</button></div>
        </template>
        <template v-else-if="modal.kind === 'audit'">
          <dl class="details"><dt>操作</dt><dd>{{ actions[modal.record.action] || modal.record.action }}</dd><dt>操作人</dt><dd>{{ modal.record.actor_name }}</dd><dt>对象</dt><dd>{{ modal.record.target_name }}</dd><dt>时间</dt><dd>{{ timeText(modal.record.created_at) }}</dd></dl>
          <table v-if="auditRows.length" class="diff-table"><thead><tr><th>项目</th><th>修改前</th><th>修改后</th></tr></thead><tbody><tr v-for="row in auditRows" :key="row.label" :class="{ changed: row.before !== row.after }"><td>{{ row.label }}</td><td>{{ row.before }}</td><td>{{ row.after }}</td></tr></tbody></table>
          <p class="reason-text">{{ modal.record.reason }}</p>
          <div class="dialog-actions"><button :disabled="busy" @click="closeModal()">关闭</button></div>
        </template>
        <form v-else-if="modal.step === 'edit'" @submit.prevent="review">
          <div v-if="modal.kind === 'grant'" class="form-grid">
            <label class="span-two">套餐<select v-model="draft.plan_id" required @change="selectPlan"><option value="" disabled>请选择套餐</option><option v-for="plan in planOptions" :key="plan.id" :value="plan.id">{{ plan.id === modal.original.plan_id && plan.name !== modal.original.plan_name ? `${modal.original.plan_name}（原授权）` : plan.name }}{{ plan.enabled ? '' : ' · 已停用' }}</option></select></label>
            <label>付费名额<input v-model.number="draft.seat_limit" type="number" min="1" max="10000" step="1" required></label>
            <label>付费名额状态<select v-model="draft.paused"><option :value="false">正常</option><option :value="true">暂停</option></select></label>
            <label>开始日期<input v-model="draft.starts_on" type="date" min="2020-01-01" max="2100-12-31" required></label>
            <label>到期日期<input v-model="draft.ends_on" type="date" :min="draft.starts_on || '2020-01-01'" max="2100-12-31" required></label>
          </div>
          <div v-else-if="modal.kind === 'support'" class="form-grid">
            <label>客服名称<input v-model="draft.display_name" name="display_name" :maxlength="SUPPORT_DISPLAY_NAME_MAX_CHARS * 2" required></label>
            <label>微信号<input v-model="draft.wechat_id" name="wechat_id" maxlength="20" required></label>
            <label class="span-two">联系时间（选填）<input v-model="draft.service_hours" name="service_hours" :maxlength="SUPPORT_SERVICE_HOURS_MAX_CHARS * 2"></label>
            <label class="span-two">添加好友二维码<input type="file" accept="image/jpeg,image/png" :disabled="imageReading" @change="selectSupportQr"><span class="muted small">JPG / PNG，最大 1 MB，宽高不超过 2048 像素</span></label>
            <div v-if="safeQr(draft.qr_code)" class="span-two support-image-edit"><img class="support-qr-preview" :src="safeQr(draft.qr_code)" alt="待保存的客服二维码"><button type="button" class="text-button" :disabled="imageReading" @click="draft.qr_code = ''">移除二维码</button></div>
          </div>
          <div v-else class="form-grid">
            <label class="span-two">套餐名称<input v-model="draft.name" maxlength="40" required></label>
            <label>类型<select v-model="draft.kind"><option value="fixed">固定人数</option><option value="custom">自定义人数</option></select></label>
            <label v-if="draft.kind === 'fixed'">人数<input v-model.number="draft.seats" type="number" min="1" max="10000" step="1" required></label>
            <label>状态<select v-model="draft.enabled"><option :value="true">可选</option><option :value="false">停用</option></select></label>
          </div>
          <label class="reason-field">调整原因<textarea v-model="draft.reason" rows="3" maxlength="300" required placeholder="填写开通依据或本次调整原因"></textarea></label>
          <p v-if="modal.kind === 'grant'" class="grant-note small">
            永久免费 1 位。<template v-if="Number.isInteger(draft.seat_limit) && draft.seat_limit > 0 && draft.seat_limit <= 10000">付费授权生效后共 {{ draft.seat_limit + 1 }} 位。</template>
            <template v-if="draft.paused">暂停期间仅保留免费名额。</template>到期日包含当天（北京时间）。
          </p>
          <p v-if="startsOnChangedForExistingGrant" class="error-message" role="alert">注意：修改已有授权的开始日期会开启新的付费周期，旧周期内已占付费名额的学员需由教师重新启用。</p>
          <p v-if="formError" class="error-message" role="alert">{{ formError }}</p>
          <div class="dialog-actions"><button type="button" :disabled="busy" @click="closeModal()">取消</button><button class="primary">核对变更</button></div>
        </form>
        <form v-else @submit.prevent="save">
          <table class="diff-table"><thead><tr><th>项目</th><th>修改前</th><th>修改后</th></tr></thead><tbody><tr v-for="row in diffRows" :key="row.label" :class="{ changed: row.changed }"><td>{{ row.label }}</td><td>{{ row.before }}</td><td>{{ row.after }}<span v-if="!row.changed" class="unchanged">未变</span></td></tr></tbody></table>
          <p v-if="startsOnChangedForExistingGrant" class="error-message" role="alert">注意：本次变更修改了开始日期，保存后会开启新的付费周期，现有付费学员将转为待教师重新启用。</p>
          <p class="reason-text">{{ draft.reason }}</p>
          <label v-if="requireReauth">动态验证码<input v-model="verificationCode" inputmode="numeric" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required></label>
          <p v-if="formError" class="error-message" role="alert">{{ formError }}</p>
          <div class="dialog-actions"><button type="button" :disabled="busy" @click="modal.step = 'edit'; formError = ''">返回修改</button><button class="primary" :disabled="busy">{{ busy ? '正在保存…' : '确认保存' }}</button></div>
        </form>
      </template>
    </dialog>
  </div>
</template>

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushPromises, mount } from '@vue/test-utils'
import AdminApp from './AdminApp.vue'

let wrapper
const dialogDescriptors = Object.fromEntries(['showModal', 'close'].map(key => [key, Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, key)]))
const owner = { id: '11111111-1111-4111-8111-111111111111', username: '<img src=x onerror=alert(1)>',
  email: null, account_status: 'active', plan_id: 'p50', plan_name: '50 人包', seat_limit: 50,
  starts_on: '2026-09-01', ends_on: '2027-08-31', paused: false, version: 1, status: 'active' }
const session = { username: '测试管理员', csrf_token: 'test-csrf', expires_at: new Date(Date.now() + 7200000).toISOString(),
  write_authorized_until: new Date(Date.now() + 600000).toISOString() }

beforeEach(() => {
  Object.defineProperty(HTMLDialogElement.prototype, 'showModal', { configurable: true, value() { this.open = true } })
  Object.defineProperty(HTMLDialogElement.prototype, 'close', { configurable: true, value() { this.open = false } })
  vi.stubGlobal('fetch', vi.fn(async (url) => ({ ok: true, status: 200,
    json: async () => url.endsWith('/session') ? session : url.endsWith('/plans') ?
      { items: [{ id: 'p50', name: '50 人包', kind: 'fixed', seats: 50, enabled: true, version: 1 }] } :
      { items: [{ ...owner }], page: 1, has_more: false } })))
})
afterEach(() => {
  wrapper?.unmount(); vi.restoreAllMocks(); vi.unstubAllGlobals()
  for (const [key, descriptor] of Object.entries(dialogDescriptors)) {
    if (descriptor) Object.defineProperty(HTMLDialogElement.prototype, key, descriptor)
    else Reflect.deleteProperty(HTMLDialogElement.prototype, key)
  }
})

describe('administrator console', () => {
  it('saves contact changes with a revision and preserves the QR image', async () => {
    const contact = { display_name: 'TK试题题库', wechat_id: 'Ai_chatgpt_01', service_hours: '', qr_code: 'data:image/png;base64,aGVsbG8=', version: 3 }
    fetch.mockImplementation(async url => ({ ok: true, status: 200, json: async () => url.endsWith('/session') ? session : url.endsWith('/support-contact') ? contact : { items: [], has_more: false } }))
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.findAll('button').find(b => b.text() === '客服信息').trigger('click'); await flushPromises()
    expect(wrapper.find('.pagination').exists()).toBe(false)
    await wrapper.findAll('button').find(b => b.text() === '编辑客服信息').trigger('click'); await flushPromises()
    await wrapper.get('input[name="wechat_id"]').setValue('TK_support_02')
    await wrapper.get('dialog textarea').setValue('更新工作微信')
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.get('dialog').text()).toContain('Ai_chatgpt_01')
    expect(wrapper.get('dialog').text()).toContain('TK_support_02')
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    const save = fetch.mock.calls.find(([, options]) => options.method === 'PUT')
    expect(save[0]).toBe('/admin-api/v1/support-contact')
    expect(JSON.parse(save[1].body)).toMatchObject({ wechat_id: 'TK_support_02', expected_version: 3, qr_code: contact.qr_code })
  })
  it('aligns support contact field length (by Unicode code points) and control character checks with cloud rules', async () => {
    const contact = { display_name: 'TK试题题库', wechat_id: 'Ai_chatgpt_01', service_hours: '', qr_code: 'data:image/png;base64,aGVsbG8=', version: 3 }
    fetch.mockImplementation(async url => ({ ok: true, status: 200, json: async () => url.endsWith('/session') ? session : url.endsWith('/support-contact') ? contact : { items: [], has_more: false } }))
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.findAll('button').find(b => b.text() === '客服信息').trigger('click'); await flushPromises()
    await wrapper.findAll('button').find(b => b.text() === '编辑客服信息').trigger('click'); await flushPromises()

    // 41 字客服名称、81 字联系时间、含控制字符均应在核对前被拦截
    await wrapper.get('dialog textarea').setValue('核对校验规则')
    await wrapper.get('input[name="display_name"]').setValue('字'.repeat(41))
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.get('dialog .error-message').text()).toContain('1 至 40 字')

    await wrapper.get('input[name="display_name"]').setValue('合法名称')
    await wrapper.get('input[name="service_hours"]').setValue('时'.repeat(81))
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.get('dialog .error-message').text()).toContain('最多 80 字')

    await wrapper.get('input[name="service_hours"]').setValue('工作日\u00079点')
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.get('dialog .error-message').text()).toContain('1 至 40 字')

    // 40 个非 BMP emoji 名称 + 80 个非 BMP emoji 联系时间（与 Rust chars().count() 一致）应正常进入核对页
    const emojiName40 = '😀'.repeat(40)
    const emojiHours80 = '⏰'.repeat(80)
    await wrapper.get('input[name="display_name"]').setValue(emojiName40)
    await wrapper.get('input[name="service_hours"]').setValue(emojiHours80)
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.find('dialog .diff-table').exists()).toBe(true)
    expect(wrapper.get('dialog .diff-table').text()).toContain(emojiName40)
  })
  it('renders server-controlled text without executing markup', async () => {
    wrapper = mount(AdminApp)
    await flushPromises()
    expect(wrapper.text()).toContain(owner.username)
    expect(wrapper.find('.data-table img').exists()).toBe(false)
    expect(wrapper.find('.data-table').html()).toContain('&lt;img')
  })
  it('shows the permanent free seat separately from a five-person paid package', async () => {
    fetch.mockImplementation(async url => ({ ok: true, status: 200,
      json: async () => url.endsWith('/session') ? session : { items: [{ ...owner, plan_name: '5 人包', seat_limit: 5, total_seats: 6 }], page: 1, has_more: false } }))
    wrapper = mount(AdminApp); await flushPromises()
    expect(wrapper.get('.users-table').text()).toContain('永久免费 1 位 + 付费 5 位')
    expect(wrapper.get('.users-table').text()).toContain('6')
  })
  it('reviews seat changes while preserving both authorization dates', async () => {
    wrapper = mount(AdminApp)
    await flushPromises()
    const button = wrapper.findAll('button').find(b => b.text() === '编辑授权')
    await button.trigger('click'); await flushPromises()
    await wrapper.find('dialog input[type=number]').setValue(80)
    await wrapper.find('dialog textarea').setValue('增加人数')
    await wrapper.find('dialog form').trigger('submit'); await flushPromises()
    expect(wrapper.find('dialog').text()).toContain('2027/08/31')
    expect(wrapper.find('dialog').text()).toContain('2026/09/01')
    await wrapper.find('dialog form').trigger('submit'); await flushPromises()
    const save = fetch.mock.calls.find(([, options]) => options.method === 'PUT')
    expect(JSON.parse(save[1].body)).toMatchObject({ seat_limit: 80, starts_on: '2026-09-01', ends_on: '2027-08-31', expected_version: 1 })
  })
  it('removes private table content when the server rejects an expired session', async () => {
    wrapper = mount(AdminApp); await flushPromises()
    fetch.mockResolvedValueOnce({ ok: false, status: 401, json: async () => ({ error: { code: 'UNAUTHORIZED', message: '过期' } }) })
    await wrapper.findAll('button').find(b => b.text() === '套餐设置').trigger('click'); await flushPromises()
    expect(wrapper.text()).toContain('管理员登录')
    expect(wrapper.text()).not.toContain(owner.username)
  })
  it('warns when changing starts_on of an existing grant and resets filters on logout', async () => {
    wrapper = mount(AdminApp)
    await flushPromises()
    await wrapper.findAll('button').find(b => b.text() === '编辑授权').trigger('click')
    await flushPromises()
    const dateInputs = wrapper.findAll('dialog input[type="date"]')
    await dateInputs[0].setValue('2026-10-01')
    expect(wrapper.get('dialog').text()).toContain('开启新的付费周期')
    await wrapper.get('dialog textarea').setValue('顺延起始日')
    await wrapper.get('dialog form').trigger('submit')
    await flushPromises()
    expect(wrapper.get('dialog').text()).toContain('现有付费学员将转为待教师重新启用')
    await wrapper.findAll('dialog button').find(b => b.text() === '关闭').trigger('click')
    await wrapper.get('input[type="search"]').setValue('敏感搜索词')
    await wrapper.findAll('button').find(b => b.text() === '退出').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('管理员登录')
    expect(wrapper.text()).not.toContain('敏感搜索词')
  })
})

describe('user list controls', () => {
  const counts = { all: 83, active: 50, expired: 5, free: 11, paused: 12, scheduled: 3, disabled: 2 }
  const response = body => ({ ok: true, status: 200, json: async () => body })
  const usersQuery = () => new URL(fetch.mock.calls.at(-1)[0], 'http://localhost').searchParams
  const mockList = getUsers => fetch.mockImplementation(async url =>
    url.endsWith('/session') ? response(session) : getUsers(new URL(url, 'http://localhost').searchParams))

  it('returns to the last valid filtered page after saving the only matching grant without replaying the write', async () => {
    const list = []
    let paused = false
    fetch.mockImplementation(async (url, options) => {
      if (url.endsWith('/session')) return response(session)
      if (url.endsWith('/plans')) return response({ items: [
        { id: 'p50', name: '50 人包', kind: 'fixed', seats: 50, enabled: true },
      ] })
      if (options.method === 'PUT') {
        paused = JSON.parse(options.body).paused
        return response({ ok: true })
      }
      const params = Object.fromEntries(new URL(url, 'http://localhost').searchParams)
      list.push(params)
      const page = Number(params.page)
      const size = paused ? 50 : 51
      const items = page === 3 ? (paused ? [] : [owner]) : [{ ...owner, username: '林老师' }]
      return response({ items, page, has_more: page * 25 < size,
        status_counts: { all: 51, active: size, paused: 51 - size, scheduled: 0, free: 0, expired: 0, disabled: 0 } })
    })
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.get('input[type=search]').setValue('林')
    await wrapper.findAll('.filters button')[1].trigger('click'); await flushPromises()
    await wrapper.get('.users-table th button').trigger('click'); await flushPromises()
    for (let n = 0; n < 2; n++) {
      await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    }
    expect(wrapper.get('.page-number').text()).toBe('3')
    await wrapper.get('.row-actions button').trigger('click'); await flushPromises()
    await wrapper.findAll('dialog select')[1].setValue('true')
    await wrapper.get('dialog textarea').setValue('暂停授课')
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    await wrapper.get('dialog form').trigger('submit'); await flushPromises()
    expect(fetch.mock.calls.filter(([, options]) => options.method === 'PUT')).toHaveLength(1)
    expect(list.slice(-2)).toEqual(['3', '2'].map(page => ({ page, q: '林', status: 'active', sort: 'seats_asc' })))
    expect(wrapper.get('.notice').text()).toContain('已保存')
    expect(wrapper.get('.page-number').text()).toBe('2')
    expect(wrapper.get('.pagination').text()).toContain('共 50 位用户')
    expect(wrapper.get('.users-table').text()).toContain('林老师')
    expect(wrapper.get('[title="下一页"]').attributes('disabled')).toBeDefined()
  })

  it('retries an emptied legacy page at most once when the server omits counts', async () => {
    let empty = false
    mockList(() => response({ items: empty ? [] : [owner], has_more: !empty }))
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    empty = true
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    const pages = fetch.mock.calls.filter(([url]) => url.includes('/users?'))
      .map(([url]) => new URL(url, 'http://localhost').searchParams.get('page'))
    expect(pages).toEqual(['1', '2', '3', '2'])
    expect(wrapper.get('.page-number').text()).toBe('2')
    expect(wrapper.get('.empty').text()).toContain('当前页已无记录')
    await wrapper.get('.empty button').trigger('click'); await flushPromises()
    expect(usersQuery().get('page')).toBe('1')
  })

  it('resets to page one without requesting another page when the filtered count drops to zero', async () => {
    mockList(query => {
      const first = query.get('page') === '1'
      return response({ items: first ? [owner] : [], has_more: first,
        status_counts: first ? counts : { ...counts, all: 33, active: 0 } })
    })
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.findAll('.filters button')[1].trigger('click'); await flushPromises()
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    expect(usersQuery().get('page')).toBe('2')
    expect(wrapper.get('.page-number').text()).toBe('1')
    expect(wrapper.get('.pagination').text()).toContain('共 0 位用户')
    expect(wrapper.get('.empty').text()).toContain('没有符合条件的记录')
  })

  it('leaves Escape to the Chinese IME and clears a committed search on regular Escape', async () => {
    mockList(() => response({ items: [owner], has_more: false, status_counts: counts }))
    wrapper = mount(AdminApp); await flushPromises()
    const input = wrapper.get('input[type=search]')
    await input.setValue('林')
    await wrapper.get('form.search').trigger('submit'); await flushPromises()
    const requests = fetch.mock.calls.length
    const escape = isComposing => input.element.dispatchEvent(new KeyboardEvent('keydown',
      { key: 'Escape', isComposing, bubbles: true, cancelable: true }))
    expect(escape(true)).toBe(true)
    await input.trigger('compositionstart')
    expect(escape(false)).toBe(true)
    await flushPromises()
    expect(fetch.mock.calls).toHaveLength(requests)
    expect(input.element.value).toBe('林')
    await input.trigger('compositionend')
    expect(escape(false)).toBe(false)
    await flushPromises()
    expect(usersQuery().get('q')).toBe('')
    expect(input.element.value).toBe('')
  })

  it('keeps the focused sort button attached while waiting and does not steal focus after the response', async () => {
    let finish
    const rows = response({ items: [owner], has_more: false, status_counts: counts })
    mockList(params => params.has('sort') ? new Promise(resolve => { finish = resolve }) : rows)
    wrapper = mount(AdminApp, { attachTo: document.body }); await flushPromises()
    const button = wrapper.get('.users-table th button')
    button.element.focus()
    await button.trigger('click')
    expect(document.activeElement).toBe(button.element)
    expect(wrapper.get('.users-table tbody').text()).toContain('正在加载')
    expect(wrapper.find('.row-actions').exists()).toBe(false)
    finish(rows); await flushPromises()
    expect(document.activeElement).toBe(button.element)
    expect(wrapper.get('th[aria-sort]').attributes('aria-sort')).toBe('ascending')
    await button.trigger('click')
    const input = wrapper.get('input[type=search]').element
    input.focus()
    finish(rows); await flushPromises()
    expect(document.activeElement).toBe(input)
    expect(wrapper.get('th[aria-sort]').attributes('aria-sort')).toBe('descending')
  })

  it('uses server totals for each filter, keeps search and sort across pages, and resets to page one for filters', async () => {
    mockList(params => response({
      items: [owner], page: Number(params.get('page')), has_more: true, status_counts: counts,
    }))
    wrapper = mount(AdminApp); await flushPromises()
    expect(usersQuery().has('sort')).toBe(false)
    expect(wrapper.get('.pagination').text()).toContain('共 83 位用户')
    expect(wrapper.findAll('.filters span').map(b => b.text())).toEqual(['83', '50', '11', '5', '12', '3', '2'])
    await wrapper.get('input[type=search]').setValue(' 林 ')
    await wrapper.get('form.search').trigger('submit'); await flushPromises()
    await wrapper.findAll('.filters button')[1].trigger('click'); await flushPromises()
    expect(wrapper.get('.pagination').text()).toContain('共 50 位用户')
    for (const expected of ['seats_asc', 'seats_desc', null]) {
      await wrapper.get('.users-table th button').trigger('click'); await flushPromises()
      expect(usersQuery().get('sort')).toBe(expected)
    }
    await wrapper.findAll('.users-table th button')[1].trigger('click'); await flushPromises()
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    expect(Object.fromEntries(usersQuery())).toEqual({ page: '2', q: '林', status: 'active', sort: 'ends_asc' })
    await wrapper.findAll('.filters button').at(-1).trigger('click'); await flushPromises()
    expect(Object.fromEntries(usersQuery())).toEqual({ page: '1', q: '林', status: 'disabled', sort: 'ends_asc' })
    expect(wrapper.get('.pagination').text()).toContain('共 2 位用户')
  })

  it('supports the legacy API without making up totals or sorting only the loaded page', async () => {
    const disabled = { ...owner, id: '22222222', account_status: 'disabled', status: 'disabled', total_seats: 0,
      starts_on: null, ends_on: null, plan_name: null, seat_limit: null, version: null }
    const expired = { ...owner, id: '33333333', status: 'expired' }
    mockList(() => response({ items: [disabled, expired, owner], has_more: true }))
    wrapper = mount(AdminApp); await flushPromises()
    expect(wrapper.find('.filters span, .mobile-sort, .users-table th button').exists()).toBe(false)
    expect(wrapper.findAll('.seats').map(b => b.text())).toEqual(['0', '1', '51'])
    expect(wrapper.findAll('.users-table tbody tr')[0].get('button').attributes('disabled')).toBeDefined()
    expect(wrapper.findAll('.users-table tbody tr')[0].text()).not.toContain('免费名额永久有效')
    expect(wrapper.findAll('.users-table tbody tr')[1].text()).toContain('仅免费名额')
    expect(wrapper.findAll('.users-table tbody tr')[1].text()).toContain('付费 50 位')
    await wrapper.findAll('.filters button')[3].trigger('click'); await flushPromises()
    expect(Object.fromEntries(usersQuery())).toEqual({ page: '1', q: '', status: 'expired' })
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    expect(Object.fromEntries(usersQuery())).toEqual({ page: '2', q: '', status: 'expired' })
  })

  it('returns to the first page on a sorting API rollback without replaying writes', async () => {
    let rollback = false
    mockList(params => {
      if (rollback && params.has('sort')) return { ok: false, status: 400, json: async () => ({}) }
      return response({ items: [owner], has_more: true, status_counts: rollback ? undefined : counts })
    })
    wrapper = mount(AdminApp); await flushPromises()
    await wrapper.get('.users-table th button').trigger('click'); await flushPromises()
    expect(usersQuery().get('sort')).toBe('seats_asc')
    rollback = true
    await wrapper.get('[title="下一页"]').trigger('click'); await flushPromises()
    expect(fetch.mock.calls.at(-2)[0]).toContain('page=2')
    expect(Object.fromEntries(usersQuery())).toEqual({ page: '1', q: '', status: 'all' })
    expect(wrapper.get('.page-number').text()).toBe('1')
    expect(wrapper.get('.notice').text()).toContain('按默认顺序返回第一页')
    expect(wrapper.find('.filters span, .mobile-sort, .users-table th button, .error-message').exists()).toBe(false)
    expect(wrapper.get('.users-table').text()).toContain(owner.username)
    expect(fetch.mock.calls.every(([, options]) => options.method === 'GET')).toBe(true)
  })

  it('discards replies during the search delay and cancels pending search when switching pages', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    let resolveStale
    const stale = new Promise(resolve => { resolveStale = resolve })
    try {
      mockList(params => params.get('q') === '旧' ? stale : response({ items: [], has_more: false, status_counts: counts }))
      wrapper = mount(AdminApp); await flushPromises()
      await wrapper.get('input[type=search]').setValue('旧')
      await vi.advanceTimersByTimeAsync(300)
      expect(usersQuery().get('q')).toBe('旧')
      await wrapper.get('input[type=search]').setValue('新')
      resolveStale(response({ items: [owner], has_more: true, status_counts: counts }))
      await flushPromises()
      expect(wrapper.find('.users-table').exists()).toBe(false)
      await wrapper.get('nav button[title="套餐设置"]').trigger('click')
      await vi.advanceTimersByTimeAsync(500)
      expect(fetch.mock.calls.filter(([url]) => url.endsWith('/plans'))).toHaveLength(1)
      expect(fetch.mock.calls.some(([url]) => url.includes(encodeURIComponent('新')))).toBe(false)
    } finally {
      vi.useRealTimers()
    }
  })
})

it.each([true, false])('writes the chosen plan ID to the selected owner when snapshot names match (%s)', async sameName => {
  const oldPlan = { id: 'p50', name: '旧套餐已改名', kind: 'fixed', seats: 50, enabled: true, version: 2 }
  const newPlan = { ...oldPlan, id: 'pnew', name: sameName ? '50 人包' : '新的 50 人包', version: 1 }
  fetch.mockImplementation(async url => ({ ok: true, status: 200, json: async () => {
    if (url.endsWith('/session')) return session
    if (url.endsWith('/plans')) return { items: [oldPlan, newPlan] }
    return { items: [owner], page: 1, has_more: false }
  } }))
  wrapper = mount(AdminApp)
  await flushPromises()
  await wrapper.findAll('button').find(button => button.text() === '编辑授权').trigger('click')
  await flushPromises()
  await wrapper.get('dialog select').setValue(newPlan.id)
  await wrapper.get('dialog textarea').setValue('切换至新建的套餐记录')
  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()
  expect(wrapper.find('.diff-table').exists()).toBe(true)
  if (sameName) expect(wrapper.get('.diff-table').text()).toContain(newPlan.id)
  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()
  const write = fetch.mock.calls.find(([, options]) => options.method === 'PUT')
  expect(write[0]).toContain('/users/' + owner.id + '/grant')
  expect(JSON.parse(write[1].body)).toMatchObject({ plan_id: newPlan.id, expected_version: owner.version })
})

it('treats the empty-string SHA-256 fingerprint as unset in support_update audit details', async () => {
  const emptySha256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
  const removedRecord = {
    id: 'audit-1',
    created_at: '2026-11-24T10:00:00.000Z',
    actor_name: '测试管理员',
    target_name: '客服信息',
    action: 'support_update',
    reason: '移除旧二维码',
    before_value: { display_name: 'TK客服', qr_fingerprint: 'a'.repeat(64) },
    after_value: { display_name: 'TK客服', qr_fingerprint: emptySha256 },
  }
  const untouchedEmptyRecord = {
    id: 'audit-2',
    created_at: '2026-11-24T10:05:00.000Z',
    actor_name: '测试管理员',
    target_name: '客服信息',
    action: 'support_update',
    reason: '仅修改名称',
    before_value: { display_name: 'TK客服', qr_fingerprint: emptySha256 },
    after_value: { display_name: 'TK新客服', qr_fingerprint: emptySha256 },
  }
  fetch.mockImplementation(async url => ({
    ok: true,
    status: 200,
    json: async () => (url.endsWith('/session')
      ? session
      : url.includes('/audit')
        ? { items: [removedRecord, untouchedEmptyRecord], has_more: false }
        : { items: [], has_more: false }),
  }))
  wrapper = mount(AdminApp)
  await flushPromises()
  await wrapper.findAll('button').find(b => b.text() === '变更记录').trigger('click')
  await flushPromises()
  const detailButtons = wrapper.findAll('tbody button').filter(b => b.text() === '详情')
  await detailButtons[0].trigger('click')
  await flushPromises()
  const firstQrRow = wrapper.findAll('.diff-table tbody tr').find(tr => tr.text().includes('添加好友二维码'))
  expect(firstQrRow.text()).toContain('已设置')
  expect(firstQrRow.text()).toContain('已移除')
  await wrapper.findAll('dialog button').find(b => b.text() === '关闭').trigger('click')
  await detailButtons[1].trigger('click')
  await flushPromises()
  const secondQrRow = wrapper.findAll('.diff-table tbody tr').find(tr => tr.text().includes('添加好友二维码'))
  expect(secondQrRow.text()).toContain('未设置')
  expect(secondQrRow.text()).not.toContain('已设置')
})

it('shows unset instead of removed when legacy empty qr_fingerprint switches to empty-string SHA-256', async () => {
  const emptySha256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'
  const record = {
    id: 'audit-legacy-unset',
    created_at: '2026-11-24T10:10:00.000Z',
    actor_name: '测试管理员',
    target_name: '客服信息',
    action: 'support_update',
    reason: '仅更新联系时间',
    before_value: { display_name: 'TK客服', qr_fingerprint: '' },
    after_value: { display_name: 'TK客服', qr_fingerprint: emptySha256 },
  }
  fetch.mockImplementation(async url => ({
    ok: true,
    status: 200,
    json: async () => (url.endsWith('/session')
      ? session
      : url.includes('/audit')
        ? { items: [record], has_more: false }
        : { items: [], has_more: false }),
  }))
  wrapper = mount(AdminApp)
  await flushPromises()
  await wrapper.findAll('button').find(b => b.text() === '变更记录').trigger('click')
  await flushPromises()
  await wrapper.findAll('tbody button').find(b => b.text() === '详情').trigger('click')
  await flushPromises()
  const qrRow = wrapper.findAll('.diff-table tbody tr').find(tr => tr.text().includes('添加好友二维码'))
  expect(qrRow.text()).toContain('未设置')
  expect(qrRow.text()).not.toContain('已移除')
})

it('waits for slow idle logout before sending the new login', async () => {
  vi.useFakeTimers({ toFake: ['Date', 'setInterval', 'clearInterval', 'setTimeout', 'clearTimeout'] })
  const events = []
  const response = body => ({ ok: true, status: 200, json: async () => body })
  let finishLogout
  const logoutReply = new Promise(resolve => { finishLogout = resolve })
  fetch.mockImplementation(async url => {
    if (url.endsWith('/session/logout')) {
      events.push('logout sent')
      await logoutReply
      events.push('logout completed')
      return response({ ok: true })
    }
    if (url.endsWith('/session/login')) {
      events.push('login sent')
      return response({ ...session, username: '新会话' })
    }
    if (url.endsWith('/session')) return response(session)
    return response({ items: [], has_more: false })
  })
  wrapper = mount(AdminApp)
  try {
    await flushPromises()
    await vi.advanceTimersByTimeAsync(15 * 60 * 1000)
    await flushPromises()
    await wrapper.get('form.login-form').trigger('submit')
    await vi.advanceTimersByTimeAsync(1550)
    await flushPromises()
    expect(events).toEqual(['logout sent'])
    expect(wrapper.find('form.login-form').exists()).toBe(true)

    finishLogout()
    await flushPromises()
    expect(wrapper.get('.account').text()).toContain('新会话')
    expect(events).toEqual(['logout sent', 'logout completed', 'login sent'])
  } finally {
    finishLogout()
    vi.useRealTimers()
  }
})

it('does not close the modal when close or cancel buttons are clicked while busy', async () => {
  let resolveSave
  const saveReply = new Promise(resolve => { resolveSave = resolve })
  let resolveLogout
  const logoutReply = new Promise(resolve => { resolveLogout = resolve })
  const auditRecord = {
    id: 'audit-busy-1',
    created_at: '2026-11-28T10:00:00.000Z',
    actor_name: '测试管理员',
    target_name: '测试对象',
    action: 'grant_update',
    reason: '测试详情',
    before_value: { seat_limit: 5 },
    after_value: { seat_limit: 10 },
  }

  fetch.mockImplementation(async (url, options) => {
    if (options?.method === 'PUT' && url.includes('/grant')) {
      await saveReply
      return { ok: true, status: 200, json: async () => ({ ok: true }) }
    }
    if (options?.method === 'POST' && url.endsWith('/session/logout')) {
      await logoutReply
      return { ok: true, status: 200, json: async () => ({ ok: true }) }
    }
    return {
      ok: true,
      status: 200,
      json: async () => (url.endsWith('/session')
        ? session
        : url.endsWith('/plans')
          ? { items: [{ id: 'p50', name: '50 人包', kind: 'fixed', seats: 50, enabled: true, version: 1 }] }
          : url.includes('/audit')
            ? { items: [auditRecord], page: 1, has_more: false }
            : { items: [{ ...owner }], page: 1, has_more: false }),
    }
  })

  wrapper = mount(AdminApp)
  try {
    await flushPromises()
    // 1. 核对提交处于 busy 态：头部“关闭”按钮禁用，即使强制派发 click（避免传入 Event 当作 force=true）也不关闭模态框
    await wrapper.findAll('button').find(b => b.text() === '编辑授权').trigger('click')
    await flushPromises()
    await wrapper.get('dialog input[type="number"]').setValue(60)
    await wrapper.get('dialog textarea').setValue('提交期间禁止关闭')
    await wrapper.get('dialog form').trigger('submit')
    await flushPromises()

    const submitPromise = wrapper.get('dialog form').trigger('submit')
    await flushPromises()
    const headerClose = wrapper.get('dialog .dialog-heading button')
    expect(headerClose.attributes('disabled')).toBeDefined()
    headerClose.element.disabled = false
    await headerClose.trigger('click')
    await flushPromises()
    expect(wrapper.get('dialog').element.open).toBe(true)
    expect(wrapper.find('dialog .diff-table').exists()).toBe(true)

    resolveSave()
    await submitPromise
    await flushPromises()
    expect(wrapper.get('dialog').element.open).toBe(false)

    // 2. 编辑态“取消”按钮在 busy 态禁用且不因 Event 入参误关弹窗
    await wrapper.findAll('button').find(b => b.text() === '编辑授权').trigger('click')
    await flushPromises()
    const signOutPromise = wrapper.findAll('button').find(b => b.text() === '退出').trigger('click')
    await flushPromises()
    const cancelBtn = wrapper.findAll('dialog .dialog-actions button').find(b => b.text() === '取消')
    expect(cancelBtn.attributes('disabled')).toBeDefined()
    cancelBtn.element.disabled = false
    await cancelBtn.trigger('click')
    await flushPromises()
    expect(wrapper.get('dialog').element.open).toBe(true)

    resolveLogout()
    await signOutPromise
    await flushPromises()

    // 3. 审计详情底部“关闭”按钮同样受 busy 守卫保护
    wrapper.unmount()
    let resolveAuditLogout
    const auditLogoutReply = new Promise(resolve => { resolveAuditLogout = resolve })
    fetch.mockImplementation(async (url, options) => {
      if (options?.method === 'POST' && url.endsWith('/session/logout')) {
        await auditLogoutReply
        return { ok: true, status: 200, json: async () => ({ ok: true }) }
      }
      return {
        ok: true,
        status: 200,
        json: async () => (url.endsWith('/session')
          ? session
          : url.includes('/audit')
            ? { items: [auditRecord], page: 1, has_more: false }
            : { items: [{ ...owner }], page: 1, has_more: false }),
      }
    })
    wrapper = mount(AdminApp)
    await flushPromises()
    await wrapper.findAll('button').find(b => b.text() === '变更记录').trigger('click')
    await flushPromises()
    await wrapper.findAll('tbody button').find(b => b.text() === '详情').trigger('click')
    await flushPromises()
    const auditSignOut = wrapper.findAll('button').find(b => b.text() === '退出').trigger('click')
    await flushPromises()
    const auditFooterClose = wrapper.findAll('dialog .dialog-actions button').find(b => b.text() === '关闭')
    expect(auditFooterClose.attributes('disabled')).toBeDefined()
    auditFooterClose.element.disabled = false
    await auditFooterClose.trigger('click')
    await flushPromises()
    expect(wrapper.get('dialog').element.open).toBe(true)

    resolveAuditLogout()
    await auditSignOut
    await flushPromises()
  } finally {
    resolveSave?.()
    resolveLogout?.()
  }
})

it('detects and saves service_hours changes when toggling between empty string and literal "未设置" (A-13)', async () => {
  let currentContact = {
    display_name: 'TK试题题库',
    wechat_id: 'Ai_chatgpt_01',
    service_hours: '',
    qr_code: '',
    version: 5,
  }
  fetch.mockImplementation(async (url, options) => {
    if (options?.method === 'PUT' && url.endsWith('/support-contact')) {
      const body = JSON.parse(options.body)
      currentContact = {
        ...currentContact,
        service_hours: body.service_hours,
        version: currentContact.version + 1,
      }
      return { ok: true, status: 200, json: async () => currentContact }
    }
    return {
      ok: true,
      status: 200,
      json: async () => (url.endsWith('/session')
        ? session
        : url.endsWith('/support-contact')
          ? { ...currentContact }
          : { items: [], has_more: false }),
    }
  })

  wrapper = mount(AdminApp)
  await flushPromises()
  await wrapper.findAll('button').find(b => b.text() === '客服信息').trigger('click')
  await flushPromises()

  // 1. 从空串 "" 单独改为字面量 "未设置"
  await wrapper.findAll('button').find(b => b.text() === '编辑客服信息').trigger('click')
  await flushPromises()
  await wrapper.get('input[name="service_hours"]').setValue('未设置')
  await wrapper.get('dialog textarea').setValue('单独填写字面量未设置')
  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()

  expect(wrapper.find('dialog .diff-table').exists()).toBe(true)
  const hoursRowToLiteral = wrapper.findAll('dialog .diff-table tbody tr').find(tr => tr.text().includes('联系时间'))
  expect(hoursRowToLiteral.text()).toContain('（未填写）')
  expect(hoursRowToLiteral.text()).toContain('未设置')

  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()
  const firstSave = fetch.mock.calls.find(([, options]) => options?.method === 'PUT')
  expect(JSON.parse(firstSave[1].body)).toMatchObject({ service_hours: '未设置', expected_version: 5 })

  // 2. 从字面量 "未设置" 单独清空回 ""
  fetch.mockClear()
  await wrapper.findAll('button').find(b => b.text() === '编辑客服信息').trigger('click')
  await flushPromises()
  await wrapper.get('input[name="service_hours"]').setValue('   ')
  await wrapper.get('dialog textarea').setValue('清空联系时间')
  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()

  expect(wrapper.find('dialog .diff-table').exists()).toBe(true)
  const hoursRowToEmpty = wrapper.findAll('dialog .diff-table tbody tr').find(tr => tr.text().includes('联系时间'))
  expect(hoursRowToEmpty.text()).toContain('未设置')
  expect(hoursRowToEmpty.text()).toContain('（未填写）')

  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()
  const secondSave = fetch.mock.calls.find(([, options]) => options?.method === 'PUT')
  expect(JSON.parse(secondSave[1].body)).toMatchObject({ service_hours: '', expected_version: 6 })

  // 3. B-08：从空串 "" 修改为字面量 "（未填写）" 进入核对页时，联系时间行具有 .changed 类且不渲染 .unchanged“未变”徽章
  fetch.mockClear()
  await wrapper.findAll('button').find(b => b.text() === '编辑客服信息').trigger('click')
  await flushPromises()
  await wrapper.get('input[name="service_hours"]').setValue('（未填写）')
  await wrapper.get('dialog textarea').setValue('填写字面量未填写')
  await wrapper.get('dialog form').trigger('submit')
  await flushPromises()

  const hoursRowSameDisplay = wrapper.findAll('dialog .diff-table tbody tr').find(tr => tr.text().includes('联系时间'))
  expect(hoursRowSameDisplay.classes()).toContain('changed')
  expect(hoursRowSameDisplay.find('.unchanged').exists()).toBe(false)
})

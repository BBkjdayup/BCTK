import { flushPromises, mount } from '@vue/test-utils'
import { reactive } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { backend } from '../services/backend'
import type { Question, Tag } from '../types/domain'
import { plainTextRichContent as rich } from '../utils/richContent'
import QuestionHistoryDialog from './QuestionHistoryDialog.vue'

const confirm = vi.hoisted(() => vi.fn().mockResolvedValue('confirm'))
const taxonomy = reactive({ subjects: [{id:'s',name:'语文',chapters:[{id:'c',name:'阅读',units:[
  {id:'first',name:'第一单元'}, {id:'second',name:'改名后的单元'},
]}]}], tags: [] as Tag[], refreshTaxonomy: vi.fn(async () => true) })
vi.mock('../stores/app', () => ({ useAppStore: () => taxonomy }))
vi.mock('element-plus', async original => ({ ...await original<typeof import('element-plus')>(),
  ElMessageBox: { confirm }, ElMessage: { success: vi.fn() },
}))
afterEach(() => { vi.restoreAllMocks(); confirm.mockClear(); taxonomy.tags.splice(0) })

function dialog(question: Question) {
  return mount(QuestionHistoryDialog, { props: { modelValue: false, question }, global: {
    stubs: {
      ElDialog: {
        name: 'ElDialog',
        props: ['modelValue', 'closeOnClickModal', 'closeOnPressEscape', 'showClose'],
        emits: ['update:modelValue'],
        template: '<div><slot/><slot name="footer"/></div>',
      },
      ElButton: {
        props: ['disabled'],
        template: '<button :disabled="disabled"><slot/></button>',
      },
      ElEmpty: true,
      ElAlert: { props: ['title'], template: '<p>{{ title }}</p>' },
      RichContentView: true,
    },
    directives: { loading: {} },
  } })
}

it.each(['open', 'restore'])('blocks a deleted tag when refreshing on %s even if its name was reused', async stage => {
  const historicalTag = { id:'old',name:'易错题',createdAt:1,updatedAt:1,questionCount:1 }
  const question: Question = { id:'q',type:'short_answer',contentVersion:2,subjectId:'s',chapterId:'c',subjectName:'语文',
    chapterName:'阅读',tags:[],options:[],stem:rich('题干'),answer:rich('新答案'),explanation:rich(''),createdAt:1,updatedAt:2 }
  taxonomy.tags.push(historicalTag)
  vi.spyOn(backend,'listQuestionHistory').mockResolvedValue([{id:'v1',contentVersion:1,savedAt:1}])
  vi.spyOn(backend,'getQuestionHistory').mockResolvedValue({...question,contentVersion:1,tags:[historicalTag]})
  const restore = vi.spyOn(backend,'restoreQuestionHistory')
  const wrapper = dialog(question)
  const replaceTag = async () => {
    taxonomy.tags.splice(0, 1, { ...historicalTag, id:'new' })
    return true
  }
  try {
    if (stage === 'open') taxonomy.refreshTaxonomy.mockImplementationOnce(replaceTag)
    await wrapper.setProps({ modelValue:true })
    await flushPromises()
    await wrapper.get('aside button').trigger('click')
    await flushPromises()
    const button = wrapper.findAll('button').at(-1)!
    if (stage === 'restore') {
      expect(button.attributes('disabled')).toBeUndefined()
      taxonomy.refreshTaxonomy.mockImplementationOnce(replaceTag)
      await button.trigger('click')
      await flushPromises()
    }
    expect(wrapper.text()).toContain('历史标签已删除，无法完整恢复：易错题')
    expect(button.attributes('disabled')).toBeDefined()
    expect(confirm).not.toHaveBeenCalled()
    expect(restore).not.toHaveBeenCalled()
  } finally { wrapper.unmount() }
})

it('shows unit-only changes and confirms the selected classification before restoring', async () => {
  const question: Question = {
    id: 'q', type: 'short_answer', contentVersion: 4, subjectId: 's', chapterId: 'c',
    subjectName: '语文', chapterName: '阅读', tags: [], options: [],
    stem: rich('相同题干'), answer: rich('相同答案'), explanation: rich(''), createdAt: 1, updatedAt: 1,
  }
  const versions = [
    { ...question, contentVersion: 3, unitId: 'second', unitName: '第二单元' },
    { ...question, contentVersion: 2, unitId: 'first', unitName: '第一单元' },
    { ...question, contentVersion: 1 },
  ]
  vi.spyOn(backend, 'listQuestionHistory').mockResolvedValue(versions.map(v => ({
    id: String(v.contentVersion), contentVersion: v.contentVersion, savedAt: 1,
  })))
  vi.spyOn(backend, 'getQuestionHistory').mockImplementation(async id => versions.find(v => String(v.contentVersion) === id)!)
  const restore = vi.spyOn(backend, 'restoreQuestionHistory').mockResolvedValue(question)
  const wrapper = dialog(question)
  try {
    await wrapper.setProps({ modelValue: true })
    await flushPromises()
    const buttons = wrapper.findAll('aside button')
    expect(buttons).toHaveLength(3)
    for (const [index, label] of ['第二单元', '第一单元', '未分单元'].entries()) {
      await buttons[index]!.trigger('click')
      await flushPromises()
      expect(wrapper.get('article').text()).toContain('语文 / 阅读 / ' + label)
    }
    await buttons[0]!.trigger('click')
    await flushPromises()
    expect(wrapper.get('article').text()).toContain('当前恢复位置　语文 / 阅读 / 改名后的单元')
    confirm.mockRejectedValueOnce('cancel')
    await wrapper.findAll('button').at(-1)!.trigger('click')
    await flushPromises()
    expect(confirm).toHaveBeenLastCalledWith(expect.stringContaining('语文 / 阅读 / 改名后的单元'), expect.any(String), expect.any(Object))
    taxonomy.refreshTaxonomy.mockImplementationOnce(async () => {
      taxonomy.subjects[0]!.chapters[0]!.units.pop()
      return true
    })
    const confirmsBeforeDelete = confirm.mock.calls.length
    await wrapper.findAll('button').at(-1)!.trigger('click')
    await flushPromises()
    expect(wrapper.get('article').text()).toContain('分类已删除')
    expect(wrapper.findAll('button').at(-1)!.attributes('disabled')).toBeDefined()
    expect(confirm).toHaveBeenCalledTimes(confirmsBeforeDelete)
    expect(restore).not.toHaveBeenCalled()
    await buttons[2]!.trigger('click')
    await flushPromises()
    await wrapper.findAll('button').at(-1)!.trigger('click')
    await flushPromises()
    expect(confirm).toHaveBeenCalledWith(expect.stringContaining('语文 / 阅读 / 未分单元'), expect.any(String), expect.any(Object))
    expect(restore).toHaveBeenCalledWith('1', 4)
    expect(wrapper.emitted('restored')).toHaveLength(1)
  } finally { wrapper.unmount() }
})

it('locks dialog close and version switching during restore, resets busy on close, and still emits restored (M5)', async () => {
  const question: Question = {
    id: 'q', type: 'short_answer', contentVersion: 3, subjectId: 's', chapterId: 'c',
    subjectName: '语文', chapterName: '阅读', tags: [], options: [],
    stem: rich('题干'), answer: rich('答案'), explanation: rich(''), createdAt: 1, updatedAt: 1,
  }
  const v1 = { ...question, contentVersion: 1 }
  const v2 = { ...question, contentVersion: 2 }
  vi.spyOn(backend, 'listQuestionHistory').mockResolvedValue([
    { id: 'v2', contentVersion: 2, savedAt: 2 },
    { id: 'v1', contentVersion: 1, savedAt: 1 },
  ])
  const getHistory = vi.spyOn(backend, 'getQuestionHistory').mockImplementation(async (id) => (id === 'v2' ? v2 : v1))
  let finishRestore!: (value: Question) => void
  vi.spyOn(backend, 'restoreQuestionHistory').mockImplementationOnce(() => new Promise((resolve) => {
    finishRestore = resolve
  }))

  const wrapper = dialog(question)
  try {
    await wrapper.setProps({ modelValue: true })
    await flushPromises()

    const versionButtons = wrapper.findAll('aside button')
    await versionButtons[0]!.trigger('click')
    await flushPromises()
    getHistory.mockClear()

    // 点击“恢复为新版本”，进入异步恢复中
    const footerButtons = wrapper.findAll('button')
    const closeBtn = footerButtons.find((btn) => btn.text().trim() === '关闭')!
    const restoreBtn = footerButtons.at(-1)!
    await restoreBtn.trigger('click')
    await flushPromises()

    const elDialog = wrapper.getComponent({ name: 'ElDialog' })
    expect(elDialog.props('closeOnClickModal')).toBe(false)
    expect(elDialog.props('closeOnPressEscape')).toBe(false)
    expect(elDialog.props('showClose')).toBe(false)
    expect(closeBtn.attributes('disabled')).toBeDefined()
    expect(wrapper.findAll('aside button').every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)

    // 恢复期间尝试切换版本或通过 el-dialog 事件关窗均被拦截
    await wrapper.findAll('aside button')[1]!.trigger('click')
    elDialog.vm.$emit('update:modelValue', false)
    await flushPromises()
    expect(getHistory).not.toHaveBeenCalled()
    expect(wrapper.emitted('update:modelValue')).toBeUndefined()

    // 外部强制关闭弹窗：watch 应显式复位 busy，且后端恢复完成后仍无条件触发 restored
    await wrapper.setProps({ modelValue: false })
    await flushPromises()
    expect(elDialog.props('showClose')).toBe(true)
    expect(closeBtn.attributes('disabled')).toBeUndefined()

    finishRestore({ ...question, contentVersion: 4 })
    await flushPromises()
    expect(wrapper.emitted('restored')).toHaveLength(1)
    expect(wrapper.emitted('update:modelValue')).toBeUndefined()
  } finally {
    wrapper.unmount()
  }
})

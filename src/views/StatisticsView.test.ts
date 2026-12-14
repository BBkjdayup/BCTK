import { flushPromises, mount } from '@vue/test-utils'
import { reactive } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import StatisticsView from './StatisticsView.vue'
import { plainTextRichContent } from '../utils/richContent'
import type { QuestionSummary } from '../types/domain'

const mocks = vi.hoisted(() => ({
  listQuestionSummaries: vi.fn(),
  getSettings: vi.fn(),
}))

const appState = reactive({
  subjects: [
    {
      id: 'sub-1',
      name: '数学',
      sortOrder: 1,
      questionCount: 2,
      chapters: [{ id: 'chap-1', subjectId: 'sub-1', name: '函数', sortOrder: 1, questionCount: 2, units: [] }],
    },
    {
      id: 'sub-2',
      name: '物理',
      sortOrder: 2,
      questionCount: 1,
      chapters: [{ id: 'chap-2', subjectId: 'sub-2', name: '力学', sortOrder: 1, questionCount: 1, units: [] }],
    },
  ],
  tags: [],
  questionTypes: [],
})

vi.mock('../stores/app', () => ({ useAppStore: () => appState }))
vi.mock('../services/backend', () => ({ backend: mocks }))

function makeSummary(
  id: string,
  subjectId: string,
  chapterId: string,
  subjectName: string,
  chapterName: string,
): QuestionSummary {
  return {
    id,
    type: 'single_choice',
    stem: plainTextRichContent('题干'),
    subjectId,
    chapterId,
    subjectName,
    chapterName,
    tags: [],
    createdAt: Date.now(),
    updatedAt: Date.now(),
    contentVersion: 1,
  }
}

const commonStubs = {
  ElIcon: true,
  ElProgress: true,
  ElSkeleton: true,
  ElButton: true,
  ElTag: true,
  ElTable: true,
  ElTableColumn: true,
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.getSettings.mockResolvedValue({ recentAddedDays: 30, recentUsedDays: 30 })
  mocks.listQuestionSummaries.mockResolvedValue({
    total: 3,
    page: 1,
    pageSize: 100,
    items: [
      makeSummary('q-1', 'sub-1', 'chap-1', '数学', '函数'),
      makeSummary('q-2', 'sub-1', 'chap-1', '数学', '函数'),
      makeSummary('q-3', 'sub-2', 'chap-2', '物理', '力学'),
    ],
  })
})

describe('StatisticsView accessibility and dual-theme chart colors', () => {
  it('exposes keyboard-focusable legend buttons, keeps aria-hidden only on svg, and resets hover on blur/mouseleave', async () => {
    const wrapper = mount(StatisticsView, {
      global: {
        stubs: commonStubs,
      },
    })
    try {
      await flushPromises()
      expect(mocks.listQuestionSummaries).toHaveBeenCalledWith({
        keyword: '',
        tagIds: [],
        tagMatchMode: 'all',
        usage: 'all',
        deleted: false,
        page: 1,
        pageSize: 100,
      })

      const donutWrap = wrapper.get('.subject-chart-card .donut-wrap')
      expect(donutWrap.attributes('aria-hidden')).toBeUndefined()
      expect(donutWrap.get('svg').attributes('aria-hidden')).toBe('true')

      const legendButtons = wrapper.findAll('.subject-chart-card .legend button[type="button"]')
      expect(legendButtons).toHaveLength(2)

      await legendButtons[0]!.trigger('focus')
      expect(wrapper.get('.subject-chart-card .svg-donut__center').text()).toContain('数学')
      expect(wrapper.get('.subject-chart-card .svg-donut__center').text()).toContain('66.7%')

      await legendButtons[0]!.trigger('blur')
      expect(wrapper.get('.subject-chart-card .svg-donut__center').text()).toContain('题目总数')

      const segments = wrapper.findAll('.subject-chart-card .svg-donut__seg')
      expect(segments[0]!.attributes('style')).toContain('var(--tk-chart-')
      await segments[1]!.trigger('mouseenter')
      expect(wrapper.get('.subject-chart-card .svg-donut__center').text()).toContain('物理')
      await segments[1]!.trigger('mouseleave')
      expect(wrapper.get('.subject-chart-card .svg-donut__center').text()).toContain('题目总数')

      const subjectsTab = wrapper.findAll('.sidebar-menu__item').find((item) => item.text().includes('分类统计'))!
      await subjectsTab.trigger('click')
      const detailLegendButtons = wrapper.findAll('.subject-legend button[type="button"]')
      expect(detailLegendButtons).toHaveLength(2)
      expect(wrapper.get('.subject-detail svg').attributes('aria-hidden')).toBe('true')

      await detailLegendButtons[1]!.trigger('focus')
      expect(wrapper.get('.subject-detail .svg-donut__center').text()).toContain('物理')
      await detailLegendButtons[1]!.trigger('blur')
      expect(wrapper.get('.subject-detail .svg-donut__center').text()).toContain('题目总数')
    } finally {
      wrapper.unmount()
    }
  })

  it('loads multi-page summaries via readAllPages and reports mid-pagination total changes', async () => {
    const firstPageItems = Array.from({ length: 100 }, (_, index) => (
      makeSummary(`p1-${index}`, 'sub-1', 'chap-1', '数学', '函数')
    ))
    const secondPageItems = [makeSummary('p2-0', 'sub-2', 'chap-2', '物理', '力学')]

    mocks.listQuestionSummaries
      .mockResolvedValueOnce({ total: 101, page: 1, pageSize: 100, items: firstPageItems })
      .mockResolvedValueOnce({ total: 101, page: 2, pageSize: 100, items: secondPageItems })

    const wrapper = mount(StatisticsView, { global: { stubs: commonStubs } })
    try {
      await flushPromises()
      expect(mocks.listQuestionSummaries).toHaveBeenCalledTimes(2)
      expect(wrapper.get('.metric-card--primary strong').text()).toBe('101')
    } finally {
      wrapper.unmount()
    }

    mocks.listQuestionSummaries.mockReset()
    mocks.listQuestionSummaries
      .mockResolvedValueOnce({ total: 101, page: 1, pageSize: 100, items: firstPageItems })
      .mockResolvedValueOnce({ total: 102, page: 2, pageSize: 100, items: secondPageItems })

    const changedWrapper = mount(StatisticsView, { global: { stubs: commonStubs } })
    try {
      await flushPromises()
      expect(changedWrapper.get('.state-card--error').text()).toContain('统计期间题库内容发生了变化')
    } finally {
      changedWrapper.unmount()
    }
  })

  it('aborts remaining page fetches immediately after unmount', async () => {
    const firstPageItems = Array.from({ length: 100 }, (_, index) => (
      makeSummary(`u1-${index}`, 'sub-1', 'chap-1', '数学', '函数')
    ))
    let resolveFirstPage!: (value: { total: number; page: number; pageSize: number; items: QuestionSummary[] }) => void
    mocks.listQuestionSummaries.mockImplementationOnce(() => new Promise((resolve) => {
      resolveFirstPage = resolve
    }))

    const wrapper = mount(StatisticsView, { global: { stubs: commonStubs } })
    wrapper.unmount()
    resolveFirstPage({ total: 150, page: 1, pageSize: 100, items: firstPageItems })
    await flushPromises()
    expect(mocks.listQuestionSummaries).toHaveBeenCalledTimes(1)
  })
})

import { mount } from '@vue/test-utils'
import { reactive } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SubjectTree from './SubjectTree.vue'

const mocks = vi.hoisted(() => ({
  push: vi.fn(),
  warning: vi.fn(),
}))

const appState = reactive({
  questionCount: 12,
  subjects: [
    {
      id: 'sub-1',
      name: '数学',
      sortOrder: 1,
      questionCount: 12,
      chapters: [
        {
          id: 'chap-1',
          subjectId: 'sub-1',
          name: '函数',
          sortOrder: 1,
          questionCount: 12,
          units: [
            { id: 'unit-1', chapterId: 'chap-1', name: '一次函数', sortOrder: 1, questionCount: 5 },
          ],
        },
      ],
    },
  ],
})

vi.mock('../stores/app', () => ({ useAppStore: () => appState }))
vi.mock('vue-router', () => ({
  useRoute: () => ({ path: '/questions' }),
  useRouter: () => ({ push: mocks.push }),
}))
vi.mock('element-plus', async (importOriginal) => ({
  ...await importOriginal<typeof import('element-plus')>(),
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: mocks.warning, info: vi.fn() },
  ElMessageBox: { confirm: vi.fn() },
}))

function mountTree(props: Record<string, unknown> = {}) {
  return mount(SubjectTree, {
    props,
    global: {
      stubs: {
        AppContextMenu: true,
        ElInput: true,
        ElIcon: true,
      },
    },
  })
}

beforeEach(() => {
  vi.clearAllMocks()
})

describe('SubjectTree duplicate check navigation', () => {
  it('forwards unassignedUnit=1 along with subjectId and chapterId when unassigned unit is active', async () => {
    const wrapper = mountTree({
      selectedSubjectId: 'sub-1',
      selectedChapterId: 'chap-1',
      unassignedUnit: true,
    })
    try {
      const button = wrapper.findAll('.management-shortcuts button').find((item) => item.text().includes('重复检查'))!
      await button.trigger('click')

      expect(mocks.push).toHaveBeenCalledWith({
        path: '/duplicate-check',
        query: {
          subjectId: 'sub-1',
          chapterId: 'chap-1',
          unassignedUnit: '1',
        },
      })
    } finally {
      wrapper.unmount()
    }
  })

  it('forwards selected unitId without unassignedUnit when a concrete unit is selected', async () => {
    const wrapper = mountTree({
      selectedSubjectId: 'sub-1',
      selectedChapterId: 'chap-1',
      selectedUnitId: 'unit-1',
      unassignedUnit: false,
    })
    try {
      const button = wrapper.findAll('.management-shortcuts button').find((item) => item.text().includes('重复检查'))!
      await button.trigger('click')

      expect(mocks.push).toHaveBeenCalledWith({
        path: '/duplicate-check',
        query: {
          subjectId: 'sub-1',
          chapterId: 'chap-1',
          unitId: 'unit-1',
        },
      })
    } finally {
      wrapper.unmount()
    }
  })

  it('does not leak stale chapterId/unitId/unassignedUnit when falling back to the first subject', async () => {
    const wrapper = mountTree({
      selectedSubjectId: undefined,
      selectedChapterId: 'chap-1',
      selectedUnitId: 'unit-1',
      unassignedUnit: true,
    })
    try {
      const button = wrapper.findAll('.management-shortcuts button').find((item) => item.text().includes('重复检查'))!
      await button.trigger('click')

      expect(mocks.push).toHaveBeenCalledWith({
        path: '/duplicate-check',
        query: {
          subjectId: 'sub-1',
        },
      })
    } finally {
      wrapper.unmount()
    }
  })

  it('navigates directly to /settings/general when clicking question bank export shortcut', async () => {
    const wrapper = mountTree()
    try {
      const button = wrapper.find('.management-shortcuts__export')
      await button.trigger('click')
      expect(mocks.push).toHaveBeenCalledWith('/settings/general')
    } finally {
      wrapper.unmount()
    }
  })
})

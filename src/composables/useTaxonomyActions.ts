import { ref, type Ref } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { Chapter, Subject, Unit } from '../types/domain'
import { askForName, normalizeName } from '../utils/taxonomyNamePrompt'
import { useConfirmedAction } from './useConfirmedAction'
import { useLifecycleGuard, type LifecycleGuard } from './useLifecycleGuard'

export interface UseTaxonomyActionsOptions {
  /** 外部共享的忙碌态 Ref；省略时内部创建独立状态 */
  busy?: Ref<boolean>
  /** 外部共享的生命周期守卫；省略时自动绑定当前组件生命周期 */
  lifecycle?: LifecycleGuard
}

/**
 * 统一封装学科、章节、单元的命名弹窗、重名检查、增改删与确认删除逻辑，
 * 供 `TaxonomyView`、`SubjectTree` 与 `UnitManager` 共用，统一补齐单元同名校验与卸载守卫。
 */
export function useTaxonomyActions(options: UseTaxonomyActionsOptions = {}) {
  const appStore = useAppStore()
  const lifecycle = options.lifecycle ?? useLifecycleGuard()
  const busy = options.busy ?? ref(false)
  const { runConfirmed } = useConfirmedAction({ busy, lifecycle })

  function allSubjects(): Subject[] {
    return Array.isArray(appStore.subjects) ? appStore.subjects : []
  }

  function resolveLatestSubject(subject: Subject): Subject {
    return allSubjects().find((item) => item.id === subject.id) ?? subject
  }

  function resolveLatestChapter(chapter: Chapter): Chapter {
    for (const subject of allSubjects()) {
      const matched = subject.chapters.find((item) => item.id === chapter.id)
      if (matched) return matched
    }
    return chapter
  }

  function subjectNameExists(name: string, exceptId?: string): boolean {
    const key = normalizeName(name)
    return allSubjects().some(
      (subject) => subject.id !== exceptId && normalizeName(subject.name) === key,
    )
  }

  function chapterNameExists(subject: Subject, name: string, exceptId?: string): boolean {
    const key = normalizeName(name)
    return resolveLatestSubject(subject).chapters.some(
      (chapter) => chapter.id !== exceptId && normalizeName(chapter.name) === key,
    )
  }

  function unitNameExists(chapter: Chapter, name: string, exceptId?: string): boolean {
    const key = normalizeName(name)
    return (resolveLatestChapter(chapter).units ?? []).some(
      (unit) => unit.id !== exceptId && normalizeName(unit.name) === key,
    )
  }

  async function promptCreateSubject(): Promise<string | null> {
    if (!lifecycle.isActive() || busy.value) return null
    const name = await askForName('新增学科', '', 50)
    if (!lifecycle.isActive() || !name || busy.value) return null
    if (subjectNameExists(name)) {
      ElMessage.warning('已经存在同名学科，请换一个名称')
      return null
    }
    busy.value = true
    try {
      const id = await appStore.createSubject(name)
      if (!lifecycle.isActive()) return null
      ElMessage.success(`已新增学科“${name}”`)
      return id
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '新增学科失败'))
      return null
    } finally {
      busy.value = false
    }
  }

  async function promptRenameSubject(subject: Subject, promptTitle = '编辑学科'): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value) return false
    const name = await askForName(promptTitle, subject.name, 50)
    if (!lifecycle.isActive() || !name || name.trim() === subject.name.trim() || busy.value) {
      return false
    }
    if (subjectNameExists(name, subject.id)) {
      ElMessage.warning('已经存在同名学科，请换一个名称')
      return false
    }
    busy.value = true
    try {
      await appStore.updateSubject(subject.id, name)
      if (!lifecycle.isActive()) return false
      ElMessage.success('学科名称已更新')
      return true
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '更新学科失败'))
      return false
    } finally {
      busy.value = false
    }
  }

  async function confirmDeleteSubject(
    subject: Subject,
    deleteOptions: { alertWhenBlocked?: boolean } = {},
  ): Promise<boolean> {
    if (subject.chapters.length || subject.questionCount) {
      if (deleteOptions.alertWhenBlocked) {
        void ElMessageBox.alert(
          `“${subject.name}”下还有 ${subject.chapters.length} 个章节、${subject.questionCount} 道题。请先移动或删除关联内容。`,
          '暂时无法删除',
          { type: 'warning', confirmButtonText: '知道了' },
        )
      }
      return false
    }
    return runConfirmed({
      message: `确定删除学科“${subject.name}”吗？`,
      title: '删除学科',
      confirmOptions: {
        type: 'warning',
        confirmButtonText: '删除',
        cancelButtonText: '取消',
      },
      action: () => appStore.deleteSubject(subject.id),
      successMessage: '学科已删除',
      errorFallback: '删除学科失败',
    })
  }

  async function promptCreateChapter(subject: Subject): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value) return false
    const name = await askForName(`在“${subject.name}”中新增章节`, '', 100)
    if (!lifecycle.isActive() || !name || busy.value) return false
    if (chapterNameExists(subject, name)) {
      ElMessage.warning('这个学科中已经存在同名章节')
      return false
    }
    busy.value = true
    try {
      await appStore.createChapter(subject.id, name)
      if (!lifecycle.isActive()) return false
      ElMessage.success(`已新增章节“${name}”`)
      return true
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '新增章节失败'))
      return false
    } finally {
      busy.value = false
    }
  }

  async function promptRenameChapter(
    subject: Subject,
    chapter: Chapter,
    promptTitle = '编辑章节',
  ): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value) return false
    const name = await askForName(promptTitle, chapter.name, 100)
    if (!lifecycle.isActive() || !name || name.trim() === chapter.name.trim() || busy.value) {
      return false
    }
    if (chapterNameExists(subject, name, chapter.id)) {
      ElMessage.warning('这个学科中已经存在同名章节')
      return false
    }
    busy.value = true
    try {
      await appStore.updateChapter(chapter.id, name)
      if (!lifecycle.isActive()) return false
      ElMessage.success('章节名称已更新')
      return true
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '更新章节失败'))
      return false
    } finally {
      busy.value = false
    }
  }

  async function confirmDeleteChapter(
    chapter: Chapter,
    deleteOptions: { alertWhenBlocked?: boolean } = {},
  ): Promise<boolean> {
    if (chapter.questionCount || chapter.units?.length) {
      if (deleteOptions.alertWhenBlocked) {
        void ElMessageBox.alert(
          `“${chapter.name}”中还有 ${chapter.questionCount} 道题、${chapter.units?.length ?? 0} 个单元，请先移走题目并删除空单元。`,
          '暂时无法删除',
          { type: 'warning', confirmButtonText: '知道了' },
        )
      }
      return false
    }
    return runConfirmed({
      message: `确定删除章节“${chapter.name}”吗？`,
      title: '删除章节',
      confirmOptions: {
        type: 'warning',
        confirmButtonText: '删除',
        cancelButtonText: '取消',
      },
      action: () => appStore.deleteChapter(chapter.id),
      successMessage: '章节已删除',
      errorFallback: '删除章节失败',
    })
  }

  async function promptCreateUnit(
    chapter: Chapter,
    unitOptions: { errorFallback?: string } = {},
  ): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value) return false
    const name = await askForName(`在“${chapter.name}”中新增单元`, '', 100)
    if (!lifecycle.isActive() || !name || busy.value) return false
    if (unitNameExists(chapter, name)) {
      ElMessage.warning('该章节已经存在同名单元')
      return false
    }
    busy.value = true
    try {
      await appStore.createUnit(chapter.id, name)
      if (!lifecycle.isActive()) return false
      ElMessage.success('单元已新增')
      return true
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, unitOptions.errorFallback ?? '新增单元失败'))
      return false
    } finally {
      busy.value = false
    }
  }

  async function promptRenameUnit(
    chapter: Chapter,
    unit: Unit,
    unitOptions: { promptTitle?: string; successMessage?: string; errorFallback?: string } = {},
  ): Promise<boolean> {
    if (!lifecycle.isActive() || busy.value) return false
    const name = await askForName(unitOptions.promptTitle ?? '编辑单元', unit.name, 100)
    if (!lifecycle.isActive() || !name || name.trim() === unit.name.trim() || busy.value) {
      return false
    }
    if (unitNameExists(chapter, name, unit.id)) {
      ElMessage.warning('该章节已经存在同名单元')
      return false
    }
    busy.value = true
    try {
      await appStore.updateUnit(unit.id, name)
      if (!lifecycle.isActive()) return false
      ElMessage.success(unitOptions.successMessage ?? '单元已更新')
      return true
    } catch (reason) {
      if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, unitOptions.errorFallback ?? '更新单元失败'))
      return false
    } finally {
      busy.value = false
    }
  }

  async function confirmDeleteUnit(
    unit: Unit,
    deleteOptions: { warnWhenBlocked?: boolean } = {},
  ): Promise<boolean> {
    if (unit.questionCount) {
      if (deleteOptions.warnWhenBlocked) {
        ElMessage.warning('请先移走单元中的题目')
      }
      return false
    }
    return runConfirmed({
      message: `确定删除单元“${unit.name}”吗？`,
      title: '删除单元',
      confirmOptions: { type: 'warning' },
      action: () => appStore.deleteUnit(unit.id),
      successMessage: '单元已删除',
      errorFallback: '删除单元失败',
    })
  }

  return {
    busy,
    subjectNameExists,
    chapterNameExists,
    unitNameExists,
    promptCreateSubject,
    promptRenameSubject,
    confirmDeleteSubject,
    promptCreateChapter,
    promptRenameChapter,
    confirmDeleteChapter,
    promptCreateUnit,
    promptRenameUnit,
    confirmDeleteUnit,
  }
}

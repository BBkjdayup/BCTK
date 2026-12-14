import { flushPromises, shallowMount } from '@vue/test-utils'
import { defineComponent, h, nextTick, onUnmounted, reactive, watch } from 'vue'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { ElMessage } from 'element-plus'
import WordImportView from './WordImportView.vue'
import { canCloseApplication } from '../services/closeProtection'
import { plainTextRichContent } from '../utils/richContent'
import type { ExcelTagSource, Paper, QuestionDraft, QuestionDuplicateBatchRequest, QuestionTypeDefinition, RichContent, Subject, Tag, WordImportDraftItem, WordImportDraftPayload } from '../types/domain'
import { fallbackQuestionTypes } from '../utils/questionTypes'
import { miniProgramPaper } from '../utils/miniProgramPaper'
import { normalizeExcelImportRow } from '../utils/excelImport'

const mocks = vi.hoisted(() => ({
  leave: undefined as undefined | (() => Promise<boolean>),
  get: vi.fn(),
  save: vi.fn(),
  remove: vi.fn(),
  prompt: vi.fn(),
  confirm: vi.fn(),
  beginWordImport: vi.fn(),
  beginExcelImport: vi.fn(),
  pickDocxFile: vi.fn(),
  pickXlsxFile: vi.fn(),
  pickXlsxSavePath: vi.fn(),
  createExcelImportTemplate: vi.fn(),
  revealExportedFile: vi.fn(),
  inspectExcelWorkbook: vi.fn(),
  saveImportedQuestions: vi.fn(),
  bankLoad: vi.fn().mockResolvedValue(undefined),
  getBackgroundTaskStatus: vi.fn().mockResolvedValue(null),
  cancelBackgroundTask: vi.fn().mockResolvedValue(undefined),
}))
const app = reactive({ loading: false, subjects: [] as Subject[], tags: [] as Tag[], questionTypes: [] as QuestionTypeDefinition[], pendingDraftCount: 0,
  initialize: vi.fn(async () => {
    app.loading = true
    await Promise.resolve()
    app.loading = false
  }),
  refreshTaxonomy: vi.fn(async () => true),
  createTag: vi.fn(async (name: string) => 'id-' + name),
  saveQuestionType: vi.fn() })
vi.mock('../stores/app', () => ({ useAppStore: () => app }))
vi.mock('../stores/questionBank', () => ({ useQuestionBankStore: () => ({ filters: {}, load: mocks.bankLoad }) }))
vi.mock('vue-router', () => ({ useRoute: () => ({ query: {} }), onBeforeRouteLeave: (guard: () => Promise<boolean>) => { mocks.leave = guard } }))
vi.mock('../services/backend', () => ({ isDesktopRuntime: () => true, backend: {
  getWordImportDraft: mocks.get, saveWordImportDraft: mocks.save, deleteWordImportDraft: mocks.remove,
  beginWordImport: mocks.beginWordImport,
  beginExcelImport: mocks.beginExcelImport,
  pickDocxFile: mocks.pickDocxFile,
  pickXlsxFile: mocks.pickXlsxFile,
  pickXlsxSavePath: mocks.pickXlsxSavePath,
  createExcelImportTemplate: mocks.createExcelImportTemplate,
  revealExportedFile: mocks.revealExportedFile,
  inspectExcelWorkbook: mocks.inspectExcelWorkbook,
  saveImportedQuestions: mocks.saveImportedQuestions,
  getBackgroundTaskStatus: mocks.getBackgroundTaskStatus,
  cancelBackgroundTask: mocks.cancelBackgroundTask,
  checkQuestionDuplicatesBatch: vi.fn(async ({ items }: QuestionDuplicateBatchRequest) => ({ items: items.map(({ clientId }) => ({
    clientId, exactFingerprint: clientId, check: { status:'none', candidate:null, evaluatedCandidateCount:0,
      suspectedThresholdPercent:90, similarityMethod:'nfkc_char_bigram_dice_v1' },
  })) })),
  cancelQuestionDuplicateScan: vi.fn().mockResolvedValue(undefined),
} }))
vi.mock('element-plus', async original => ({ ...await original<typeof import('element-plus')>(),
  ElMessage: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
  ElMessageBox: { prompt:mocks.prompt, confirm: mocks.confirm, close: vi.fn() },
}))
async function review() {
  const wrapper = shallowMount(WordImportView)
  await flushPromises()
  // Seed the state after recognition; exercise the real persistence and both guards.
  const state = wrapper.vm as unknown as {
    step: number; selectedFile: unknown; draftReady: boolean; draftDirty: boolean; draftAutosaving: boolean
    items: Array<{ stem: RichContent }>; activeItemId: string
    autosaveWordImportDraft: (show?: boolean, force?: boolean) => Promise<boolean>
    deletePersistedWordImportDraft: () => Promise<void>
  }
  Object.assign(state, { step: 2, selectedFile: { name: 'test.docx', size: 1, kind: 'docx' }, draftReady: true,
    activeItemId: 'one', items: [{ id: 'one', ordinal: 1, selected: true, type: 'essay', stem: plainTextRichContent('A'),
      options: [], optionIds: [], answer: plainTextRichContent(''), explanation: plainTextRichContent(''),
      subjectId: '', chapterId: '', tagIds: [], resourceRefs: [], status: 'ok', duplicateKind: 'none',
      duplicateCandidate: null, duplicateChecking: false, duplicateNeedsCheck: false }] })
  await nextTick()
  return { wrapper, state }
}
beforeEach(() => {
  mocks.get.mockReset().mockResolvedValue(null)
  mocks.save.mockReset().mockResolvedValue({ autosavedAt: 1 })
  mocks.remove.mockReset().mockResolvedValue(undefined)
  mocks.confirm.mockReset().mockResolvedValue(undefined)
  app.loading = false
  app.pendingDraftCount = 0
  app.subjects.splice(0)
  app.tags.splice(0)
  app.questionTypes.splice(0)
  app.initialize.mockClear()
  app.refreshTaxonomy.mockReset().mockResolvedValue(true)
  app.createTag.mockClear()
  app.saveQuestionType.mockReset()
  mocks.beginWordImport.mockReset()
  mocks.beginExcelImport.mockReset()
  mocks.pickDocxFile.mockReset()
  mocks.pickXlsxFile.mockReset()
  mocks.pickXlsxSavePath.mockReset()
  mocks.createExcelImportTemplate.mockReset()
  mocks.revealExportedFile.mockReset()
  mocks.inspectExcelWorkbook.mockReset()
  mocks.saveImportedQuestions.mockReset()
  mocks.bankLoad.mockReset().mockResolvedValue(undefined)
  mocks.getBackgroundTaskStatus.mockReset().mockResolvedValue(null)
  mocks.cancelBackgroundTask.mockReset().mockResolvedValue(undefined)
  vi.mocked(ElMessage.info).mockClear()
  vi.mocked(ElMessage.error).mockClear()
  vi.mocked(ElMessage.warning).mockClear()
  vi.mocked(ElMessage.success).mockClear()
})
afterEach(() => vi.useRealTimers())

type ChoiceItem = { type: string; subjectId: string; chapterId: string; answer: RichContent;
  options: RichContent[]; optionIds: string[]; answerReviewRequired?: boolean }
type ChoiceReview = {
  items: ChoiceItem[]; itemDraft: (item: ChoiceItem) => QuestionDraft
  onTypeChanged: (item: ChoiceItem) => void
  removeOption: (item: ChoiceItem, index: number) => void
  itemValidationMessage: (item: ChoiceItem) => string | null
  toWordImportDraftItem: (item: ChoiceItem) => WordImportDraftItem
}
function publishDraft(draft: QuestionDraft) {
  const snapshot = { ...draft, id: 'q', subjectName: '科目', chapterName: '章节', contentVersion: 1, tags: [], createdAt: 1, updatedAt: 1 }
  const paper: Paper = { id:'p', status:'saved', title:'练习', compositionMode:'manual', generationConfig:null,
    exportContentMode:'paper_only', subjectSummaryText:'科目', rowVersion:1, createdAt:1, updatedAt:1, items:[{ id:'item', position:0, snapshot }] }
  return miniProgramPaper(paper).questions[0]!
}
function excelChoice(state: ChoiceReview, options: string[], answer: string) {
  const normalized = normalizeExcelImportRow({ rowNumber: 2, questionType: '单选题', stem: '题干', options, answer,
    explanation: '', subjectName: '', chapterName: '', tagNames: [] }, [], [], [], { subjectId: '', chapterId: '' })
  return Object.assign(state.items[0]!, { type: 'single_choice', subjectId: 's', chapterId: 'c',
    options: normalized.options.map(plainTextRichContent), optionIds: normalized.options.map((_, i) => 'opt-' + i),
    answer: plainTextRichContent(normalized.answer) })
}

it('matches compact single-choice text before interpreting letters, including after removing an option', async () => {
  const { wrapper } = await review()
  try {
    const view = wrapper.vm as unknown as ChoiceReview
    const item = excelChoice(view, ['A型', '', 'B型', 'O型', 'AB'], 'AB')
    expect(item.answer.plainText).toBe('AB')
    expect(item.options.map(o => o.plainText)).toEqual(['A型', 'B型', 'O型', 'AB'])
    expect(view.itemValidationMessage(item)).toBeNull()
    const id = item.optionIds[3]
    expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual([id])
    view.removeOption(item, 0)
    expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual([id])
  } finally { wrapper.unmount() }
})

it.each(['旧卷.docx', '文档式批量录入.docx'])('requires source verification when recovering the imported Word file %s', async sourceFileName => {
  const { wrapper } = await review()
  const first = wrapper.vm as unknown as ChoiceReview
  const item = first.toWordImportDraftItem(excelChoice(first, ['ℂ','ℝ','ℕ'], 'C'))
  wrapper.unmount()
  const payload = {schemaVersion:1,sourceFileName,sourceFileSize:400,importSessionId:crypto.randomUUID(),parserVersion:'w1-ooxml-images-formulas-tables-12',items:[item]}
  mocks.get.mockResolvedValueOnce({id:'old',createdAt:1,autosavedAt:1,payload})
  mocks.confirm.mockRejectedValueOnce('cancel')
  const next = shallowMount(WordImportView)
  try {
    await flushPromises()
    const view = next.vm as unknown as ChoiceReview & {buildWordImportDraftPayload: () => WordImportDraftPayload}
    expect(view.itemValidationMessage(view.items[0]!)).toMatch(/核对答案/)
    view.items[0]!.answer = plainTextRichContent('ℂ')
    view.items[0]!.answerReviewRequired = false
    const checked = view.buildWordImportDraftPayload()
    expect(checked.choiceAnswerReviewVersion).toBe(21)
    mocks.get.mockResolvedValueOnce({id:'old',createdAt:1,autosavedAt:2,payload:checked})
    const reopened = shallowMount(WordImportView)
    try {
      await flushPromises()
      const restored = reopened.vm as unknown as ChoiceReview
      expect(restored.itemValidationMessage(restored.items[0]!)).toBeNull()
      expect(publishDraft(restored.itemDraft(restored.items[0]!)).correctChoices).toEqual([restored.items[0]!.optionIds[0]])
    } finally { reopened.unmount() }
  } finally { next.unmount() }
})

it('requires a saved version-14 Word subjective answer to be checked against the complete original', async () => {
  const { wrapper } = await review()
  const view = wrapper.vm as unknown as ChoiceReview
  const q = Object.assign(view.items[0]!, {type:'short_answer', answer:plainTextRichContent('准备。'), subjectId:'s', chapterId:'c'})
  const saved = {schemaVersion:1, sourceFileName:'旧试卷.docx', sourceFileSize:400, importSessionId:crypto.randomUUID(),
    parserVersion:'w1-ooxml-images-formulas-tables-14', choiceAnswerReviewVersion:7, items:[view.toWordImportDraftItem(q)]}
  wrapper.unmount()
  mocks.get.mockResolvedValueOnce({id:'old', createdAt:1, autosavedAt:1, payload:saved})
  mocks.confirm.mockRejectedValueOnce('cancel')
  const next = shallowMount(WordImportView)
  try {
    await flushPromises()
    const restored = next.vm as unknown as ChoiceReview
    const item = restored.items[0]!
    expect(restored.itemValidationMessage(item)).toContain('核对答案')
    item.answer = plainTextRichContent('准备。\n2024. 完成检查。')
    item.answerReviewRequired = false
    expect(restored.itemValidationMessage(item)).toBeNull()
    expect(publishDraft(restored.itemDraft(item)).answer).toContain('2024. 完成检查。')
  } finally { next.unmount() }
})

it('preserves the Excel key through the import draft and published option IDs', async () => {
  const { wrapper, state } = await review()
  state.selectedFile = { name: '题库.xlsx', kind: 'xlsx', size: 1 }
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    for (const options of [['甲', '', '丙', '丁'], ['甲', '乙', '丙', '丁']]) {
      const item = excelChoice(view, options, 'C')
      expect(view.itemValidationMessage(item)).toBeNull()
      const draft = view.itemDraft(item)
      const correctIds = publishDraft(draft).correctChoices
      expect(draft.options.filter(option => correctIds.includes(option.id)).map(option => option.content.plainText)).toEqual(['丙'])
    }
    const item = excelChoice(view, ['甲', '', '丙', '丁'], 'B')
    expect(view.itemValidationMessage(item)).toMatch(/空选项/)
    view.removeOption(item, 1)
    expect(item.answer.plainText).toBe('')
    item.answer = plainTextRichContent('D')
    expect(view.itemValidationMessage(item)).toMatch(/不存在的选项/)
    item.answer = plainTextRichContent('B')
    expect(view.itemValidationMessage(item)).toMatch(/核对答案/)
    expect(view.toWordImportDraftItem(item).payload.answerReviewRequired).toBe(true)
    item.answerReviewRequired = false
    expect(view.itemValidationMessage(item)).toBeNull()
  } finally { wrapper.unmount() }
})

it.each([
  [['错误', '正确'], 'B', 'A', '正确'],
  [['否', '是'], 'A', 'B', '错误'],
  [['错误', '正确'], 'TRUE', 'TRUE', '正确'],
])('keeps the graded option when converting %j with answer %s to judgment', async (options, answer, expected, content) => {
  const { wrapper, state } = await review()
  state.selectedFile = { name:'题库.xlsx', kind:'xlsx', size:1 }
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view, options as string[], answer as string)
    item.type = 'true_false'
    view.onTypeChanged(item)
    expect(view.itemValidationMessage(item)).toBeNull()
    const draft = view.toWordImportDraftItem(item).payload
    expect(draft.answer.plainText).toBe(expected)
    const published = publishDraft(draft)
    expect(draft.options.filter(option => published.correctChoices.includes(option.id)).map(option => option.content.plainText)).toEqual([content])
  } finally { wrapper.unmount() }
})

it.each([['歧义', ['正确','是']], ['无法匹配', ['甲','乙']]])('requires review when judgment options are %s', async (_case, options) => {
  const { wrapper } = await review()
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view, options as string[], 'B')
    item.type = 'true_false'
    view.onTypeChanged(item)
    expect(view.itemValidationMessage(item)).toBeTruthy()
    expect(view.toWordImportDraftItem(item).payload.answerReviewRequired).toBe(true)
  } finally { wrapper.unmount() }
})

it('requires review when a judgment label or answer includes a picture', async () => {
  const { wrapper } = await review()
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view, ['错误', '正确'], 'B')
    item.options[1]!.html += '<img alt="示意图">'
    item.type = 'true_false'
    view.onTypeChanged(item)
    expect(item.answerReviewRequired).toBe(true)
    item.answerReviewRequired = false
    item.answer = { ...plainTextRichContent('正确'), html: '<p>正确<img alt="条件"></p>' }
    view.onTypeChanged(item)
    expect(item.answerReviewRequired).toBe(true)
  } finally { wrapper.unmount() }
})

it.each(['xlsx', 'docx'])('rejects multiple keys in %s single-choice imports and accepts them for multiple choice', async kind => {
  const {wrapper,state} = await review()
  state.selectedFile = { name:`题库.${kind}`, kind, size:1 }
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view,['甲','乙','丙'],'Ａ、Ｃ')
    expect(view.itemValidationMessage(item)).toMatch(/只能有一个/)
    item.type = 'multiple_choice'
    view.onTypeChanged(item)
    expect(view.itemValidationMessage(item)).toBeNull()
    expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual(['opt-0','opt-2'])
  } finally { wrapper.unmount() }
})

it.each(['docx', 'xlsx'])('checks missing letters in %s and preserves structured single answers', async kind => {
  const { wrapper, state } = await review()
  state.selectedFile = { name: '题库.' + kind, kind, size: 1 }
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view, ['甲','乙','丙'], 'D')
    expect(view.itemValidationMessage(item)).toContain('不存在的选项')
    item.type = 'multiple_choice'
    item.answer = plainTextRichContent('Ａ、Ｄ')
    expect(view.itemValidationMessage(item)).toContain('不存在的选项')
    for (const [answer, message] of [['A、A','重复'],['A、BD','不存在']] as const) {
      item.answer = plainTextRichContent(answer)
      expect(view.itemValidationMessage(item)).toContain(message)
      expect(() => publishDraft(view.itemDraft(item))).toThrow('无法确定')
    }
    item.type = 'single_choice'
    item.answer = { schemaVersion: 1, html: '<p><span data-latex="AB">AB</span></p>', plainText: 'AB' }
    expect(view.itemValidationMessage(item)).toBeNull()
    expect(view.itemDraft(item).answer.html).toContain('data-latex="AB"')
    item.answer = plainTextRichContent('C')
    expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual(['opt-2'])
  } finally { wrapper.unmount() }
})

it.each(['B', 'TRUE', 'A'])('assigns distinct IDs and grades only an unambiguous judgment answer (%s)', async answer => {
  const { wrapper } = await review()
  app.questionTypes.push(...fallbackQuestionTypes.map(t => t.code === 'true_false' ? { ...t, defaultOptions: ['正确','是','错误'] } : t))
  const view = wrapper.vm as unknown as ChoiceReview
  try {
    const item = excelChoice(view, ['错误','正确'], answer)
    item.type = 'true_false'
    view.onTypeChanged(item)
    expect(new Set(item.optionIds).size).toBe(3)
    expect(item.optionIds[2]).toBe('opt-0')
    if (answer === 'A') {
      expect(item.answer.plainText).toBe('C')
      expect(view.itemValidationMessage(item)).toBeNull()
      expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual(['opt-0'])
    } else {
      expect(item.answerReviewRequired).toBe(true)
      expect(view.itemValidationMessage(item)).toBeTruthy()
      item.answerReviewRequired = false
      item.answer = plainTextRichContent('正确')
      expect(view.itemValidationMessage(item)).toContain('唯一匹配')
      expect(() => publishDraft(view.itemDraft(item))).toThrow(/正确选项无法确定/)
      item.answer = plainTextRichContent('B')
      expect(view.itemValidationMessage(item)).toBeNull()
      expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual([item.optionIds[1]])
    }
  } finally { wrapper.unmount() }
})

it.each(['K型题', '单选题'])('recovers pending tags for %s after saving and reopening the import page', async questionType => {
  type TagReview = ChoiceReview & {
    prepareExcelReview: (analysis: unknown) => void
    parserVersion: string
    unknownTypeDialogOpen: boolean; unknownTypeDecisions: Array<{ action: string; mapTo: string }>
    unknownTagDialogOpen: boolean; unknownTagDecisions: Array<{ name: string; create: boolean }>
    confirmUnknownTypes: () => Promise<void>; confirmUnknownTags: () => Promise<void>
  }
  app.subjects.push({ id:'s',name:'科目',sortOrder:0,questionCount:0,
    chapters:[{ id:'c',subjectId:'s',name:'章',sortOrder:0,questionCount:0 }] })
  const { wrapper, state } = await review()
  let saved: WordImportDraftPayload
  try {
    Object.assign(state, { step: 1, selectedFile: { name:'课程.xlsx',kind:'xlsx',size:123 } })
    const first = wrapper.vm as unknown as TagReview
    first.parserVersion = 'xlsx-text-v13'
    first.prepareExcelReview({ sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType,stem:'导入的题',options:['甲','乙'],answer:'B',subjectName:'科目',chapterName:'章',
      explanation:'',tagNames:['新课程','可略过'],
    }] })
    expect(await state.autosaveWordImportDraft(false,true)).toBe(true)
    saved = JSON.parse(JSON.stringify(mocks.save.mock.lastCall![0])) as WordImportDraftPayload
    expect(saved.items[0]!.pendingTagNames).toEqual(['新课程','可略过'])
  } finally { wrapper.unmount() }
  mocks.get.mockResolvedValueOnce({ id:'draft',createdAt:1,autosavedAt:1,payload:saved })
  const reopened = shallowMount(WordImportView)
  try {
    await flushPromises()
    const view = reopened.vm as unknown as TagReview
    if (questionType === 'K型题') {
      expect(view.unknownTypeDialogOpen).toBe(true)
      Object.assign(view.unknownTypeDecisions[0]!, { action:'map',mapTo:'single_choice' })
      await view.confirmUnknownTypes()
    }
    expect(view.unknownTagDialogOpen).toBe(true)
    expect(view.unknownTagDecisions.map(d => d.name)).toEqual(['新课程','可略过'])
    view.unknownTagDecisions[1]!.create = false
    await view.confirmUnknownTags()
    expect(app.createTag.mock.calls).toEqual([['新课程']])
    const result = view.toWordImportDraftItem(view.items[0]!)
    expect(result.payload.tagIds).toEqual(['id-新课程'])
    expect(result.pendingTagNames).toBeUndefined()
    expect(view.itemValidationMessage(view.items[0]!)).toBeNull()
  } finally { reopened.unmount() }
})

it.each(['、古文、诗词、重点','古文、诗词、、重点','古文、诗词、重点、'])('retains source offsets on switching to custom tag grouping for %s', async legacyTagText => {
  const {wrapper,state} = await review()
  Object.assign(state,{step:1,selectedFile:{name:'旧标签.xlsx',kind:'xlsx',size:100}})
  try {
    for (const name of ['古文、诗词','重点']) app.tags.push({id:name,name,createdAt:1,updatedAt:1,questionCount:1})
    const view = wrapper.vm as unknown as ChoiceReview & {
      prepareExcelReview:(data:unknown)=>void; legacyTagChoices:{split:boolean|'custom'}[]; confirmUnknownTags:()=>Promise<void>
    }
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType:'单选题',stem:'旧标签',options:['甲','乙'],answer:'A',explanation:'',
      subjectName:'',chapterName:'',tagNames:['古文','诗词','重点'],legacyTagText,
    }]})
    view.legacyTagChoices[0]!.split = 'custom'
    await view.confirmUnknownTags()
    expect(view.toWordImportDraftItem(view.items[0]!).payload.tagIds).toEqual(['古文、诗词','重点'])
    expect(app.createTag).not.toHaveBeenCalled()
  } finally { wrapper.unmount() }
})

it('keeps the original compound tag ID when changing to custom splitting', async () => {
  const {wrapper,state} = await review()
  try {
    Object.assign(state,{step:1,selectedFile:{name:'标签.xlsx',kind:'xlsx',size:100}})
    for (const name of ['数学 、 物理','重点']) app.tags.push({id:name,name,createdAt:1,updatedAt:1,questionCount:1})
    const view=wrapper.vm as unknown as ChoiceReview & {prepareExcelReview:(data:unknown)=>void; legacyTagChoices:{split:string}[]; confirmUnknownTags:()=>Promise<void>}
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType:'单选题',stem:'标签',options:['甲','乙'],answer:'A',explanation:'',subjectName:'',chapterName:'',tagNames:[],legacyTagText:'数学、物理、重点',
    }]})
    view.legacyTagChoices[0]!.split='custom'
    await view.confirmUnknownTags()
    expect(view.toWordImportDraftItem(view.items[0]!).payload.tagIds).toEqual(['数学 、 物理','重点'])
    expect(app.createTag).not.toHaveBeenCalled()
  } finally { wrapper.unmount() }
})

it('can choose a new legacy-only tag after reopening a conflicting Excel draft', async () => {
  const {wrapper,state} = await review()
  try {
    Object.assign(state,{step:1,selectedFile:{name:'标签.xlsx',kind:'xlsx',size:100}})
    const view = wrapper.vm as unknown as ChoiceReview & {
      prepareExcelReview:(data:unknown)=>void
      fromWordImportDraftItem:(entry:WordImportDraftItem)=>ChoiceItem
      confirmTagColumns:(item:ChoiceItem, source:ExcelTagSource)=>void
      confirmUnknownTags:()=>Promise<void>
    }
    const tagSources = [{label:'第 4 列 · 标签',raw:'新课程标签',names:['新课程标签'],legacyExport:false},
      {label:'第 5 列 · 标签（JSON）',raw:'["重点"]',names:['重点'],legacyExport:false}]
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{rowNumber:2,questionType:'单选题',stem:'选择。',
      options:['甲','乙'],answer:'A',explanation:'',subjectName:'',chapterName:'',tagNames:['重点'],tagColumnReview:'原始两列',tagSources}]})
    const entry = view.toWordImportDraftItem(view.items[0]!)
    expect(entry.tagSources).toEqual(tagSources)
    const old = view.fromWordImportDraftItem({...entry,tagSources:undefined,tagColumnReview:'标签　新课程标签\n标签（JSON）　["重点"]'})
    expect(view.toWordImportDraftItem(old).tagSources?.map(s => s.names)).toEqual([['新课程标签'],['重点']])
    const item = view.fromWordImportDraftItem(entry)
    view.items.splice(0, 1, item)
    view.confirmTagColumns(item, entry.tagSources![0]!)
    expect(view.toWordImportDraftItem(item).pendingTagNames).toEqual(['新课程标签'])
    await view.confirmUnknownTags()
    expect(app.createTag.mock.calls).toEqual([['新课程标签']])
    expect(view.toWordImportDraftItem(item).payload.tagIds).toEqual(['id-新课程标签'])
  } finally { wrapper.unmount() }
})

it.each([['古文、诗词、甲、',[2],['古文、诗词','甲、']],['、甲、古文、诗词',[2],['、甲','古文、诗词']]] as const)('preserves the chosen delimiter in %s', async (name,cuts,expected) => {
  const {wrapper} = await review()
  try {
    for (const tag of ['古文、诗词','甲']) app.tags.push({id:tag,name:tag,questionCount:0,createdAt:1,updatedAt:1})
    const view = wrapper.vm as unknown as {chosenLegacyTagNames:(choice:unknown)=>string[]}
    expect(view.chosenLegacyTagNames({name,split:'custom',cuts})).toEqual(expected)
  } finally { wrapper.unmount() }
})

it('retains both conflicting Excel tag columns until the teacher confirms the row', async () => {
  const {wrapper,state}=await review()
  try {
    Object.assign(state,{step:1,selectedFile:{name:'标签.xlsx',kind:'xlsx',size:100}})
    const view=wrapper.vm as unknown as ChoiceReview & {prepareExcelReview:(data:unknown)=>void}
    const tagColumnReview='标签　重点\n标签（JSON）　[]'
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType:'单选题',stem:'标签',options:['甲','乙'],answer:'A',explanation:'',subjectName:'',chapterName:'',tagNames:[],tagColumnReview,
    }]})
    const item=view.items[0]!
    item.subjectId='s'; item.chapterId='c'
    expect(view.itemValidationMessage(item)).toContain('标签来源')
    expect(view.toWordImportDraftItem(item).tagColumnReview).toBe(tagColumnReview)
    Object.assign(item,{tagColumnReview:undefined})
    expect(view.toWordImportDraftItem(item).tagColumnReview).toBeUndefined()
  } finally { wrapper.unmount() }
})

it.each(['单选题','简答题'])('holds conflicting Excel answer aliases for review for %s', async questionType => {
  const {wrapper,state} = await review()
  Object.assign(state,{step:1,selectedFile:{name:'冲突列.xlsx',kind:'xlsx',size:100}})
  try {
    const view = wrapper.vm as unknown as ChoiceReview & {prepareExcelReview:(data:unknown)=>void}
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:['答案列冲突'],rows:[{
      rowNumber:2,questionType,stem:'核对',options:['甲','乙'],answer:'',explanation:'',answerReviewRequired:true,
      sourceOptionText:'答案　A\n正确答案　B',subjectName:'',chapterName:'',tagNames:[],
    }]})
    const entry = view.toWordImportDraftItem(view.items[0]!)
    expect(entry.payload.answerReviewRequired).toBe(true)
    expect(entry.sourceOptionText).toContain('正确答案　B')
    expect(view.itemValidationMessage(view.items[0]!)).toMatch(/核对|补充答案/u)
  } finally { wrapper.unmount() }
})

it.each([false, true, 'custom'] as const)('reviews compound tags inside longer legacy cells even when every name exists, mode=%s', async mode => {
  const { wrapper, state } = await review()
  Object.assign(state, { step:1, selectedFile:{name:'旧表.xlsx',kind:'xlsx',size:80} })
  try {
    for (const name of ['古文、诗词','诗词、重点','古文','诗词','重点']) {
      app.tags.push({ id:name, name, createdAt:1, updatedAt:1, questionCount:1 })
    }
    const view = wrapper.vm as unknown as ChoiceReview & {
      prepareExcelReview:(data:unknown)=>void; legacyTagChoices:{split:boolean|'custom';cuts:number[]}[]
      confirmUnknownTags:()=>Promise<void>
    }
    view.prepareExcelReview({sourceItemCount:1, omittedItemCount:0, warnings:[], rows:[{
      rowNumber:2,questionType:'单选题',stem:'标签组',options:['甲','乙'],answer:'B',explanation:'',
      subjectName:'',chapterName:'',tagNames:['古文','诗词','重点'],legacyTagText:'古文、诗词、重点',
    }]})
    expect(view.itemValidationMessage(view.items[0]!)).toContain('标签')
    const choice = view.legacyTagChoices[0]!
    choice.split = mode; choice.cuts = [1]
    await view.confirmUnknownTags()
    expect(view.toWordImportDraftItem(view.items[0]!).payload.tagIds).toEqual(
      mode === 'custom' ? ['古文','诗词、重点'] : mode ? ['古文','诗词','重点'] : ['古文、诗词','重点'])
    expect(app.createTag).not.toHaveBeenCalled()
  } finally { wrapper.unmount() }
})

it.each([false, true])('keeps the original legacy tag across draft recovery and splits only on request, split=%s', async split => {
  const { wrapper, state } = await review()
  app.tags.push({id:'existing', name:'古文、诗词', questionCount:1, createdAt:1, updatedAt:1})
  Object.assign(state, { step:1, selectedFile:{name:'旧表.xlsx',kind:'xlsx',size:80} })
  const view = wrapper.vm as unknown as ChoiceReview & {
    parserVersion:string; prepareExcelReview:(data:unknown) => void
    buildWordImportDraftPayload:() => WordImportDraftPayload
    legacyTagChoices:{name:string; split:boolean}[]; confirmUnknownTags:() => Promise<void>
    unknownTagDecisions:{name:string; create:boolean}[]
  }
  view.parserVersion = 'xlsx-text-v13'
  view.prepareExcelReview({sourceItemCount:1, omittedItemCount:0, warnings:[], rows:[{
    rowNumber:2, questionType:'单选题', stem:'保留原标签', options:['甲','乙'], answer:'B', explanation:'',
    subjectName:'', chapterName:'', tagNames:['古文','诗词'], legacyTagText:'古文、诗词',
  }]})
  const payload = view.buildWordImportDraftPayload()
  expect(view.itemValidationMessage(view.items[0]!)).toContain('标签')
  expect(view.legacyTagChoices).toEqual([{name:'古文、诗词', split:false}])
  expect(payload.items[0]?.legacyTagText).toBe('古文、诗词')
  wrapper.unmount()
  mocks.get.mockResolvedValueOnce({id:'previous', createdAt:1, autosavedAt:1, payload})
  mocks.confirm.mockResolvedValueOnce('confirm')
  const restored = shallowMount(WordImportView)
  try {
    await flushPromises()
    const reader = restored.vm as unknown as typeof view
    reader.legacyTagChoices[0]!.split = split
    await reader.confirmUnknownTags()
    if (split) {
      expect(reader.unknownTagDecisions.map(d => d.name)).toEqual(['古文','诗词'])
      await reader.confirmUnknownTags()
    }
    const entry = reader.toWordImportDraftItem(reader.items[0]!)
    expect(entry.payload.tagIds).toEqual(split ? ['id-古文','id-诗词'] : ['existing'])
    expect(entry.legacyTagText).toBeUndefined()
    expect(app.createTag).toHaveBeenCalledTimes(split ? 2 : 0)
  } finally { restored.unmount() }
})

it.each(['AB CE', 'ABC DE', 'ＡＢＣ　ＤＥ'])('blocks the out-of-range grouped key %s before confirmation', async key => {
  const { wrapper } = await review()
  try {
    const view = wrapper.vm as unknown as ChoiceReview
    const item = excelChoice(view, ['甲','乙','丙','丁'], key)
    item.type = 'multiple_choice'
    expect(view.itemValidationMessage(item)).toMatch(/不存在的选项/)
  } finally { wrapper.unmount() }
})

it('keeps unresolved Excel options in drafts and maps their original letters only after the type is chosen', async () => {
  const {wrapper,state} = await review()
  Object.assign(state,{step:1,selectedFile:{name:'学校题库.xlsx',size:100,kind:'xlsx'}})
  const view = wrapper.vm as unknown as ChoiceReview & {
    prepareExcelReview: (analysis: unknown) => void
    unknownTypeDecisions: Array<{action:string;mapTo:string}>
    confirmUnknownTypes: () => Promise<void>; unknownTypeDialogOpen:boolean
    fromWordImportDraftItem: (entry: WordImportDraftItem) => ChoiceItem
  }
  try {
    const row = {questionType:'K型题',rowNumber:2,stem:'题干',options:['甲','','丙'],answer:'C',subjectName:'',chapterName:'',explanation:'',tagNames:[]}
    view.prepareExcelReview({sourceItemCount:2,omittedItemCount:0,warnings:[],rows:[row,{...row,rowNumber:3,options:['一','二','三'],answer:'B',optionReviewRequired:true}]})
    const saved = view.toWordImportDraftItem(view.items[0]!)
    expect(saved.unresolvedExcelType).toBe('K型题')
    const recovered = view.fromWordImportDraftItem(saved)
    expect(recovered.options.map(option => option.plainText)).toEqual(['甲','','丙'])
    view.items[0] = recovered
    Object.assign(view.unknownTypeDecisions[0]!,{action:'map',mapTo:'single_choice'})
    await view.confirmUnknownTypes()
    expect(view.unknownTypeDialogOpen).toBe(false)
    expect(view.items.map(item => item.options.map(option => option.plainText))).toEqual([['甲','丙'],['一','二','三']])
    expect(view.items.map(item => item.answer.plainText)).toEqual(['B','B'])
    expect(view.toWordImportDraftItem(view.items[1]!).payload.answerReviewRequired).toBe(true)
  } finally { wrapper.unmount() }
})

it.each([
  ['xlsx-text-v2', undefined],
  ['xlsx-text-v2', 1],
  ['xlsx-text-v3', undefined],
  ['xlsx-text-v3', 2],
  ['xlsx-text-v4', undefined],
  ['xlsx-text-v5', 3],
  ['xlsx-text-v6', 4],
  ['xlsx-text-v7', 5],
  ['xlsx-text-v8', 6],
  ['xlsx-text-v10', 8],
  ['xlsx-text-v17', 15], ['xlsx-text-v11', 9],
    ['xlsx-text-v21', 19], ['xlsx-text-v22', 20], ['w1-ooxml-images-formulas-tables-27', 20],
    ['w1-ooxml-images-formulas-tables-26', 19],
  ['w1-ooxml-images-formulas-tables-16', 9],
])('requires one option-content review for an older Excel draft (%s, review %s)', async (parserVersion, excelAnswerReviewVersion) => {
  const { wrapper } = await review()
  const view = wrapper.vm as unknown as ChoiceReview
  const oldItem = view.toWordImportDraftItem(excelChoice(view, ['甲', '丙', '丁'], 'C'))
  wrapper.unmount()
  mocks.get.mockResolvedValueOnce({ id:'old', autosavedAt:1, createdAt:1, payload:{
    schemaVersion:1, sourceFileName:'旧表.xlsx', sourceFileSize:1, parserVersion, excelAnswerReviewVersion, items:[oldItem],
  } })
  mocks.confirm.mockRejectedValueOnce('cancel')
  const recovered = shallowMount(WordImportView)
  try {
    await flushPromises()
    const state = recovered.vm as unknown as ChoiceReview & { buildWordImportDraftPayload: () => WordImportDraftPayload }
    expect(state.itemValidationMessage(state.items[0]!)).toMatch(/核对答案/)
    expect(state.toWordImportDraftItem(state.items[0]!).payload.answerReviewRequired).toBe(true)
    expect(mocks.remove).not.toHaveBeenCalled()
    state.items[0]!.answerReviewRequired = false
    const payload = state.buildWordImportDraftPayload()
    expect(payload).toMatchObject({ parserVersion, choiceAnswerReviewVersion:21 })
    mocks.get.mockResolvedValueOnce({ id:'old', autosavedAt:2, createdAt:1, payload })
    mocks.confirm.mockResolvedValueOnce('confirm')
    const reopened = shallowMount(WordImportView)
    try {
      await flushPromises()
      const next = reopened.vm as unknown as ChoiceReview
      expect(next.items[0]!.answerReviewRequired).toBe(false)
    } finally { reopened.unmount() }
  } finally { recovered.unmount() }
})

it.each(['single_choice','short_answer'])('carries the legacy Excel review requirement through mapping to %s', async code => {
  const {wrapper} = await review()
  const initial = wrapper.vm as unknown as ChoiceReview
  const entry = initial.toWordImportDraftItem(excelChoice(initial,['第一段','另一项','Lewis wrote the story.'],'A'))
  entry.payload.type = 'short_answer'
  entry.payload.answerReviewRequired = false
  entry.unresolvedExcelType = 'K型题'
  wrapper.unmount()
  mocks.get.mockResolvedValueOnce({id:'old',autosavedAt:1,createdAt:1,payload:{schemaVersion:1,sourceFileName:'旧表.xlsx',sourceFileSize:1,parserVersion:'xlsx-text-v5',excelAnswerReviewVersion:3,items:[entry]}})
  mocks.confirm.mockRejectedValueOnce('cancel')
  const reopened = shallowMount(WordImportView)
  try {
    await flushPromises()
    const v = reopened.vm as unknown as ChoiceReview & {unknownTypeDecisions:Array<{action:string;mapTo:string}>;confirmUnknownTypes:()=>Promise<void>}
    Object.assign(v.unknownTypeDecisions[0]!,{action:'map',mapTo:code})
    await v.confirmUnknownTypes()
    expect(v.toWordImportDraftItem(v.items[0]!).payload.answerReviewRequired).toBe(code === 'single_choice')
    if (code === 'single_choice') expect(v.itemValidationMessage(v.items[0]!)).toMatch(/核对/)
  } finally { reopened.unmount() }
})

it('shares pending autosave and holds navigation and native close until the newest edit is persisted', async () => {
  let first!: (value: unknown) => void, second!: (value: unknown) => void
  mocks.save.mockImplementationOnce(() => new Promise(resolve => { first = resolve }))
    .mockImplementationOnce(() => new Promise(resolve => { second = resolve }))
  const { wrapper, state } = await review()
  try {
    const autosave = state.autosaveWordImportDraft()
    let navigated = false, closed = false
    const leaving = mocks.leave!().then(ok => { navigated = ok })
    const closing = canCloseApplication().then(ok => { closed = ok })
    state.items[0]!.stem = plainTextRichContent('B')
    await nextTick()
    first({ autosavedAt: 1 }); await flushPromises()
    expect(mocks.save).toHaveBeenCalledTimes(2)
    expect(mocks.save.mock.calls[1]![0].items[0].payload.stem.plainText).toBe('B')
    expect(navigated || closed).toBe(false)
    second({ autosavedAt: 2 }); await Promise.all([autosave, leaving, closing])
    expect(navigated && closed).toBe(true)
    expect(state.draftDirty).toBe(false)
    expect(app.pendingDraftCount).toBe(1)
  } finally { wrapper.unmount() }
})

it('retains edits and blocks both guards after persistence fails, then allows a successful retry', async () => {
  const { wrapper, state } = await review()
  try {
    mocks.save.mockRejectedValueOnce(new Error('disk full'))
    expect(await mocks.leave!()).toBe(false)
    expect(state.draftDirty).toBe(true)
    mocks.save.mockRejectedValueOnce(new Error('disk full'))
    expect(await canCloseApplication()).toBe(false)
    expect(await mocks.leave!()).toBe(true)
  } finally { wrapper.unmount() }
})

it('a caller timeout cannot start overlapping writes or delete before a late save finishes', async () => {
  const { wrapper, state } = await review()
  vi.useFakeTimers()
  let finish!: (value: unknown) => void
  mocks.save.mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
  try {
    const leaving = mocks.leave!()
    await vi.advanceTimersByTimeAsync(60_001)
    expect(await leaving).toBe(false)
    expect(state.draftAutosaving).toBe(true)
    state.items[0]!.stem = plainTextRichContent('B')
    const retry = state.autosaveWordImportDraft()
    const deleting = state.deletePersistedWordImportDraft()
    expect(mocks.save).toHaveBeenCalledTimes(1)
    expect(mocks.remove).not.toHaveBeenCalled()
    finish({ autosavedAt: 1 })
    await Promise.all([retry, deleting])
    expect(mocks.save).toHaveBeenCalledTimes(2)
    expect(mocks.save.mock.calls[1]![0].items[0].payload.stem.plainText).toBe('B')
    expect(mocks.remove).toHaveBeenCalledTimes(1)
  } finally { wrapper.unmount() }
})

it('requires a teacher decision after restoring conflicting stem columns and retains the selected question', async () => {
  const {wrapper,state}=await review()
  try {
    Object.assign(state,{step:1,selectedFile:{name:'两列.xlsx',kind:'xlsx',size:100}})
    const v=wrapper.vm as any
    const note='题干（来源列不一致，请核对）\n第 2 列 · 题干　最小？\n第 3 列 · 题目　最大？'
    v.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType:'单选题',stem:'',options:['10','20'],answer:'B',explanation:'',subjectName:'',chapterName:'',tagNames:[],fieldColumnReview:note,
    }]})
    const restored=v.fromWordImportDraftItem(v.toWordImportDraftItem(v.items[0]))
    expect(restored.fieldColumnReview).toBe(note)
    Object.assign(restored,{subjectId:'s',chapterId:'c',stem:plainTextRichContent('最大？')})
    expect(v.itemValidationMessage(restored)).toContain('来源列')
    restored.fieldColumnReview=undefined
    expect(v.itemValidationMessage(restored)).toBeFalsy()
    expect(v.itemDraft(restored)).toMatchObject({stem:{plainText:'最大？'},answer:{plainText:'B'}})
  } finally {wrapper.unmount()}
})

it('keeps oversized source names until the teacher supplies valid replacements', async () => {
  const {wrapper,state}=await review()
  try {
    Object.assign(state,{step:1,selectedFile:{name:'标签.xlsx',kind:'xlsx',size:100}})
    const view=wrapper.vm as any
    const source={label:'第4列',raw:'甲'.repeat(51),names:['甲'.repeat(51)],legacyExport:false}
    view.prepareExcelReview({sourceItemCount:1,omittedItemCount:0,warnings:[],rows:[{
      rowNumber:2,questionType:'简答题',stem:'内容',options:[],answer:'参考',explanation:'',subjectName:'',chapterName:'',tagNames:source.names,tagColumnReview:source.raw,tagSources:[source],
    }]})
    const item=view.items[0]
    expect(item.pendingTagNames).toEqual([])
    view.confirmTagColumns(item,source)
    expect(item.tagColumnReview).toBe(source.raw)
    mocks.prompt.mockResolvedValueOnce({value:'新的标签\n新复合，标签'})
    await view.replaceExcelTags(item)
    const validate=mocks.prompt.mock.lastCall![2].inputValidator
    expect(validate('㈱'.repeat(17))).not.toBe(true)
    expect(item.pendingTagNames).toEqual(['新的标签','新复合，标签'])
    expect(view.toWordImportDraftItem(item).tagColumnReview).toBeUndefined()
    expect(item.tagIds).toEqual([])
  } finally {wrapper.unmount()}
})

it('confirms and publishes an implicit judgment using the built-in defaults during first load', async () => {
  const { wrapper } = await review()
  try {
    const view = wrapper.vm as any
    const texts = ['一、判断题','1. 两者测值相同。','【答案】正确']
    const [item] = view.recognizeAnalysis({paragraphs: texts.map((text,index) => ({text,index})), warnings: []})
    Object.assign(item,{subjectId:'s',chapterId:'c'})
    expect(item.options.map((q:RichContent)=>q.plainText)).toEqual(['正确','错误'])
    expect(view.itemValidationMessage(item)).toBeNull()
    expect(publishDraft(view.itemDraft(item)).correctChoices).toEqual([item.optionIds[0]])
  } finally { wrapper.unmount() }
})

it('uses stable optionIds keys so deleting an option preserves surviving RichTextEditor instances', async () => {
  let nextInstanceId = 1
  const unmountedIds: number[] = []
  const modelValueChanges = new Map<number, string[]>()

  const RichTextEditorStub = defineComponent({
    name: 'RichTextEditor',
    props: {
      modelValue: { type: Object as () => RichContent, required: true },
    },
    emits: ['update:modelValue'],
    setup(props) {
      const instanceId = nextInstanceId++
      modelValueChanges.set(instanceId, [])
      watch(
        () => props.modelValue?.plainText,
        (nextText) => {
          modelValueChanges.get(instanceId)?.push(nextText ?? '')
        },
      )
      onUnmounted(() => {
        unmountedIds.push(instanceId)
      })
      return () => h('div', {
        class: 'mock-rich-editor',
        'data-instance-id': String(instanceId),
        'data-plain-text': props.modelValue?.plainText ?? '',
      })
    },
  })

  const wrapper = shallowMount(WordImportView, {
    global: {
      stubs: {
        RichTextEditor: RichTextEditorStub,
      },
    },
  })
  try {
    await flushPromises()
    const state = wrapper.vm as unknown as ChoiceReview & {
      step: number
      selectedFile: unknown
      draftReady: boolean
      activeItemId: string
      addOption: (item: ChoiceItem) => void
      updateOption: (item: ChoiceItem, index: number, content: RichContent) => void
    }
    const item = {
      id: 'q-stable-key',
      ordinal: 1,
      selected: true,
      type: 'single_choice',
      stem: plainTextRichContent('题干'),
      options: [
        plainTextRichContent('选项甲'),
        plainTextRichContent('选项乙'),
        plainTextRichContent('选项丙'),
      ],
      optionIds: ['opt-stable-a', 'opt-stable-b', 'opt-stable-c'],
      answer: plainTextRichContent('B'),
      explanation: plainTextRichContent(''),
      subjectId: 's',
      chapterId: 'c',
      tagIds: [],
      resourceRefs: [],
      status: 'ok',
      duplicateKind: 'none',
      duplicateCandidate: null,
      duplicateChecking: false,
      duplicateNeedsCheck: false,
    }
    Object.assign(state, {
      step: 2,
      selectedFile: { name: 'test.docx', size: 1, kind: 'docx' },
      draftReady: true,
      activeItemId: item.id,
      items: [item],
    })
    await nextTick()

    const readOptionInstances = () => wrapper
      .findAll('.review-option .mock-rich-editor')
      .map((node) => ({
        instanceId: Number(node.attributes('data-instance-id')),
        text: node.attributes('data-plain-text'),
      }))

    const initial = readOptionInstances()
    expect(initial.map((entry) => entry.text)).toEqual(['选项甲', '选项乙', '选项丙'])
    const [instA, instB, instC] = initial.map((entry) => entry.instanceId) as [number, number, number]

    // 删除首项选项甲：仅卸载 instA，存活选项乙/丙保留原 RichTextEditor 实例且不发生错位更新
    state.removeOption(state.items[0]!, 0)
    await nextTick()

    const afterDelete = readOptionInstances()
    expect(afterDelete).toEqual([
      { instanceId: instB, text: '选项乙' },
      { instanceId: instC, text: '选项丙' },
    ])
    expect(unmountedIds).toContain(instA)
    expect(unmountedIds).not.toContain(instB)
    expect(unmountedIds).not.toContain(instC)
    expect(modelValueChanges.get(instB)).toEqual([])
    expect(modelValueChanges.get(instC)).toEqual([])

    // 原地编辑与新增选项（含防御性缺失 optionIds 场景）时保持已有实例稳定并补齐唯一 ID
    state.updateOption(state.items[0]!, 0, plainTextRichContent('选项乙改'))
    state.items[0]!.optionIds.splice(1)
    state.addOption(state.items[0]!)
    await nextTick()

    expect(state.items[0]!.optionIds).toHaveLength(3)
    expect(new Set(state.items[0]!.optionIds).size).toBe(3)
    expect(state.items[0]!.optionIds.every(Boolean)).toBe(true)
    const afterAdd = readOptionInstances()
    expect(afterAdd[0]).toEqual({ instanceId: instB, text: '选项乙改' })
    expect(modelValueChanges.get(instB)).toEqual(['选项乙改'])
  } finally {
    wrapper.unmount()
  }
})

it('blocks re-selection and duplicate recognition starts while offline recognition task is running (H3)', async () => {
  let rejectImport!: (reason?: unknown) => void
  mocks.beginWordImport.mockImplementationOnce(() => new Promise((_, reject) => {
    rejectImport = reject
  }))

  const wrapper = shallowMount(WordImportView, {
    global: {
      stubs: {
        ElButton: {
          props: ['disabled'],
          template: '<button :disabled="disabled"><slot /></button>',
        },
      },
    },
  })
  try {
    await flushPromises()
    const state = wrapper.vm as unknown as {
      step: number
      selectedFile: { name: string; size: number; path: string; kind: 'docx' | 'xlsx' } | null
      recognitionTaskId: string | null
      startRecognition: () => Promise<void>
      reset: () => Promise<void>
    }
    state.selectedFile = { name: 'demo.docx', size: 128, path: 'C:\\demo.docx', kind: 'docx' }
    await nextTick()

    const running = state.startRecognition()
    await flushPromises()

    expect(state.step).toBe(1)
    expect(state.recognitionTaskId).toBeTruthy()
    const taskId = state.recognitionTaskId

    // 识别期间重复调用 startRecognition 被防重入拦截
    await state.startRecognition()
    expect(mocks.beginWordImport).toHaveBeenCalledTimes(1)

    // 右上角“重新选择”按钮处于禁用态，且直接调用 reset() 会提示并保留识别状态
    const resetBtn = wrapper.findAll('button').find((btn) => btn.text().includes('重新选择'))!
    expect(resetBtn.attributes('disabled')).toBeDefined()
    await state.reset()
    expect(ElMessage.info).toHaveBeenCalledWith('文件仍在识别，请等待完成或先点击“取消识别”。')
    expect(state.step).toBe(1)
    expect(state.recognitionTaskId).toBe(taskId)

    rejectImport(new Error('TASK_CANCELLED'))
    await running
    await flushPromises()

    expect(state.recognitionTaskId).toBeNull()
    expect(resetBtn.attributes('disabled')).toBeUndefined()
  } finally {
    wrapper.unmount()
  }
})

it('removes already-resolved unknown types on partial failure so retries never recreate duplicates (L6)', async () => {
  app.questionTypes.push(...fallbackQuestionTypes)
  const { wrapper } = await review()
  try {
    const state = wrapper.vm as unknown as {
      items: Array<{
        id: string
        ordinal: number
        selected: boolean
        type: string
        stem: RichContent
        options: RichContent[]
        optionIds: string[]
        answer: RichContent
        explanation: RichContent
        subjectId: string
        chapterId: string
        tagIds: string[]
        resourceRefs: unknown[]
        status: string
        detectedUnknownTypeName?: string | null
        suggestedBehavior?: string | null
        duplicateKind: string
        duplicateCandidate: null
        duplicateChecking: boolean
        duplicateNeedsCheck: boolean
      }>
      unknownTypeDialogOpen: boolean
      unknownTypeDecisions: Array<{
        name: string
        count: number
        action: 'create' | 'map'
        behavior: 'open_response' | 'single_choice' | 'multiple_choice'
        defaultOptionsText: string
        mapTo: string
      }>
      draftDirty: boolean
      confirmUnknownTypes: () => Promise<void>
    }

    const baseItem = state.items[0]!
    state.items = [
      { ...baseItem, id: 'item-a', ordinal: 1, detectedUnknownTypeName: '新题型甲', suggestedBehavior: 'open_response' },
      { ...baseItem, id: 'item-b', ordinal: 2, detectedUnknownTypeName: '新题型乙', suggestedBehavior: 'open_response' },
    ]
    state.unknownTypeDialogOpen = true
    state.draftDirty = false
    state.unknownTypeDecisions = [
      { name: '新题型甲', count: 1, action: 'create', behavior: 'open_response', defaultOptionsText: '', mapTo: 'short_answer' },
      { name: '新题型乙', count: 1, action: 'create', behavior: 'open_response', defaultOptionsText: '', mapTo: 'short_answer' },
    ]

    // 第一次执行：新题型甲创建成功，新题型乙中途失败
    app.saveQuestionType
      .mockResolvedValueOnce({
        code: 'custom_a',
        name: '新题型甲',
        behavior: 'open_response',
        aliases: [],
        defaultOptions: [],
        sortOrder: 9000,
        isBuiltin: false,
        isEnabled: true,
      })
      .mockRejectedValueOnce(new Error('sqlite busy'))

    await state.confirmUnknownTypes()
    await flushPromises()

    expect(state.items[0]!.type).toBe('custom_a')
    expect(state.items[0]!.detectedUnknownTypeName).toBeNull()
    expect(state.items[1]!.detectedUnknownTypeName).toBe('新题型乙')
    expect(state.unknownTypeDecisions.map((d) => d.name)).toEqual(['新题型乙'])
    expect(state.unknownTypeDialogOpen).toBe(true)
    expect(state.draftDirty).toBe(true)

    // 重试提交：仅处理剩余的新题型乙，不再重复创建新题型甲
    app.saveQuestionType.mockResolvedValueOnce({
      code: 'custom_b',
      name: '新题型乙',
      behavior: 'open_response',
      aliases: [],
      defaultOptions: [],
      sortOrder: 9001,
      isBuiltin: false,
      isEnabled: true,
    })

    await state.confirmUnknownTypes()
    await flushPromises()

    expect(app.saveQuestionType).toHaveBeenCalledTimes(3)
    expect(app.saveQuestionType.mock.calls.map((call) => call[0].name)).toEqual(['新题型甲', '新题型乙', '新题型乙'])
    expect(state.items[1]!.type).toBe('custom_b')
    expect(state.items[1]!.detectedUnknownTypeName).toBeNull()
    expect(state.unknownTypeDecisions).toEqual([])
    expect(state.unknownTypeDialogOpen).toBe(false)
  } finally {
    wrapper.unmount()
  }
})

it('preserves unknown type names, options, and inferred behavior when saving and recovering .docx drafts (M7)', async () => {
  app.questionTypes.push(...fallbackQuestionTypes)
  const { wrapper, state } = await review()
  let reopened: ReturnType<typeof shallowMount> | undefined
  try {
    state.selectedFile = { name: '自定义题型试卷.docx', size: 2048, kind: 'docx' }
    const view = wrapper.vm as unknown as ChoiceReview & {
      buildWordImportDraftPayload: () => WordImportDraftPayload
      items: Array<Record<string, unknown>>
    }
    const base = view.items[0]!
    view.items = [
      {
        ...base,
        id: 'docx-choice-unknown',
        ordinal: 1,
        type: 'short_answer',
        stem: plainTextRichContent('请从下列情境中选出最佳做法'),
        options: [plainTextRichContent('做法甲'), plainTextRichContent('做法乙'), plainTextRichContent('做法丙')],
        optionIds: ['opt-1', 'opt-2', 'opt-3'],
        answer: plainTextRichContent('A'),
        detectedUnknownTypeName: '情境辨析题',
        suggestedBehavior: 'single_choice',
      },
      {
        ...base,
        id: 'docx-open-unknown',
        ordinal: 2,
        type: 'short_answer',
        stem: plainTextRichContent('结合案例谈谈看法'),
        options: [],
        optionIds: [],
        answer: plainTextRichContent('言之成理即可'),
        detectedUnknownTypeName: '综合论述题',
        suggestedBehavior: 'open_response',
      },
    ]

    const savedPayload = view.buildWordImportDraftPayload()
    expect(savedPayload.items[0]!.unresolvedExcelType).toBe('情境辨析题')
    expect(savedPayload.items[0]!.payload.options.map((o) => o.content.plainText)).toEqual(['做法甲', '做法乙', '做法丙'])
    expect(savedPayload.items[1]!.unresolvedExcelType).toBe('综合论述题')
    expect(savedPayload.items[1]!.payload.options).toEqual([])

    wrapper.unmount()
    mocks.get.mockResolvedValueOnce({
      id: 'docx-draft',
      createdAt: 1,
      autosavedAt: 2,
      payload: savedPayload,
    })

    reopened = shallowMount(WordImportView)
    await flushPromises()

    const restored = reopened.vm as unknown as {
      items: Array<{
        detectedUnknownTypeName?: string | null
        suggestedBehavior?: string | null
        options: RichContent[]
      }>
      unknownTypeDialogOpen: boolean
      unknownTypeDecisions: Array<{ name: string; behavior: string }>
    }

    expect(restored.unknownTypeDialogOpen).toBe(true)
    expect(restored.items[0]!.detectedUnknownTypeName).toBe('情境辨析题')
    expect(restored.items[0]!.options.map((o) => o.plainText)).toEqual(['做法甲', '做法乙', '做法丙'])
    expect(restored.items[0]!.suggestedBehavior).toBe('single_choice')
    expect(restored.items[1]!.detectedUnknownTypeName).toBe('综合论述题')
    expect(restored.items[1]!.suggestedBehavior).toBe('open_response')
    expect(restored.unknownTypeDecisions).toEqual([
      expect.objectContaining({ name: '情境辨析题', behavior: 'single_choice' }),
      expect.objectContaining({ name: '综合论述题', behavior: 'open_response' }),
    ])
  } finally {
    reopened?.unmount()
    wrapper.unmount()
  }
})

it('clears completed review items and offers manual retry without rewriting stale draft when final deletion fails (M8)', async () => {
  app.questionTypes.push(...fallbackQuestionTypes)
  app.subjects.push({
    id: 'sub-1',
    name: '数学',
    sortOrder: 1,
    questionCount: 0,
    chapters: [{ id: 'ch-1', subjectId: 'sub-1', name: '第一章', sortOrder: 1, questionCount: 0, units: [] }],
  })

  const wrapper = shallowMount(WordImportView, {
    global: {
      stubs: {
        ElButton: {
          props: ['disabled', 'loading'],
          template: '<button :disabled="disabled || loading"><slot /></button>',
        },
      },
    },
  })
  try {
    await flushPromises()
    const state = wrapper.vm as unknown as {
      step: number
      selectedFile: { name: string; size: number; kind: 'docx' | 'xlsx' } | null
      draftReady: boolean
      draftDirty: boolean
      hasPersistedDraft: boolean
      staleDraftCleanupError: string
      activeItemId: string | null
      items: Array<Record<string, unknown>>
      result: { success: number; failed: number; skipped: number }
      confirmImport: () => Promise<void>
      skipItem: (item: Record<string, unknown>) => Promise<void>
      autosaveWordImportDraft: (show?: boolean, force?: boolean) => Promise<boolean>
    }

    const item = {
      id: 'final-item-1',
      ordinal: 1,
      selected: true,
      type: 'short_answer',
      stem: plainTextRichContent('最后一道待导入题目'),
      options: [],
      optionIds: [],
      answer: plainTextRichContent('参考答案'),
      explanation: plainTextRichContent(''),
      subjectId: 'sub-1',
      chapterId: 'ch-1',
      tagIds: [],
      resourceRefs: [],
      status: 'ok',
      duplicateKind: 'none',
      duplicateCandidate: null,
      duplicateChecking: false,
      duplicateNeedsCheck: false,
    }
    Object.assign(state, {
      step: 2,
      selectedFile: { name: '末批.docx', size: 128, kind: 'docx' },
      draftReady: true,
      hasPersistedDraft: true,
      activeItemId: item.id,
      items: [item],
    })
    await nextTick()

    mocks.saveImportedQuestions.mockResolvedValueOnce(['final-item-1'])
    mocks.remove.mockRejectedValueOnce(new Error('sqlite busy on delete'))

    await state.confirmImport()
    await flushPromises()

    // 整批已完成：必须清空审查列表与脏态，并进入完成页，不把已入库题写回草稿
    expect(state.items).toEqual([])
    expect(state.activeItemId).toBeNull()
    expect(state.draftReady).toBe(false)
    expect(state.draftDirty).toBe(false)
    expect(state.step).toBe(3)
    expect(state.result).toEqual({ success: 1, failed: 0, skipped: 0 })
    expect(state.hasPersistedDraft).toBe(true)
    expect(state.staleDraftCleanupError).toContain('sqlite busy on delete')

    // 触发自动保存也绝不会回写旧草稿
    await state.autosaveWordImportDraft(true, true)
    expect(mocks.save).not.toHaveBeenCalled()

    // 结果页展示独立“重试清理旧草稿”按钮，点击后成功清理
    const retryBtn = wrapper.findAll('button').find((btn) => btn.text().includes('重试清理旧草稿'))
    expect(retryBtn).toBeDefined()
    mocks.remove.mockResolvedValueOnce(undefined)
    await retryBtn!.trigger('click')
    await flushPromises()

    expect(mocks.remove).toHaveBeenCalledTimes(2)
    expect(state.hasPersistedDraft).toBe(false)
    expect(state.staleDraftCleanupError).toBe('')
    expect(state.result).toEqual({ success: 1, failed: 0, skipped: 0 })

    // 同样验证 skipItem 跳过最后一题且删草稿失败时不会保留该项或重复累加 skipped
    const skipOnly = { ...item, id: 'final-skip-1', ordinal: 1 }
    Object.assign(state, {
      step: 2,
      selectedFile: { name: '末批.docx', size: 128, kind: 'docx' },
      draftReady: true,
      hasPersistedDraft: true,
      activeItemId: skipOnly.id,
      items: [skipOnly],
      result: { success: 0, failed: 0, skipped: 0 },
    })
    await nextTick()
    mocks.remove.mockRejectedValueOnce(new Error('disk readonly'))

    await state.skipItem(skipOnly)
    await flushPromises()

    expect(state.items).toEqual([])
    expect(state.draftDirty).toBe(false)
    expect(state.step).toBe(3)
    expect(state.result).toEqual({ success: 0, failed: 0, skipped: 1 })
    expect(state.hasPersistedDraft).toBe(true)
    expect(mocks.save).not.toHaveBeenCalled()
  } finally {
    wrapper.unmount()
  }
})

it('uses refreshTaxonomy instead of initialize in discardUnreadableWordImportDraft without unmounting shell view (M9)', async () => {
  mocks.get.mockRejectedValueOnce(new Error('corrupted json'))

  const ShellHost = defineComponent({
    setup() {
      return () => (app.loading ? h('div', { class: 'shell-loading' }, 'loading') : h(WordImportView))
    },
  })
  const wrapper = shallowMount(ShellHost, {
    global: {
      stubs: {
        WordImportView: false,
        ElButton: {
          props: ['disabled'],
          template: '<button :disabled="disabled"><slot /></button>',
        },
      },
    },
  })
  try {
    await flushPromises()
    const view = wrapper.getComponent(WordImportView)
    const state = view.vm as unknown as {
      draftReadBlocked: boolean
      discardUnreadableWordImportDraft: () => Promise<void>
    }
    expect(state.draftReadBlocked).toBe(true)

    mocks.get.mockResolvedValueOnce(null)
    await state.discardUnreadableWordImportDraft()
    await flushPromises()

    expect(mocks.remove).toHaveBeenCalledTimes(1)
    expect(app.initialize).not.toHaveBeenCalled()
    expect(app.refreshTaxonomy).toHaveBeenCalledTimes(1)
    expect(app.loading).toBe(false)
    expect(wrapper.find('.shell-loading').exists()).toBe(false)
    expect(state.draftReadBlocked).toBe(false)
    // 初次读取失败 1 次 + 删除后复检 1 次，不存在重挂载循环
    expect(mocks.get).toHaveBeenCalledTimes(2)
  } finally {
    wrapper.unmount()
  }

  // 若 refreshTaxonomy 期间组件卸载，返回后不得继续执行 offerWordImportDraftRecovery
  mocks.get.mockReset().mockRejectedValueOnce(new Error('corrupted json'))
  mocks.remove.mockReset().mockResolvedValue(undefined)
  let resolveRefresh!: (ok: boolean) => void
  app.refreshTaxonomy.mockImplementationOnce(() => new Promise((resolve) => { resolveRefresh = resolve }))

  const second = shallowMount(WordImportView)
  await flushPromises()
  const discarding = (second.vm as unknown as { discardUnreadableWordImportDraft: () => Promise<void> }).discardUnreadableWordImportDraft()
  await flushPromises()
  expect(app.refreshTaxonomy).toHaveBeenCalledTimes(2)

  second.unmount()
  resolveRefresh(true)
  await discarding
  await flushPromises()

  expect(mocks.get).toHaveBeenCalledTimes(1)
})

it('guards leave, close, and reset during the prepareReviewTimer transition window after recognitionTaskId clears (L5)', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] })
  mocks.beginWordImport.mockResolvedValueOnce({
    analysis: {
      isValid: true,
      archiveBytes: 512,
      partCount: 3,
      paragraphCount: 1,
      formulaCount: 0,
      paragraphs: [],
      diagnostics: [],
      visibleText: '1. 测试题干\n答案：略',
    },
    draft: {
      id: 'placeholder-draft',
      createdAt: 1,
      autosavedAt: 1,
      payload: {
        schemaVersion: 1,
        sourceFileName: 'demo.docx',
        sourceFileSize: 512,
        parserVersion: 'w1-ooxml-images-formulas-tables-28',
        importSessionId: 'session-1',
        items: [],
      },
    },
    images: [],
    formulas: [],
    tables: [],
  })

  const wrapper = shallowMount(WordImportView, {
    global: {
      stubs: {
        ElButton: {
          props: ['disabled'],
          template: '<button :disabled="disabled"><slot /></button>',
        },
      },
    },
  })
  try {
    await flushPromises()
    const state = wrapper.vm as unknown as {
      step: number
      selectedFile: { name: string; size: number; path: string; kind: 'docx' | 'xlsx' } | null
      recognitionTaskId: string | null
      preparingReview: boolean
      startRecognition: () => Promise<void>
      reset: () => Promise<void>
    }
    state.selectedFile = { name: 'demo.docx', size: 512, path: 'C:\\demo.docx', kind: 'docx' }
    await nextTick()

    await state.startRecognition()
    await flushPromises()

    // 后端任务结束已清空 recognitionTaskId，但 250ms 过渡定时器尚未执行
    expect(state.recognitionTaskId).toBeNull()
    expect(state.preparingReview).toBe(true)
    expect(state.step).toBe(1)

    const resetBtn = wrapper.findAll('button').find((btn) => btn.text().includes('重新选择'))!
    expect(resetBtn.attributes('disabled')).toBeDefined()
    expect(await mocks.leave!()).toBe(false)
    expect(await canCloseApplication()).toBe(false)

    const unloadEvent = new Event('beforeunload', { cancelable: true })
    window.dispatchEvent(unloadEvent)
    expect(unloadEvent.defaultPrevented).toBe(true)

    await state.reset()
    expect(state.step).toBe(1)
    expect(mocks.remove).not.toHaveBeenCalled()

    // 过渡定时器触发后进入审查页并复位 preparingReview
    await vi.advanceTimersByTimeAsync(250)
    await flushPromises()

    expect(state.preparingReview).toBe(false)
    expect(state.step).toBe(2)
  } finally {
    wrapper.unmount()
  }
})

it('disables the Word picker during Excel inspection and ignores stale chooseNativeFile responses (L6)', async () => {
  let resolveExcelInspect!: (value: { sheetNames: string[]; defaultSheetName: string; sourceFileName: string; sourceFileSize: number }) => void
  mocks.pickXlsxFile.mockResolvedValueOnce('C:\\slow.xlsx')
  mocks.inspectExcelWorkbook.mockImplementationOnce(() => new Promise((resolve) => {
    resolveExcelInspect = resolve
  }))

  const wrapper = shallowMount(WordImportView)
  try {
    await flushPromises()
    const state = wrapper.vm as unknown as {
      excelInspectionRunning: boolean
      selectedFile: { name: string; size: number; path?: string; kind: 'docx' | 'xlsx' } | null
      chooseNativeFile: (kind: 'docx' | 'xlsx') => Promise<void>
      resetState: () => void
    }

    const excelPick = state.chooseNativeFile('xlsx')
    await flushPromises()

    expect(state.excelInspectionRunning).toBe(true)
    const wordButton = wrapper.findAll('button').find((btn) => btn.text().includes('选择 Word 文件'))!
    const excelButton = wrapper.findAll('button').find((btn) => btn.text().includes('正在检查'))!
    expect(wordButton.attributes('disabled')).toBeDefined()
    expect(excelButton.attributes('disabled')).toBeDefined()

    // Excel 预检挂起期间直接调用 chooseNativeFile('docx') 也会被拦截
    await state.chooseNativeFile('docx')
    expect(mocks.pickDocxFile).not.toHaveBeenCalled()

    // 若中途重置状态使代际递增，过时的 Excel 预检结果返回不得覆盖页面状态
    state.resetState()
    resolveExcelInspect({
      sheetNames: ['Sheet1'],
      defaultSheetName: 'Sheet1',
      sourceFileName: 'slow.xlsx',
      sourceFileSize: 1024,
    })
    await excelPick
    await flushPromises()
    expect(state.selectedFile).toBeNull()

    // 文件选择互斥锁：选择框挂起期间禁用两个按钮并拦截并发重入 (P2-3)
    let resolveFirstPick!: (path: string) => void
    let resolveSecondPick!: (path: string) => void
    mocks.pickDocxFile
      .mockImplementationOnce(() => new Promise((resolve) => { resolveFirstPick = resolve }))
      .mockImplementationOnce(() => new Promise((resolve) => { resolveSecondPick = resolve }))

    const first = state.chooseNativeFile('docx')
    await nextTick()
    expect((state as unknown as { pickingFile: boolean }).pickingFile).toBe(true)
    const buttonsWhilePicking = wrapper.findAll('button.file-button')
    expect(buttonsWhilePicking).toHaveLength(2)
    expect(buttonsWhilePicking.every((btn) => btn.attributes('disabled') !== undefined)).toBe(true)

    // 互斥锁拦截并发的第二次选择（无论 Word 或 Excel）
    await state.chooseNativeFile('docx')
    await state.chooseNativeFile('xlsx')
    expect(mocks.pickDocxFile).toHaveBeenCalledTimes(1)
    expect(mocks.pickXlsxFile).toHaveBeenCalledTimes(1)

    // 中途重置使代际递增后重新发起选择：旧选择晚返回时不得覆盖最新选择
    state.resetState()
    const second = state.chooseNativeFile('docx')
    resolveSecondPick('C:\\newer.docx')
    await second
    expect(state.selectedFile?.name).toBe('newer.docx')
    expect((state as unknown as { pickingFile: boolean }).pickingFile).toBe(false)

    resolveFirstPick('C:\\older.docx')
    await first
    expect(state.selectedFile?.name).toBe('newer.docx')
  } finally {
    wrapper.unmount()
  }
})

it('blocks route leave during downloadExcelTemplate and suppresses dialogs/errors after unmount (P2-3)', async () => {
  // 1. 选路径挂起期间阻断路由离开，卸载后返回不创建模板也不弹提示
  let resolvePick!: (path: string | null) => void
  mocks.pickXlsxSavePath.mockImplementationOnce(() => new Promise((resolve) => { resolvePick = resolve }))
  const firstWrapper = shallowMount(WordImportView)
  await flushPromises()
  const firstState = firstWrapper.vm as unknown as {
    templateCreating: boolean
    downloadExcelTemplate: () => Promise<void>
  }

  const pickTask = firstState.downloadExcelTemplate()
  await flushPromises()
  expect(firstState.templateCreating).toBe(true)
  expect(await mocks.leave!()).toBe(false)
  expect(ElMessage.info).toHaveBeenCalledWith(expect.stringContaining('Excel 导入模板'))

  firstWrapper.unmount()
  resolvePick('C:\\template.xlsx')
  await pickTask
  await flushPromises()
  expect(mocks.createExcelImportTemplate).not.toHaveBeenCalled()
  expect(mocks.confirm).not.toHaveBeenCalled()

  // 2. 创建模板挂起期间卸载后返回或抛错，均不弹确认框、不打开目录、不弹错误提示
  let resolveCreate!: (value: { outputFilename: string; outputPath: string }) => void
  mocks.pickXlsxSavePath.mockResolvedValueOnce('C:\\template2.xlsx')
  mocks.createExcelImportTemplate.mockImplementationOnce(() => new Promise((resolve) => { resolveCreate = resolve }))
  const secondWrapper = shallowMount(WordImportView)
  await flushPromises()
  const secondState = secondWrapper.vm as unknown as { downloadExcelTemplate: () => Promise<void> }

  const createTask = secondState.downloadExcelTemplate()
  await flushPromises()
  secondWrapper.unmount()
  resolveCreate({ outputFilename: 'template2.xlsx', outputPath: 'C:\\template2.xlsx' })
  await createTask
  await flushPromises()
  expect(mocks.confirm).not.toHaveBeenCalled()
  expect(mocks.revealExportedFile).not.toHaveBeenCalled()

  let rejectCreate!: (reason?: unknown) => void
  mocks.pickXlsxSavePath.mockResolvedValueOnce('C:\\template3.xlsx')
  mocks.createExcelImportTemplate.mockImplementationOnce(() => new Promise((_, reject) => { rejectCreate = reject }))
  const thirdWrapper = shallowMount(WordImportView)
  await flushPromises()
  const thirdState = thirdWrapper.vm as unknown as { downloadExcelTemplate: () => Promise<void> }

  const failTask = thirdState.downloadExcelTemplate()
  await flushPromises()
  thirdWrapper.unmount()
  rejectCreate(new Error('write denied'))
  await failTask
  await flushPromises()
  expect(ElMessage.error).not.toHaveBeenCalled()
})

it('marks duplicateNeedsCheck when explanation is edited in review view (R-10)', async () => {
  const { wrapper, state } = await review()
  try {
    const item = state.items[0] as unknown as {
      explanation: RichContent
      duplicateNeedsCheck: boolean
    }
    expect(item.duplicateNeedsCheck).toBe(false)

    // shallowMount 下解析是页面中最后一个 RichTextEditor 占位组件（题干、答案、解析）
    const editors = wrapper.findAllComponents({ name: 'RichTextEditor' })
    const explanationEditor = editors[editors.length - 1]
    expect(explanationEditor?.exists()).toBe(true)

    const updatedExplanation = plainTextRichContent('补充完整推导过程')
    explanationEditor!.vm.$emit('update:modelValue', updatedExplanation)
    await nextTick()

    expect(item.explanation.plainText).toBe('补充完整推导过程')
    expect(item.duplicateNeedsCheck).toBe(true)
  } finally {
    wrapper.unmount()
  }
})

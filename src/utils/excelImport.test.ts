import { describe, expect, it } from 'vitest'
import { fallbackQuestionTypes } from './questionTypes'
import { normalizeExcelImportRow, savedExcelTagSources } from './excelImport'
import type { ExcelImportRow, Subject, Tag } from '../types/domain'

const subjects: Subject[] = [{
  id: 'subject-1',
  name: '网设',
  sortOrder: 1,
  questionCount: 0,
  chapters: [{ id: 'chapter-1', subjectId: 'subject-1', name: '第一章', sortOrder: 1, questionCount: 0 }],
}]
const tags: Tag[] = [{ id: 'tag-1', name: '重点', questionCount: 0, createdAt: 0, updatedAt: 0 }]

const row = (overrides: Partial<ExcelImportRow> = {}): ExcelImportRow => ({
  rowNumber: 2,
  questionType: '多选',
  subjectName: '网设',
  chapterName: '第一章',
  stem: '以下哪些是网络设备？',
  options: ['交换机', '路由器', '显示器'],
  answer: ' A, B ',
  explanation: '',
  tagNames: ['重点', '新标签'],
  ...overrides,
})

describe('normalizeExcelImportRow', () => {
  it.each(['一、', '、重点', '一、、基础'])('retains a complete catalog name containing empty delimiter segments, %s', name => {
    const catalog = ['一','重点','基础',name].map((n, i) => ({...tags[0]!, name:n, id:'t'+i}))
    const normalize = (source: Partial<ExcelImportRow>) => normalizeExcelImportRow(row(source), fallbackQuestionTypes, subjects, catalog, {subjectId:'',chapterId:''})
    expect(normalize({tagNames:[], legacyTagText:name})).toMatchObject({tagIds:['t3'],legacyTagText:name})
    expect(normalize({tagNames:[name]}).tagIds).toEqual(['t3'])
  })
  it.each(['New York', 'NEW YORK', 'DNA', 'ℂ', 'ℝ'])('retains the literal answer %s, including across an empty option column', answer => {
    const result = normalizeExcelImportRow(row({questionType:'单选', options:['Berlin','',answer,'Paris'], answer}), fallbackQuestionTypes, subjects, [], {subjectId:'',chapterId:''})
    expect(result.options).toEqual(['Berlin',answer,'Paris'])
    expect(result.answer).toBe(answer)
  })
  it('keeps repeated or missing keys visible for validation', () => {
    const compact = normalizeExcelImportRow(row({answer:'AD'}), fallbackQuestionTypes, subjects, [], {subjectId:'',chapterId:''})
    expect(compact.answer).toBe('A、D')
    for (const answer of ['A、A','A、BD']) {
      const result = normalizeExcelImportRow(row({options:['甲','','丙'],answer}),fallbackQuestionTypes,subjects,[],{subjectId:'',chapterId:''})
      expect(result.options).toEqual(['甲','','丙'])
      expect(result.answer).toBe(answer === 'A、BD' ? 'A、B、D' : answer)
    }
  })
  it.each([
    ['单选', 'Ｃ', 'B', ['丙']],
    ['多选', 'A、C，D', 'A、B、C', ['甲', '丙', '丁']],
  ] as const)('preserves the correct option content across empty columns for %s', (questionType, answer, labels, expected) => {
    const result = normalizeExcelImportRow(row({ questionType, options: ['甲', '', '丙', '丁'], answer }),
      fallbackQuestionTypes, subjects, [], { subjectId: '', chapterId: '' })
    expect(result.options).toEqual(['甲', '丙', '丁'])
    expect(result.answer).toBe(labels)
    expect(result.answer.split('、').map((label) => result.options[label.charCodeAt(0) - 65])).toEqual(expected)
  })

  it.each(['B', 'A、B', 'C，因为丙符合题意'])('keeps the original positions for manual review of %s', (answer) => {
    const options = ['甲', '', '丙', '丁']
    const result = normalizeExcelImportRow(row({ options, answer }), fallbackQuestionTypes, subjects, [], { subjectId: '', chapterId: '' })
    expect(result.options).toEqual(options)
    expect(result.answer).toBe(answer)
  })

  it('maps built-in aliases, taxonomy, labels and choice answers', () => {
    const result = normalizeExcelImportRow(
      row(),
      fallbackQuestionTypes,
      subjects,
      tags,
      { subjectId: 'subject-1', chapterId: 'chapter-1' },
    )
    expect(result).toMatchObject({
      type: 'multiple_choice',
      subjectId: 'subject-1',
      chapterId: 'chapter-1',
      answer: 'A、B',
      tagIds: ['tag-1'],
      unknownTagNames: ['新标签'],
    })
  })

  it.each([['AB CD','A、B、C、D'], ['ＡＢ　ＣＤ','A、B、C、D'], ['New York','New York']])(
    'reads a grouped key or word answer %s without changing its meaning', (answer, result) => {
      const parsed = normalizeExcelImportRow(row({questionType:'多选题',options:['甲','乙','丙','丁'],answer}),
        fallbackQuestionTypes,subjects,[],{subjectId:'',chapterId:''})
      expect(parsed.answer).toBe(result)
    })

  it('uses route classification defaults when cells are blank', () => {
    const result = normalizeExcelImportRow(
      row({ subjectName: '', chapterName: '', tagNames: [] }),
      fallbackQuestionTypes,
      subjects,
      tags,
      { subjectId: 'subject-1', chapterId: 'chapter-1' },
    )
    expect(result.subjectId).toBe('subject-1')
    expect(result.chapterId).toBe('chapter-1')
  })

  it('normalizes common judgment answers and default options', () => {
    const result = normalizeExcelImportRow(
      row({ questionType: '判断', options: [], answer: '√', tagNames: [] }),
      fallbackQuestionTypes,
      subjects,
      tags,
      { subjectId: 'subject-1', chapterId: 'chapter-1' },
    )
    expect(result.type).toBe('true_false')
    expect(result.options).toEqual(['正确', '错误'])
    expect(result.answer).toBe('正确')
  })

  it('keeps an unknown type for the existing mapping dialog', () => {
    const result = normalizeExcelImportRow(
      row({ questionType: '案例研判题', options: [], answer: '参考答案', tagNames: [] }),
      fallbackQuestionTypes,
      subjects,
      tags,
      { subjectId: 'subject-1', chapterId: 'chapter-1' },
    )
    expect(result.detectedUnknownTypeName).toBe('案例研判题')
    expect(result.suggestedBehavior).toBe('open_response')
  })
})

it('recovers v12 tag column choices from the complete existing name or explicitly offers both interpretations',()=>{
  const text='标签　语文，写作\n标签（JSON）　["新标签"]'
  const tags=[{id:'whole',name:'语文,写作',sortOrder:0,questionCount:0,createdAt:1,updatedAt:1}]
  expect(savedExcelTagSources(text,tags)?.[0]?.names).toEqual(['语文，写作'])
  expect(savedExcelTagSources(text)?.map(s=>s.names)).toEqual([['语文','写作'],['语文，写作'],['新标签']])
})

it('uses current type definitions to reconcile aliases and keeps unrelated field conflicts', () => {
  const definitions=fallbackQuestionTypes.map(t=>t.code==='single_choice' ? {...t,aliases:[...t.aliases,'校内单选']} : t)
  const normalize=(names:string[])=>normalizeExcelImportRow(row({questionType:'',typeColumnConflict:{names,note:'题型来源冲突'},fieldColumnReview:'题干来源冲突'}),definitions,subjects,tags,{subjectId:'',chapterId:''})
  expect(normalize(['校内单选','单项选择题'])).toMatchObject({type:'single_choice',fieldColumnReview:'题干来源冲突',detectedUnknownTypeName:null})
  expect(normalize(['校内单选','多选']).fieldColumnReview).toContain('题型来源冲突')
  expect(normalize(['未知甲','未知乙']).fieldColumnReview).toContain('题型来源冲突')
})

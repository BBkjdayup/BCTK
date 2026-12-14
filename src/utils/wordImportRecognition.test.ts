import { describe, expect, it } from 'vitest'
import type { DocxAnalysis, DocxFormulaOccurrence, DocxImageOccurrence, QuestionType, QuestionTypeDefinition } from '../types/domain'
import { fallbackQuestionTypes } from './questionTypes'
import { buildWordImportRichContent } from './wordImportRichContent'
import { buildWordAnalysisLines } from './wordImportAnalysis'
import {
  recognizeWordQuestions,
  type WordAnalysisLine,
  type WordAnalysisTable,
} from './wordImportRecognition'

function lineBuilder() {
  const lines: WordAnalysisLine[] = []
  let paragraphIndex = 0
  return {
    add(text: string, images: DocxImageOccurrence[] = []) {
      lines.push({ paragraphIndex, text, images })
      paragraphIndex += 1
    },
    lines,
  }
}

function typeCount(questions: ReturnType<typeof recognizeWordQuestions>, type: QuestionType) {
  return questions.filter((question) => question.type === type).length
}

function imageOccurrence(
  id: string,
  paragraphIndex: number,
  textCharOffset: number,
): DocxImageOccurrence {
  return {
    nodeId: `node-${id}`,
    resourceId: `resource-${id}`,
    paragraphIndex,
    textCharOffset,
    originalFilename: `${id}.png`,
    mimeType: 'image/png',
    byteSize: 10,
    widthPx: 100,
    heightPx: 80,
  }
}

function firstPaperLines() {
  const builder = lineBuilder()
  builder.add('《网络设备安装与调试》期末考试备选题库')
  builder.add('一、单项选择题（备选100题）')
  builder.add('说明：每题只有一个正确答案。')
  for (let number = 1; number <= 100; number += 1) {
    builder.add(`${number}. 选择题 ${number}？ A. 甲 B. 乙 C. 丙 D. 丁`)
  }
  builder.add('二、简答题（备选24题）')
  for (let number = 1; number <= 24; number += 1) {
    builder.add(`${number}. 简答题 ${number}？`)
  }
  builder.add('三、综合应用题（备选8题）')
  for (let number = 1; number <= 8; number += 1) {
    builder.add(`${number}. 网络故障案例 ${number}`)
    builder.add(`情境：这是第 ${number} 个网络情境。`)
    builder.add('（1）分析故障原因。')
    builder.add('(2) 提出解决方案。')
  }

  builder.add('参考答案与评分要点')
  builder.add('一、单项选择题答案')
  for (let number = 1; number <= 100; number += 1) builder.add(`${number}.A`)
  builder.add('二、简答题参考要点')
  for (let number = 1; number <= 24; number += 1) {
    builder.add(`${number}. 简答题 ${number}？`)
    builder.add(`参考要点：简答题 ${number} 的答案。`)
  }
  builder.add('三、综合应用题参考要点')
  for (let number = 1; number <= 8; number += 1) {
    builder.add(`${number}. 网络故障案例 ${number}`)
    builder.add(`参考要点：案例 ${number} 的评分要点。`)
  }
  return builder.lines
}

it.each([
  ['1. ℂ', 'ℂ'], ['１．Ｃ', 'Ｃ'], ['1. Berlin', 'Berlin'], ['1. AB', 'AB'],
])('preserves a complete end-of-paper choice answer from %s', (key, expected) => {
  const builder = lineBuilder()
  for (const line of ['一、选择题', '1. 选择对应的符号或名称', 'A. ℂ', 'B. Berlin', 'C. ℕ', 'D. AB', '参考答案', key]) builder.add(line)
  const questions = recognizeWordQuestions(builder.lines)
  expect(questions).toHaveLength(1)
  expect(questions[0]!.answerLines.map(line => line.text)).toEqual([expected])
  expect(questions[0]!.type).toBe('single_choice')
})

it('preserves mixed literal and letter answers on the same numbered answer line', () => {
  const builder = lineBuilder()
  for (const line of ['一、选择题', '1. 选出复数集 A. ℂ B. ℝ', '2. 选出两项 A. 红 B. 蓝 C. 绿', '参考答案', '１．ℂ  2. Ａ／Ｃ']) builder.add(line)
  const questions = recognizeWordQuestions(builder.lines)
  expect(questions.map(q => q.answerLines[0]?.text)).toEqual(['ℂ', 'Ａ／Ｃ'])
  expect(questions.map(q => q.type)).toEqual(['single_choice', 'multiple_choice'])
})

it.each([
  ['1. Version 2. Final', ['Version 2. Final', '']],
  ['1. Version 2. Final 2. B', ['Version 2. Final', 'B']],
  ['1. AB CD；2. A', ['AB CD', 'A']],
  ['1. ℂ；2. A', ['ℂ', 'A']],
  ['1. A（2分）  2. B（2分）', ['A', 'B']],
  ['1. C(2分)  2. B', ['C(2分)', 'B']],
] as const)('binds printed answer text and score notes to known questions in %s', (key, answers) => {
  const lines = lineBuilder()
  for (const line of ['一、单项选择题', '1. 选择完整名称', 'A. Version 2. Final', 'B. Version', 'C. AB CD',
    'D. ABCD', 'E. ℂ', 'F. C(2分)', '2. 选择符号 A. ℕ B. ℝ', '参考答案', key]) lines.add(line)
  const questions = recognizeWordQuestions(lines.lines)
  expect(questions.map(q => q.answerLines.map(l => l.text).join(''))).toEqual(answers)
  expect(questions.map(q => q.type)).toEqual(['single_choice', 'single_choice'])
})

it('assigns unheaded choice keys before a later short-answer section restarts numbering', () => {
  const lines = lineBuilder()
  for (const line of ['一、单项选择题', '1. 选择复数集 A. ℂ B. ℝ', '2. 选择自然数集 A. ℝ B. ℕ',
    '二、简答题', '1. 说明选择原因。', '参考答案', '1. A 2. B', '二、简答题', '1. 集合的定义。']) lines.add(line)
  const questions = recognizeWordQuestions(lines.lines)
  expect(questions.map(q => q.answerLines.map(l => l.text))).toEqual([['A'], ['B'], ['集合的定义。']])
})

it.each([true, false])('uses the explicit answer heading to disambiguate two fully overlapping number ranges, titled=%s', titled => {
  const lines = lineBuilder()
  for (const text of ['一、单项选择题', '1. 选数 A. 甲 B. 乙', '2. 选字 A. 丙 B. 丁',
    '二、简答题', '1. 说明来源。', '2. 说明用途。', '参考答案', '1. A 2. B']) lines.add(text)
  if (titled) for (const text of ['二、简答题', '1. 来源说明。', '2. 用途说明。']) lines.add(text)
  const answers = recognizeWordQuestions(lines.lines).map(q => q.answerLines.map(l => l.text))
  expect(answers).toEqual(titled ? [['A'], ['B'], ['来源说明。'], ['用途说明。']] : [[], [], [], []])
})

function secondPaperLines() {
  const builder = lineBuilder()
  builder.add('一、选择题：本题共50个小题，每小题2分。')
  for (let number = 1; number <= 50; number += 1) {
    builder.add(`${number}. 设备安装选择题 ${number}？`)
    builder.add('A. 甲')
    builder.add('B. 乙')
    builder.add('C. 丙')
    builder.add('D. 丁')
  }
  builder.add('二、简答题：本题共12个小题，共60分。')
  for (let number = 1; number <= 12; number += 1) builder.add(`${number}. 简述知识点 ${number}。`)
  builder.add('三、案例分析题（本题共4个小题，共40分）')
  for (let number = 1; number <= 4; number += 1) {
    builder.add(`${number}. 案例分析 ${number}`)
    builder.add('情境：交换机出现异常。')
    builder.add('（1）定位问题。')
    builder.add('（2）说明处理方法。')
  }
  return builder.lines
}

function thirdPaperLines() {
  const builder = lineBuilder()
  builder.add('一、选择题：本题共25个小题，每小题2分。')
  for (let number = 1; number <= 25; number += 1) {
    builder.add(`${number}. 网络技术选择题 ${number}？`)
    builder.add('A. 甲                 B. 乙')
    builder.add('C. 丙                 D. 丁')
  }
  builder.add('二、简答题：本题共4个小题，共20分。')
  for (let number = 1; number <= 4; number += 1) builder.add(`${number}. 简答题 ${number}。`)
  builder.add('三、案例分析题（本题共2个小题，共15分）')
  for (let number = 1; number <= 2; number += 1) {
    builder.add(`${number}. 案例 ${number}`)
    builder.add('（1）写出处理步骤。')
    builder.add('(2) 解释处理依据。')
  }
  builder.add('四、综合应用题（本题共2个小题，共15分）')
  builder.add('主机A的IP地址为210.35.7.92，子网掩码为255.255.255.224。')
  builder.add('主机A的网络地址是多少？')
  builder.add('若主机B想与主机A通信，主机B的IP地址范围是多少？')
  builder.add('2. 二进制IP地址转换与子网划分。')
  builder.add('(1) 请把二进制地址转换成十进制。')
  builder.add('（2）请判断该IP地址的类别。')
  return builder.lines
}

describe('Word question boundaries around option letters', () => {
  it('preserves Latin option contents and answer positions after ideographic commas', () => {
    const builder = lineBuilder()
    for (const text of ['一、单项选择题', '1. 请选择正确项', 'A、DNA', 'B、Apple', 'C、B 型血', 'D、RNA', '答案：A']) builder.add(text)
    const [question] = recognizeWordQuestions(builder.lines)
    expect(question?.options.map((option) => option.map((line) => line.text).join(''))).toEqual(['DNA', 'Apple', 'B 型血', 'RNA'])
    expect(question?.stemLines.map((line) => line.text)).toEqual(['请选择正确项'])
    expect(question?.answerLines.map((line) => line.text)).toEqual(['A'])
  })

  it('keeps A/B/C references in a choice stem before the real options', () => {
    const builder = lineBuilder()
    builder.add('一、选择题（共1题）')
    builder.add('1. 比较 A、B、C 三点温度，哪项正确？')
    builder.add('A、甲')
    builder.add('B、乙')
    builder.add('C、丙')
    builder.add('D、丁')
    builder.add('【答案】A')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.stemLines.map((line) => line.text).join('')).toContain('A、B、C 三点温度')
    expect(question?.options.map((option) => option.map((line) => line.text).join(''))).toEqual(['甲', '乙', '丙', '丁'])
  })

  it('keeps A/B references and unit symbols in a fill-in stem', () => {
    const builder = lineBuilder()
    builder.add('1. A、B两点的温度差为_____°C)，把配重移到（a/b）端。')
    builder.add('【答案】B')
    builder.add('【详解】按题图读数。')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.type).toBe('fill_blank')
    expect(question?.options).toEqual([])
    expect(question?.stemLines.map((line) => line.text).join('')).toContain('A、B两点')
    expect(question?.stemLines.map((line) => line.text).join('')).toContain('（a/b）端')
  })

  it.each([
    ['1. 选择填入 ____ 和 ____ 的正确组合。',['【答案】B','A. 甲与乙','B. 丙与丁'],'single_choice'],
    ['1. 哪一个标识符有效？',['A. alpha__x','B. beta__y','【答案】B'],'single_choice'],
    ['1. 哪个字表示水？',['【答案】水','A. 火','B. 水'],'single_choice'],
    ['1. 选出两个奇数。',['【答案】A/C','A. 一','B. 二','C. 三'],'multiple_choice'],
  ] as const)('preserves printed choices and the early key in %s', (prompt, lines, type) => {
    const builder = lineBuilder()
    if (type === 'multiple_choice') builder.add('一、多选题')
    builder.add(prompt)
    for (const line of lines) builder.add(line)
    const [question] = recognizeWordQuestions(builder.lines)
    expect(question?.type).toBe(type)
    expect(question?.options.length).toBe(type === 'multiple_choice' ? 3 : 2)
  })

  it('keeps inline choices and later numbered subquestions in a multi-blank stem', () => {
    const builder = lineBuilder()
    builder.add('1. 第一空_____，第二空_____。 A．甲 B．乙 C．丙')
    builder.add('（3）请说明理由。')
    builder.add('【答案】甲；乙')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.type).toBe('fill_blank')
    expect(question?.options).toEqual([])
    expect(question?.stemLines.map((line) => line.text).join('\n')).toContain('A．甲 B．乙 C．丙')
    expect(question?.stemLines.map((line) => line.text).join('\n')).toContain('（3）请说明理由。')
  })

  it('returns to the stem when a choice question continues with another subquestion', () => {
    const builder = lineBuilder()
    builder.add('一、选择题（共1题）')
    builder.add('1. 请选择正确项。')
    builder.add('A. 甲')
    builder.add('B. 乙')
    builder.add('（2）补充说明。')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.options.map((option) => option.map((line) => line.text).join(''))).toEqual(['甲', '乙'])
    expect(question?.stemLines.map((line) => line.text).join('\n')).toContain('（2）补充说明。')
  })
})

describe('Word question recognition compatibility', () => {
  it('round-trips the exported 33-question bank without treating answers or explanations as questions', () => {
    const builder = lineBuilder()
    builder.add('一、网设 / 1 / 单选题：本题共26个小题，每小题      分。共      分。')
    for (let number = 1; number <= 26; number += 1) {
      builder.add(`${number}. 选择题 ${number}？`)
      builder.add('A. 甲')
      builder.add('B. 乙')
      builder.add('C. 丙')
      builder.add('D. 丁')
    }
    builder.add('二、网设 / 1 / 简答题：本题共4个小题，每小题      分。共      分。')
    for (let number = 27; number <= 30; number += 1) builder.add(`${number}. 简答题 ${number}？`)
    builder.add('三、网设 / 1 / 综合应用题：本题共1个小题，每小题      分。共      分。')
    builder.add('31. 综合应用题 31？')
    builder.add('四、网设 / 1 / 案例分析题：本题共2个小题，每小题      分。共      分。')
    builder.add('32. 案例分析题 32？')
    builder.add('33. 案例分析题 33？')
    builder.add('参考答案')
    for (let number = 1; number <= 33; number += 1) builder.add(`${number}. 答案 ${number}`)
    builder.add('题目解析')
    for (let number = 1; number <= 33; number += 1) builder.add(`${number}. 解析内容 ${number}`)

    const questions = recognizeWordQuestions(builder.lines)

    expect(questions).toHaveLength(33)
    expect(typeCount(questions, 'single_choice')).toBe(26)
    expect(typeCount(questions, 'short_answer')).toBe(7)
    expect(questions.every((question) => question.answerLines.length > 0)).toBe(true)
    expect(questions.every((question) => question.explanationLines.length > 0)).toBe(true)
    expect(questions[26]?.answerLines[0]?.text).toBe('答案 27')
    expect(questions[32]?.explanationLines[0]?.text).toBe('解析内容 33')
  })

  it('recognizes the 100 + 24 + 8 question bank and fills all local-section answers', () => {
    const questions = recognizeWordQuestions(firstPaperLines())

    expect(questions).toHaveLength(132)
    expect(typeCount(questions, 'single_choice')).toBe(100)
    expect(typeCount(questions, 'short_answer')).toBe(32)
    expect(questions.filter((question) => question.type === 'single_choice' && question.answerLines.length)).toHaveLength(100)
    expect(questions.filter((question) => question.type === 'short_answer' && question.answerLines.length)).toHaveLength(32)
    expect(questions.find((question) => question.section === 'short_answer' && question.sourceNumber === 1)
      ?.answerLines[0]?.text).toBe('简答题 1 的答案。')
    expect(questions.find((question) => question.section === 'application' && question.sourceNumber === 1)
      ?.answerLines[0]?.text).toBe('案例 1 的评分要点。')
  })

  it('recognizes all 50 + 12 + 4 questions even when the paper has no answers', () => {
    const questions = recognizeWordQuestions(secondPaperLines())

    expect(questions).toHaveLength(66)
    expect(typeCount(questions, 'single_choice')).toBe(50)
    expect(typeCount(questions, 'short_answer')).toBe(16)
    expect(questions.every((question) => question.answerLines.length === 0)).toBe(true)
  })

  it('recognizes 25 + 4 + 2 + 2 and infers the first auto-numbered application question', () => {
    const questions = recognizeWordQuestions(thirdPaperLines())

    expect(questions).toHaveLength(33)
    expect(typeCount(questions, 'single_choice')).toBe(25)
    expect(typeCount(questions, 'short_answer')).toBe(8)
    const applications = questions.filter((question) => question.section === 'application')
    expect(applications.map((question) => question.sourceNumber)).toEqual([1, 2])
    expect(applications[0]?.stemLines.map((line) => line.text).join('\n')).toContain('主机A的IP地址')
    expect(applications[1]?.stemLines.map((line) => line.text)).toContain('(1) 请把二进制地址转换成十进制。')
    expect(applications[1]?.stemLines.map((line) => line.text)).toContain('（2）请判断该IP地址的类别。')
    expect(questions[0]?.options.map((option) => option[0]?.text)).toEqual(['甲', '乙', '丙', '丁'])
  })

  it('keeps a picture in the stem and creates four reviewable option placeholders', () => {
    const builder = lineBuilder()
    const image: DocxImageOccurrence = {
      nodeId: 'node-1',
      resourceId: 'resource-1',
      paragraphIndex: 2,
      textCharOffset: 0,
      originalFilename: 'options.png',
      mimeType: 'image/png',
      byteSize: 10,
      widthPx: 100,
      heightPx: 80,
    }
    builder.add('一、选择题（共1题）')
    builder.add('第1题 下图中正确的网络拓扑是？')
    builder.add('', [image])

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.stemLines.some((line) => line.images[0]?.resourceId === 'resource-1')).toBe(true)
    expect(question?.options.map((option) => option[0]?.text)).toEqual([
      '见题干图片中的 A 项',
      '见题干图片中的 B 项',
      '见题干图片中的 C 项',
      '见题干图片中的 D 项',
    ])
  })

  it('assigns the four independently embedded graph images to A, B, C and D', () => {
    const builder = lineBuilder()
    builder.add('一、选择题（共20题）')
    builder.add('9. 函数图像是（    ）')
    builder.add('A．B．', [
      imageOccurrence('a', 2, 2),
      imageOccurrence('b', 2, 4),
    ])
    builder.add('C．D．', [
      imageOccurrence('c', 3, 2),
      imageOccurrence('d', 3, 4),
    ])

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.stemLines.flatMap((line) => line.images)).toHaveLength(0)
    expect(
      question?.options.map((option) => (
        option.flatMap((line) => line.images).map((image) => image.resourceId)
      )),
    ).toEqual([
      ['resource-a'],
      ['resource-b'],
      ['resource-c'],
      ['resource-d'],
    ])
  })

  it('separates the real math exam fill-blank and solution section headings', () => {
    const builder = lineBuilder()
    builder.add('一、选择题(本大题共20小题)')
    builder.add('20. 已知圆，选择正确答案。')
    builder.add('A．甲 B．乙 C．丙 D．丁')
    builder.add('二、填空题（共5个小题，每小题4分，共20分）')
    builder.add('21. 第一空是_________．')
    builder.add('25. 第五空是_________．')
    builder.add('三、解答题（5个小题，共40分）')
    builder.add('26. 已知三角形ABC，求直线方程。')
    builder.add('30. 已知两点，求中垂线方程。')

    const questions = recognizeWordQuestions(builder.lines)

    expect(questions.map((question) => [question.sourceNumber, question.type])).toEqual([
      [20, 'single_choice'],
      [21, 'fill_blank'],
      [25, 'fill_blank'],
      [26, 'short_answer'],
      [30, 'short_answer'],
    ])
    expect(questions[0]?.options[3]?.map((line) => line.text).join('')).toBe('丁')
    expect(questions[2]?.stemLines.map((line) => line.text).join('')).not.toContain('解答题')
  })

  it('keeps the question 28 two-row six-column Word table inside the stem', () => {
    const table: WordAnalysisTable = {
      rows: [
        Array.from({ length: 6 }, (_, index) => ({
          lines: [{
            paragraphIndex: 68 + index,
            text: index === 0 ? 'x' : '',
            images: [],
          }],
        })),
        Array.from({ length: 6 }, (_, index) => ({
          lines: [{
            paragraphIndex: 74 + index,
            text: index === 0 ? 'y' : '',
            images: [],
          }],
        })),
      ],
    }
    const lines: WordAnalysisLine[] = [
      { paragraphIndex: 56, text: '三、解答题（5个小题，共40分）', images: [] },
      { paragraphIndex: 66, text: '28. 已知函数，完成下列问题。', images: [] },
      { paragraphIndex: 67, text: '（1）利用五点法作图。', images: [] },
      { paragraphIndex: 68, text: '', images: [], tables: [table] },
      { paragraphIndex: 80, text: '（2）求函数的值域。', images: [] },
    ]

    const [question] = recognizeWordQuestions(lines)

    expect(question?.sourceNumber).toBe(28)
    expect(question?.type).toBe('short_answer')
    expect(question?.stemLines.flatMap((line) => line.tables ?? [])).toEqual([table])
    expect(question?.stemLines.map((line) => line.text)).toEqual([
      '已知函数，完成下列问题。',
      '（1）利用五点法作图。',
      '',
      '（2）求函数的值域。',
    ])
  })

  it('retains compatibility without section headings and never promotes parenthesized subquestions', () => {
    const builder = lineBuilder()
    builder.add('第1题 以下说法正确的是？ A. 甲 B. 乙 C. 丙 D. 丁')
    builder.add('2．案例分析：阅读材料并回答问题。')
    builder.add('（1）分析原因。')
    builder.add('(2) 给出方案。')

    const questions = recognizeWordQuestions(builder.lines)

    expect(questions).toHaveLength(2)
    expect(questions.map((question) => question.type)).toEqual(['single_choice', 'short_answer'])
    expect(questions[1]?.stemLines.map((line) => line.text)).toContain('（1）分析原因。')
    expect(questions[1]?.stemLines.map((line) => line.text)).toContain('(2) 给出方案。')
  })

  it('recognizes the built-in judgment type', () => {
    const builder = lineBuilder()
    builder.add('一、判断题（共2小题）')
    builder.add('1. TCP 是面向连接的协议。（ ）')
    builder.add('2. UDP 保证可靠交付。（ ）')

    const recognized = recognizeWordQuestions(builder.lines, fallbackQuestionTypes)
    expect(recognized).toHaveLength(2)
    expect(recognized.every((question) => question.type === 'true_false')).toBe(true)
    expect(recognized.every((question) => question.unknownTypeName == null)).toBe(true)
    expect(recognized.every((question) => question.unknownTypeName === null)).toBe(true)
  })

  it('uses the final type segment in an exported classification heading and restores blank explanations', () => {
    const builder = lineBuilder()
    builder.add('一、网设 / 第一章 / 单选题：本题共2个小题')
    builder.add('1. 第一题？')
    builder.add('A. 甲')
    builder.add('B. 乙')
    builder.add('2. 第二题？')
    builder.add('A. 丙')
    builder.add('B. 丁')
    builder.add('参考答案')
    builder.add('1. A')
    builder.add('2. B')
    builder.add('题目解析')
    builder.add('1. （未填写）')
    builder.add('2. 真实解析')

    // A previous parser could accidentally create this composite custom type.
    // Its presence must not override the actual trailing "单选题" segment.
    const accidentalCompositeType: QuestionTypeDefinition = {
      code: 'custom_abcdefabcdefabcdefabcdefabcdefab',
      name: '网设 / 第一章 / 单选题',
      behavior: 'open_response',
      aliases: [],
      defaultOptions: [],
      isBuiltin: false,
      isEnabled: true,
      sortOrder: 70,
      questionCount: 0,
      paperItemCount: 0,
      createdAt: 1,
      updatedAt: 1,
    }
    const questions = recognizeWordQuestions(
      builder.lines,
      [...fallbackQuestionTypes, accidentalCompositeType],
    )

    expect(questions).toHaveLength(2)
    expect(questions.map((question) => question.type)).toEqual(['single_choice', 'single_choice'])
    expect(questions.map((question) => question.options.length)).toEqual([2, 2])
    expect(questions[0]?.stemLines.map((line) => line.text).join('\n')).not.toContain('A. 甲')
    expect(questions[0]?.explanationLines.map(line => line.text)).toEqual(['（未填写）'])
    expect(questions[0]?.answerReviewRequired).toBe(true)
    expect(questions[1]?.explanationLines.map((line) => line.text)).toEqual(['真实解析'])
  })

  it('keeps per-question answers and explanations after the last option out of that option', () => {
    const builder = lineBuilder()
    builder.add('一、单项选择题(共60题).')
    builder.add('1.从投资者(业主)角度分析，工程造价是指建设一项工程预期或实际开支的()')
    builder.add('A.全部建筑安装工程费用')
    builder.add('B.建设工程总费用。')
    builder.add('C.全部固定资产投资费用。')
    builder.add('D.建设工程动态投资费用。')
    builder.add('答案:C工程总费用。考点来源:第一章第一节工程造价的基本内容。')
    builder.add('解析:从投资者(业主)角度分析，工程造价是指建设一项工程预期或实际开支的全部固定资产投资费用。')
    builder.add('从市场交易角度分析，工程造价是指在工程发承包交易活动中形成的建筑安装工程费用。')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.options).toHaveLength(4)
    expect(question?.options[3]?.map((line) => line.text)).toEqual(['建设工程动态投资费用。'])
    expect(question?.answerLines.map((line) => line.text)).toEqual([
      'C工程总费用。考点来源:第一章第一节工程造价的基本内容。',
    ])
    expect(question?.explanationLines.map((line) => line.text)).toEqual([
      '从投资者(业主)角度分析，工程造价是指建设一项工程预期或实际开支的全部固定资产投资费用。',
      '从市场交易角度分析，工程造价是指在工程发承包交易活动中形成的建筑安装工程费用。',
    ])
  })

  it('separates bracketed answers, details and subquestion details before parsing option letters', () => {
    const builder = lineBuilder()
    builder.add('一、选择题（共1题）')
    builder.add('1. 声音的特性是（　　）')
    builder.add('A. 音色')
    builder.add('B. 音调')
    builder.add('C. 响度')
    builder.add('D. 速度')
    builder.add('【答案】A', [imageOccurrence('answer', 6, 5)])
    builder.add('【解析】')
    builder.add('【详解】A．音色用于区分不同发声体；')
    builder.add('B．音调表示声音的高低。')
    builder.add('故选A。')
    builder.add('二、填空题（共1题）')
    builder.add('2. 声音由物体________产生，通过________传播。')
    builder.add('【答案】①. 振动')
    builder.add('②. 空气')
    builder.add('【解析】')
    builder.add('【小问1详解】')
    builder.add('发声体正在振动。')
    builder.add('【小问2详解】声音需要介质传播。')

    const questions = recognizeWordQuestions(builder.lines)
    const [choice, fillBlank] = questions

    expect(questions).toHaveLength(2)
    expect(choice?.options.map((option) => option.map((line) => line.text))).toEqual([
      ['音色'],
      ['音调'],
      ['响度'],
      ['速度'],
    ])
    expect(choice?.answerLines.map((line) => line.text)).toEqual(['A'])
    expect(choice?.answerLines[0]?.images[0]?.resourceId).toBe('resource-answer')
    expect(choice?.explanationLines.map((line) => line.text)).toEqual([
      'A．音色用于区分不同发声体；',
      'B．音调表示声音的高低。',
      '故选A。',
    ])
    expect(fillBlank?.stemLines.map((line) => line.text)).toEqual([
      '声音由物体________产生，通过________传播。',
    ])
    expect(fillBlank?.answerLines.map((line) => line.text)).toEqual([
      '①. 振动',
      '②. 空气',
    ])
    expect(fillBlank?.explanationLines.map((line) => line.text)).toEqual([
      '小问1：',
      '发声体正在振动。',
      '小问2：声音需要介质传播。',
    ])
  })

  it('accepts common offline answer and explanation marker variants', () => {
    const builder = lineBuilder()
    builder.add('第1题 下列说法正确的是？')
    builder.add('A. 甲')
    builder.add('B. 乙')
    builder.add('[正确答案] B')
    builder.add('点评：乙符合题意。')
    builder.add('知识点：基础概念。')

    const [question] = recognizeWordQuestions(builder.lines)

    expect(question?.answerLines.map((line) => line.text)).toEqual(['B'])
    expect(question?.explanationLines.map((line) => line.text)).toEqual([
      '点评：乙符合题意。',
      '知识点：基础概念。',
    ])
    expect(question?.options.map((option) => option.map((line) => line.text))).toEqual([
      ['甲'],
      ['乙'],
    ])
  })

  it('takes stems from the original paper and fields from a repeated worked-answer chapter', () => {
    const builder = lineBuilder()
    builder.add('数学期末试卷')
    builder.add('一、选择题')
    builder.add('1．下列图形正确的是？')
    builder.add('A．甲 B．乙 C．丙 D．丁')
    builder.add('二、填空题')
    builder.add('2．m 的值为　   　．')
    builder.add('数学期末试卷')
    builder.add('参考答案与试题解析')
    builder.add('一、选择题')
    builder.add('1．下列图形正确的是？')
    builder.add('A．甲 B．乙 C．丙 D．丁')
    builder.add('【答案】B')
    builder.add('【解答】根据定义可得乙。')
    builder.add('答：选乙。')
    builder.add('二、填空题')
    builder.add('2．m 的值为　﹣2　．')
    builder.add('【答案】﹣2')
    builder.add('【分析】先列式。')

    const questions = recognizeWordQuestions(builder.lines)
    expect(questions).toHaveLength(2)
    expect(questions[0]?.stemLines.map((line) => line.text).join('')).toBe('下列图形正确的是？')
    expect(questions[0]?.answerLines.map((line) => line.text)).toEqual(['B'])
    expect(questions[0]?.explanationLines.map((line) => line.text)).toEqual([
      '根据定义可得乙。', '答：选乙。',
    ])
    expect(questions[1]?.stemLines.map((line) => line.text).join('')).toBe('m 的值为　   　．')
    expect(questions[1]?.answerLines.map((line) => line.text)).toEqual(['﹣2'])
  })

  it('keeps image-only A-D options when a question also has a stem image', () => {
    const builder = lineBuilder()
    builder.add('一、选择题')
    builder.add('1．左视图是？')
    builder.add('', [imageOccurrence('stem', 2, 0)])
    builder.add('A．\tB．\tC．\tD．', [
      imageOccurrence('a', 3, 2), imageOccurrence('b', 3, 5),
      imageOccurrence('c', 3, 8), imageOccurrence('d', 3, 11),
    ])
    const [question] = recognizeWordQuestions(builder.lines)
    expect(question?.options.flatMap((option) => option.flatMap((line) => line.images)
      .map((image) => image.originalFilename))).toEqual(['a.png', 'b.png', 'c.png', 'd.png'])
  })

  it('adjusts image positions after leading tabs and formula-token insertion', () => {
    const formula: DocxFormulaOccurrence = {
      nodeId: '10000000-0000-4000-8000-000000000001', paragraphIndex: 0,
      textCharOffset: 4, latex: 'x^{2}', sourceKind: 'word_omml',
      productVersion: 0, productSubversion: 0,
    }
    const analysis: DocxAnalysis = {
      sourcePath: 'sample.docx', archiveBytes: 0, packageKind: 'document', isValid: true,
      visibleText: '', paragraphCount: 1, formulaCount: 1, partCount: 0,
      totalUncompressedBytes: 0, diagnostics: [],
      paragraphs: [{ index: 0, text: '\t\tA．\uFFFC\tB．', formulaCount: 1 }],
    }
    const [line] = buildWordAnalysisLines(analysis, [imageOccurrence('a', 0, 4),
      imageOccurrence('b', 0, 7)], [formula], [])
    expect(line?.text.startsWith('\t\tA．')).toBe(true)
    expect(line?.images[0]?.textCharOffset).toBe(4)
    expect(line?.images[1]?.textCharOffset).toBeGreaterThan(7)
  })
})

describe('printed section numbers, choice labels and continued answers', () => {
  const parse = (...lines: string[]) => recognizeWordQuestions(lines.map((text, paragraphIndex) => ({ text, paragraphIndex, images: [] })))
  const answers = (questions: ReturnType<typeof parse>) => questions.map(q => q.answerLines.map(l => l.text))
  const optics = '物理 / 光学 / 单项选择题', elements = '化学 / 元素 / 单项选择题'
  const physics = '请选择蓝色的名称。', chemistry = '请选择氦元素名称。'
  const mixedPaper = ['一、' + optics, '1. ' + physics + ' A. 白色 B. 蓝色',
    '二、' + elements, '1. ' + chemistry + ' A. 氦 B. 氢']
  it.each([false, true])('binds reordered same-type titles, including plain answer keys, repeated stem=%s', repeat => {
    const qs = parse(...mixedPaper, '参考答案', '一、' + elements, ...(repeat ? ['1. ' + chemistry, '【答案】A'] : ['1. A']),
      '二、' + optics, ...(repeat ? ['1. ' + physics, '【答案】B'] : ['1. B']),
      '答案解析','一、' + elements, '1. 元素。','二、' + optics, '1. 光学。')
    expect(answers(qs)).toEqual([['B'], ['A']])
    expect(qs.map(q => q.explanationLines[0]?.text)).toEqual(['光学。','元素。'])
  })
  it('uses a unique repeated stem under generic same-type headings and flags contradicting named headings', () => {
    const generic = parse(...mixedPaper, '参考答案','一、单项选择题','1. ' + chemistry,'【答案】A',
      '二、单项选择题','1. ' + physics,'【答案】B')
    expect(answers(generic)).toEqual([['B'],['A']])
    const conflict = parse(...mixedPaper, '参考答案', '一、' + optics, '1. ' + chemistry, '【答案】A')
    expect(conflict.map(q => q.answerReviewRequired)).toEqual([true,true])
    expect(answers(conflict)).toEqual([[],[]])
  })
  it('preserves both possible boundaries in packed answers even if another question already has an inline answer', () => {
    const qs = parse('一、单项选择题','1. 名称？ A. Version B. Version 2. Final',
      '2. 定稿？ A. Draft B. Final','【答案】B','参考答案','1. Version 2. Final')
    expect(qs.map(q => q.answerReviewRequired)).toEqual([true,true])
    expect(answers(qs)).toEqual([[],[]])
    expect(qs[0]!.sourceAnswers).toContain('1. Version 2. Final')
  })
  it.each([true, false])('keeps explicit multiple keys distinct from the literal option AC, headed=%s', headed => {
    const heading = headed ? ['一、选择题'] : []
    for (const tail of [['参考答案','1. A、C'],['【答案】A、C']]) {
      const [q] = parse(...heading,'1. 选出金属。 A. 铜 B. 氦 C. 铁 D. AC',...tail)
      expect(q!.type).toBe('multiple_choice')
      expect(answers([q!])).toEqual([['A、C']])
    }
  })
  it.each([['B',true],['A',false],['东',false]])('compares inline and final answers by the selected option, final=%s', (end, conflict) => {
    const [q] = parse('一、单项选择题','1. 升起方向？ A. 东 B. 西','【答案】A','参考答案','1. ' + end)
    expect(Boolean(q!.answerReviewRequired)).toBe(conflict)
    expect(answers([q!])).toEqual([conflict ? [] : ['A']])
    if (conflict) expect(q!.sourceAnswers).toEqual(['A','B'])
  })
  it('reports an orphan key without appending it to either numbered answer', () => {
    const warnings: string[] = []
    const lines = ['一、单项选择题','1. 铜？ A. 铜 B. 氦','3. 铁？ A. 氦 B. 铁','参考答案','1. A','2. B','3. B']
    const qs = recognizeWordQuestions(lines.map((text, paragraphIndex) => ({text,paragraphIndex,images:[]})), undefined, warnings)
    expect(answers(qs)).toEqual([['A'], ['B']])
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toContain('2. B')
  })
  it('retains a year in an inline reference and still starts the next real question', () => {
    const qs = parse('一、简答题','1. 写出两步。','【答案】先准备材料。','2024. 完成年度复核。',
      '2. 下一道题。','【答案】检查结果。')
    expect(qs.map(q => q.sourceNumber)).toEqual([1,2])
    expect(answers(qs)).toEqual([['先准备材料。','2024. 完成年度复核。'],['检查结果。']])
  })
  it.each([['AB', 'A B'], ['A', 'A (2分)']])('keeps the complete printed option %s / %s before interpreting its first paragraph', (short, literal) => {
    const qs = parse('一、单项选择题', '1. 选择完整名称', 'A. ' + short, 'Final', 'B. ' + literal, 'Final',
      '参考答案', '1. ' + literal, 'Final')
    expect(answers(qs)).toEqual([[literal, 'Final']])
    expect(qs[0]!.answerReviewRequired).toBeFalsy()
  })
  it.each([false, true])('keeps a numbered continuation of an option when a second question exists=%s', withSecond => {
    const qs = parse('一、单项选择题', '1. 版本名称？ A. Version B. Version 2. Final',
      ...(withSecond ? ['2. 选择甲。 A. 甲 B. 乙'] : []), '参考答案', '1. Version', '2. Final',
      ...(withSecond ? ['2. A'] : []))
    expect(answers(qs)).toEqual(withSecond ? [['Version 2. Final'], ['A']] : [['Version 2. Final']])
    expect(qs.every(q => !q.answerReviewRequired)).toBe(true)
  })
  it('requests verification for both possible owners of a numbered continuation', () => {
    const qs = parse('一、单项选择题', '1. 版本名称？ A. Version B. Version 2. Final',
      '2. 标签？ A. Other B. Final', '参考答案', '1. Version', '2. Final')
    expect(qs.map(q => q.answerReviewRequired)).toEqual([true, true])
    expect(answers(qs)).toEqual([[], []])
  })
  it('keeps numeric paragraphs in a free-text answer with an explicit heading', () => {
    const qs = parse('一、简答题', '1. 写出流程', '参考答案', '1. 【答案】准备。', '2024. 完成检查。')
    expect(answers(qs)).toEqual([['准备。', '2024. 完成检查。']])
  })
  it('binds renumbered and reversed headings by explicit type in both answer and explanation sections', () => {
    const qs = parse('一、单项选择题', '1. 颜色？ A. 红 B. 绿 C. AC',
      '二、多项选择题', '1. 金属？ A. 铜 B. 氦 C. 铁', '参考答案',
      '一、多项选择题', '1. AC', '二、单项选择题', '1. B', '答案解析',
      '一、多项选择题', '1. 铜和铁。', '二、单项选择题', '1. 绿色。')
    expect(answers(qs)).toEqual([['B'], ['AC']])
    expect(qs.map(q => q.explanationLines[0]?.text)).toEqual(['绿色。', '铜和铁。'])
  })
  it.each([['1. A', '1. B'], ['1. A；1. B']])('keeps conflicting printed answer keys for manual verification (%s)', (...lines) => {
    const qs = parse('一、单项选择题', '1. 日出方向？ A. 东 B. 西', '参考答案', ...lines)
    expect(qs[0]).toMatchObject({answerLines:[], answerReviewRequired:true, sourceAnswers:['A', 'B']})
  })
  it('accepts an identical repeated key without discarding the question', () => {
    const qs = parse('一、单项选择题', '1. 日出方向？ A. 东 B. 西', '参考答案', '1. A', '1. A')
    expect(answers(qs)).toEqual([['A']])
    expect(qs[0]!.answerReviewRequired).toBeFalsy()
  })
  it('preserves all printed options and blocks the ambiguous repeated letter', () => {
    const qs = parse('一、单项选择题', '1. 氦是哪一项？', 'A. 氢', 'C. 氦', 'C. 氮', 'D. 氖', '参考答案', '1. C')
    expect(qs[0]!.options.map(lines => lines.map(l => l.text))).toEqual([['氢'], ['氦'], ['氮'], ['氖']])
    expect(qs[0]).toMatchObject({sourceOptionLabels:['A','C','C','D'], sourceAnswers:['C'], answerReviewRequired:true, answerLines:[]})
  })
  it.each([true, false])('maps slash-separated keys with a missing printed option, inline=%s', inline => {
    const parseSlash = (key: string) => parse('一、多项选择题', '1. 选择两种元素', 'A. 氢', 'C. 氦', 'D. 氖',
      ...(inline ? ['【答案】' + key] : ['参考答案', '1. ' + key]))
    expect(answers(parseSlash('A/D'))).toEqual([['A、C']])
    expect(parseSlash('A/B')[0]!.answerReviewRequired).toBe(true)
  })
  it('preserves slash-containing exact option text in a single-choice question', () => {
    const qs = parse('一、单项选择题', '1. 接口？ A. 输入 C. I/O D. 输出', '参考答案', '1. I/O')
    expect(answers(qs)).toEqual([['I/O']])
  })
  it('retains the final packed answer across paragraphs even if its first line matches an option', () => {
    const questions = parse('一、选择题', '1. 甲？ A. 是 B. 否', '2. 版本？ A. Version B. Version', 'Final',
      '参考答案', '1. A；2. Version', 'Final')
    expect(questions.map(q => q.answerLines.map(line => line.text))).toEqual([['A'], ['Version', 'Final']])
  })
  it('binds independent answers and explanations for two choice sections starting at 1', () => {
    const single = '一、单项选择题', multi = '二、多项选择题'
    const [a, b] = parse(single, '1. 甲？ A. 甲 B. 乙', multi, '1. 乙？ A. 甲 B. 乙 C. AB',
      '参考答案', single, '1. B', multi, '1. AB', '答案解析', single, '1. 第一组解析', multi, '1. 第二组解析')
    expect([a!.type, b!.type]).toEqual(['single_choice','multiple_choice'])
    expect([a, b].map(q => q!.answerLines[0]?.text)).toEqual(['B','AB'])
    expect([a, b].map(q => q!.explanationLines[0]?.text)).toEqual(['第一组解析','第二组解析'])
  })
  it.each([true, false])('uses a repeated unheaded stem only when it identifies one question, ambiguous=%s', ambiguous => {
    const first = '请选择下面的天空颜色', second = ambiguous ? first : '请选择下面的金属元素'
    const qs = parse('一、单项选择题', '1. ' + first, 'A. 蓝色', 'B. 白色',
      '二、单项选择题', '1. ' + second, 'A. 钠', 'B. 钾', '参考答案',
      '1. ' + first, '【答案】B', '1. ' + second, '【答案】A',
      '答案解析','1. ' + first, '【解析】第一条', '1. ' + second, '【解析】第二条')
    expect(qs.map(q => q.answerLines.map(line => line.text))).toEqual(ambiguous ? [[], []] : [['B'], ['A']])
    expect(qs.map(q => q.explanationLines.map(line => line.text).at(-1))).toEqual(
      ambiguous ? [undefined, undefined] : ['第一条', '第二条'])
  })
  it('requires review when the same printed number occurs twice within one section', () => {
    const qs = parse('一、单项选择题', '1. 甲？ A. 是 B. 否', '1. 乙？ A. 一 B. 二', '参考答案', '1. B')
    expect(qs.map(q => [q.answerReviewRequired, q.answerLines.length])).toEqual([[true, 0], [true, 0]])
  })
  it.each([['C', 'B', false], ['D', 'C', false], ['B', 'B', true]])('maps or flags the printed key %s', (input, result, review) => {
    const [q] = parse('一、单项选择题', '1. 元素？ A. 氢 C. 氦 D. 氖', '参考答案', '1. ' + input)
    expect(q!.answerLines[0]?.text).toBe(result)
    expect(Boolean(q!.answerReviewRequired)).toBe(review)
    expect(q!.sourceOptionLabels).toEqual(['A', 'C', 'D'])
  })
})

describe('teacher review of section identity, numbering and printed choice keys', () => {
  const parse = (...texts: string[]) => recognizeWordQuestions(texts.map((text, paragraphIndex) => ({ text, paragraphIndex, images:[] })))
  const answers = (qs: ReturnType<typeof parse>) => qs.map(q => q.answerLines.map(line => line.text))
  const mixed = (first: string, second: string) => ['一、' + first, '1. 选择蓝色的名称。 A. 白色 B. 蓝色',
    '二、' + second, '1. 选择氦的中文名。 A. 氦 B. 氢']
  it.each([['物理单项选择题','化学单项选择题'], ['单项选择题（物理）','单项选择题（化学）'],
    ['单项选择题：物理','单项选择题：化学'], ['单项选择题（物理，共1题）','单项选择题（化学，共1题）']])('retains the identity of %s and %s when reordered', (first, second) => {
    const body = mixed(first,second)
    expect(answers(parse(...body,'参考答案','一、'+second,'1. A','二、'+first,'1. B'))).toEqual([['B'],['A']])
    const conflict = parse(...body,'参考答案','一、'+second,'1. 选择蓝色的名称。','【答案】A')
    for (const q of conflict) {
      expect(q.answerReviewRequired).toBe(true)
      expect(q.answerLines).toEqual([])
      expect(q.sourceAnswers?.join('\n')).toContain('【答案】A')
    }
  })
  it.each([
    ['“可多选”字段印刷的完整代码是什么？（单选）','A/C','single_choice'],
    ['『可多选』字段印刷的完整代码是什么？【单选】','A C','single_choice'],
    ['以下哪些情形不能多选？可选择多项。','A/C','multiple_choice'],
  ])('recognizes the instruction in %s', (stem,key,type) => {
    const [q] = parse('一、选择题','1. '+stem,'A. 甲','B. 乙','C. 丙','D. '+key,'参考答案','1. '+key)
    expect(q!.type).toBe(type)
    expect(q!.answerReviewRequired).toBeFalsy()
  })
  it('uses the end key to retain a declarative second stem', () => {
    const qs = parse('一、简答题（共2题）','1. 列出第一步。','【答案】1. 校准。','2. 说明原因。','参考答案','2. 气压变化。')
    expect(answers(qs)).toEqual([['1. 校准。'],['气压变化。']])
  })
  it.each([{steps:['检查分为两步：','1. 校准。','2. 读数。']},{steps:['1. 何地？','2. 何时？']}])('retains all steps in $steps', ({steps}) => {
    const qs = parse('一、简答题（共1题）','1. 写出两个步骤。','【答案】'+steps[0],...steps.slice(1))
    expect(answers(qs)).toEqual([steps])
  })
  it('uses an explicit later owner or holds both references for a duplicated bare number', () => {
    const body = ['一、简答题','1. 列出两步。','2. 写出终点。','参考答案','1. 【答案】1. 校准。','2. 读数。']
    expect(answers(parse(...body,'第2题 【答案】稳定。'))).toEqual([['1. 校准。','2. 读数。'],['稳定。']])
    const both = parse(...body,'2. 稳定。')
    expect(both).toHaveLength(2)
    for (const q of both) {
      expect(q.answerReviewRequired).toBe(true)
      expect(q.sourceAnswers?.join(' ')).toContain('2. 读数。')
    }
  })
  it('omits the restated stem from the separate explanation', () => {
    const [q] = parse('一、简答题','1. 说明测量方法。','【答案】读数。','答案解析','1. 说明测量方法。','【解析】使用同一只温度计。')
    expect(q!.explanationLines.map(l => l.text)).toEqual(['使用同一只温度计。'])
  })
  it.each([true,false])('keeps explanatory prose beginning with the full stem, with another explicit field=%s', labelled => {
    const [q] = parse('一、简答题','1. 说明测量方法。','参考答案','1. 读数。','答案解析','1. 说明测量方法。先调零。',
      ...(labelled ? ['【解析】再读数。'] : []))
    expect(q!.explanationLines.map(l => l.text)).toEqual(['说明测量方法。先调零。',...(labelled ? ['再读数。'] : [])])
  })
  it('holds a foreign named key even if the paper has just one possible question', () => {
    const [q] = parse('一、物理单项选择题','1. 选择蓝色的名称。 A. 白色 B. 蓝色','【答案】B','参考答案','一、化学单项选择题','1. A')
    expect(q).toMatchObject({answerReviewRequired:true, answerLines:[]})
    expect(q!.sourceAnswers).toEqual(expect.arrayContaining([expect.stringContaining('化学单项选择题\n1. A'),'B']))
  })
  it('keeps both unassigned keys alongside inline answers for repeated numbers', () => {
    const qs = parse('一、单项选择题','1. 选择蓝色的名称。 A. 白色 B. 蓝色','【答案】A',
      '二、单项选择题','1. 选择氦的中文名。 A. 氦 B. 氢','【答案】B',
      '参考答案','一、单项选择题','1. B','二、单项选择题','1. A')
    for (const q of qs) {
      expect(q).toMatchObject({answerReviewRequired:true, answerLines:[]})
      expect(q.sourceAnswers).toEqual(expect.arrayContaining(['1. A','1. B']))
    }
  })
  it.each(['A/C','A C'])('uses the printed multi-select instruction for %s and holds an ambiguous untyped key', key => {
    const options = ' A. 铜 B. 氦 C. 铁 D. '+key
    const result = (heading: string, stem: string) => parse(heading, '1. '+stem+options, '参考答案', '1. '+key)[0]!
    expect(result('一、选择题','选出下面两种金属，可多选。')).toMatchObject({type:'multiple_choice'})
    expect(result('一、选择题','请作答。')).toMatchObject({answerReviewRequired:true,answerLines:[],sourceAnswers:[key]})
    expect(result('一、选择题','本题不可多选。').type).toBe('single_choice')
    const single = result('一、单项选择题','选择正确的接口标记。')
    expect(single.type).toBe('single_choice')
    expect(single.answerLines[0]?.text).toBe(key)
  })
  it.each([true,false])('keeps a complete four-digit question after a numbering gap, inline options=%s', inline => {
    const qs = parse('一、单项选择题','1001. 选择蓝色。 A. 白色 B. 蓝色','【答案】B',
      ...(inline ? ['1003. 选择氦。 A. 氦 B. 氢'] : ['1003. 选择氦。','A. 氦','B. 氢']), '【答案】A')
    expect(qs.map(q=>q.sourceNumber)).toEqual([1001,1003])
    expect(answers(qs)).toEqual([['B'],['A']])
  })
  it.each(['B','此题已删除','—'])('retains both known keys around the orphan %s', orphan => {
    const warnings: string[]=[]
    const qs=recognizeWordQuestions(['一、单项选择题','1. 选铜。 A. 铜 B. 氢','3. 选氢。 A. 铜 B. 氢','参考答案','1. A 2. ' + orphan + ' 3. B']
      .map((text,paragraphIndex)=>({text,paragraphIndex,images:[]})), undefined, warnings)
    expect(answers(qs)).toEqual([['A'],['B']])
    expect(warnings).toHaveLength(1)
    expect(warnings[0]).toContain('2. ' + orphan)
  })
  it('retains numbered steps when the answer marker occupies a separate paragraph', () => {
    const questions = parse('一、简答题', '1. 列出步骤。', '【答案】', '1. 检查温度。', '2. 记录气压。')
    expect(answers(questions)).toEqual([['1. 检查温度。', '2. 记录气压。']])
  })
  it('retains a letter-only numbered step in a fill-in reference', () => {
    const questions = parse('一、填空题', '1. 请写出两个代号。', '参考答案', '1. 第一部分代号为 X。', '2. B')
    expect(answers(questions)).toEqual([['第一部分代号为 X。', '2. B']])
  })
  it('keeps numbered subjective steps, letter-only continuations and independent explanation paragraphs', () => {
    const inline=parse('一、简答题','1. 列出步骤。','【答案】1. 检查温度。','2. 记录气压。','2. 下一题的题干。','【答案】第二题答案。')
    expect(answers(inline)).toEqual([['1. 检查温度。','2. 记录气压。'],['第二题答案。']])
    const qs=parse('一、简答题','1. 写出两个代号。','参考答案','1. 第一部分代号为 X。','2. B','答案解析','1. 第一步是登记。','2024. 年度复核也要登记。')
    expect(answers(qs)).toEqual([['第一部分代号为 X。','2. B']])
    expect(qs[0]!.explanationLines.map(l=>l.text)).toEqual(['第一步是登记。','2024. 年度复核也要登记。'])
  })
})

describe('行内字段与卷末归属', () => {
  const parse = (...texts: string[]) => recognizeWordQuestions(texts.map((text, paragraphIndex) => ({text, paragraphIndex, images:[]})))
  const options = ['A. 甲','B. 乙','C. 丙','D. A/C']
  const values = (lines: WordAnalysisLine[]) => lines.map(line => line.text)
  it.each(['【单选】','“单选”'])('引用控件名 %s 时保留多选指令', label => {
    const [q] = parse('一、选择题','1. 请选择两项。控件名'+label+'代表其中一个界面标签。', ...options,'参考答案','1. A/C')
    expect(q!.type).toBe('multiple_choice')
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(values(q!.answerLines).join('')).toMatch(/A.*C/)
  })
  it('保留逐题跨段的参考答案与解析', () => {
    const qs = parse('一、单选题（共2题）','1. 甲题',...options,'参考答案：','A','解析：','甲解析','2. 乙题',...options,'参考答案：','B','解析：','乙解析')
    expect(qs.map(q=>[values(q.answerLines),values(q.explanationLines)])).toEqual([[['A'],['甲解析']],[['B'],['乙解析']]])
  })
  it('正文步骤不抢占后面同号题目', () => {
    const qs=parse('一、简答题（共2题）','1. 如何测温？','【答案】1. 校准。','2. 读取。','2. 如何称量？','参考答案','2. 等待稳定。')
    expect(qs.map(q=>values(q.answerLines))).toEqual([['1. 校准。','2. 读取。'],['等待稳定。']])
  })
  it('卷末编号步骤允许插入说明段', () => {
    const qs=parse('一、简答题（共2题）','1. 如何测温？','2. 如何称量？','参考答案','1. 【答案】1. 校准。','保持干燥。','2. 读取。','第2题【答案】等待稳定。')
    expect(qs.map(q=>values(q.answerLines))).toEqual([['1. 校准。','保持干燥。','2. 读取。'],['等待稳定。']])
  })
  it.each([['为什么要校准？',['修正偏差。']],['另有前提。',['阅读材料。','另有前提。','修正偏差。']]])('解析标记前复述整段题干时去重', (prefix, expected) => {
    const qs=parse('一、简答题','1. 阅读材料。','为什么要校准？','【答案】提高精度。','题目解析','1. 阅读材料。',String(prefix),'【解析】修正偏差。')
    expect(values(qs[0]!.explanationLines)).toEqual(expected)
  })
})

describe('printed labels, inline numbered paragraphs and source literals', () => {
  const parse = (lines: string[]) => recognizeWordQuestions(lines.map((text, paragraphIndex) => ({ text, paragraphIndex, images:[] })))
  const options = ['A. 甲', 'B. 乙', 'C. 丙', 'D. A/C']
  it.each([
    ['下面哪些说法正确（多选题）？', 'multiple_choice'],
    ['请选择两项之比的正确表达式。分子为 A，分母为 C。', 'single_choice'],
  ])('uses the instruction in %s even when an option spells A/C', (stem, type) => {
    const [q] = parse(['一、选择题','1. '+stem,...options,'参考答案','1. A/C'])
    expect(q!.type).toBe(type)
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(q!.answerLines[0]!.text).toBe('A/C')
  })
  it('keeps numbered answer steps and a second question together with their respective answers', () => {
    const qs = parse(['一、简答题（共2题）','1. 说明测温步骤。','参考答案：','1. 校准温度计。','保持探头干燥。','2. 读取温度。','第2题 如何称量？','【答案】等待天平稳定。'])
    expect(qs.map(q => q.answerLines.map(l => l.text))).toEqual([['1. 校准温度计。','保持探头干燥。','2. 读取温度。'],['等待天平稳定。']])
  })
  it('retains numbered explanations and recognises a whole-paper key after introductory text', () => {
    const body = ['一、单选题（共2题）','1. 甲题',...options]
    const qs = parse([...body,'【答案】A','解析：','1. 检查已知量。','2. 计算结果。','第2题 乙题',...options,'【答案】B'])
    expect(qs.map(q => q.answerLines[0]?.text)).toEqual(['A','B'])
    expect(qs[0]!.explanationLines.map(l => l.text)).toEqual(['1. 检查已知量。','2. 计算结果。'])
    const end = parse([...body,'2. 乙题',...options,'参考答案：','以下每题给出一个正确答案。','1. A','2. B'])
    expect(end.map(q => q.answerLines[0]?.text)).toEqual(['A','B'])
  })
  it('compares exact restated paragraphs and keeps following explanation text and literal answers', () => {
    const fixed = ['一、简答题',"1. s = 'a b'",'解释变量。','【答案】（未填写）','题目解析']
    for (const [stem, expected] of [["s = 'a b'",['补充。','说明。']],["s = 'a  b'",["s = 'a  b'",'解释变量。','补充。','说明。']]] as const) {
      const [q] = parse([...fixed,'1. '+stem,'解释变量。','补充。','【解析】说明。'])
      expect(q!.answerLines[0]?.text).toBe('（未填写）')
      expect(q!.explanationLines.map(l => l.text)).toEqual(expected)
    }
  })
})

describe('题内字段、卷末解析与完整选项', () => {
  const parse = (...texts: string[]) => recognizeWordQuestions(texts.map((text, paragraphIndex) => ({text, paragraphIndex, images:[]})))
  const values = (lines: WordAnalysisLine[]) => lines.map(line => line.text)
  const options = ['A. 甲','B. 乙','C. 丙','D. AC']
  it.each(['参考答案','解析'])('保留独立的%s及下一道题', field => {
    const qs = parse('一、单选题','1. 第一题',...options,field,'A','2. 第二题',...options,field,'B')
    expect(qs.map(q => values(field === '解析' ? q.explanationLines : q.answerLines))).toEqual([['A'],['B']])
  })
  it('保留末题的前置条件和连续步骤', () => {
    const qs = parse('一、简答题','1. 如何测温？','参考答案：','首先检查温度计。','1. 校准。','2. 读数。')
    expect(qs.map(q => values(q.answerLines))).toEqual([['首先检查温度计。','1. 校准。','2. 读数。']])
    const both = parse('一、简答题','1. 测温？','参考答案：','1. 校准。','2. 读数。','解析：','调整。','第2题 称量？','【答案】稳定。')
    expect(both.map(q => values(q.answerLines))).toEqual([['1. 校准。','2. 读数。'],['稳定。']])
    expect(values(both[0]!.explanationLines)).toEqual(['调整。'])
  })
  it.each([false, true])('编号步骤完全重合时仍保留末题前提（有前题 %s）', preceding => {
    const first = preceding ? ['1. 如何称量？','【答案】使用天平。'] : []
    const steps = preceding ? ['1. 校准。','2. 读数。'] : ['1. 校准。']
    const qs = parse('一、简答题',...first,(preceding ? '2.' : '1.')+' 如何测温？','参考答案：','先检查温度计。',...steps)
    expect(values(qs.at(-1)!.answerLines)).toEqual(['先检查温度计。',...steps])
    if (preceding) expect(values(qs[0]!.answerLines)).toEqual(['使用天平。'])
  })
  it.each(['请选择两项：','以下哪两项说法正确？'])('将%s和压缩字母答案绑定为多选', stem => {
    const [q] = parse('一、选择题','1. '+stem,...options,'参考答案','1. AC')
    expect(q).toMatchObject({type:'multiple_choice'}); expect(q!.answerReviewRequired).toBeFalsy()
    const [mixed] = parse('一、选择题','1. 【单选】请选择两项。',...options,'参考答案','1. AC')
    expect(mixed).toMatchObject({answerReviewRequired:true,sourceAnswers:['AC']})
  })
  it('卷末保留 B 到 Z 的正确字母和全部选项', () => {
    const alphabet = Array.from({length:26},(_,i) => String.fromCharCode(65+i)+'. 候选'+i)
    for (const key of ['B','J','Z']) {
      const [q] = parse('一、单选题','1. 选出符号。',...alphabet,'参考答案','1. '+key)
      expect(q!.options).toHaveLength(26); expect(values(q!.answerLines)).toEqual([key])
    }
  })
  it('卷末解析编号步骤只归属原题，独立题号开启下一题', () => {
    const start = ['一、简答题','1. 测温？','【答案】测温。','2. 称量？','【答案】称量。','题目解析','1. 【解析】1. 校准。','2. 读取。']
    for (const tail of [[],['第2题【解析】稳定。']]) {
      const qs = parse(...start,...tail)
      expect(qs.map(q => values(q.explanationLines))).toEqual([['1. 校准。','2. 读取。'],tail.length ? ['稳定。'] : []])
    }
  })
  it('保留代码缩进以及字符串中的实际换行', () => {
    const [q] = parse('一、简答题','1. 比较代码。','    print(x)','s = "a b"','【答案】参考','题目解析','1. 比较代码。','    print(x)','s = "a','b"','【解析】比较。')
    expect(values(q!.stemLines)).toContain('    print(x)')
    expect(values(q!.explanationLines)).toEqual(['比较代码。','    print(x)','s = "a','b"','比较。'])
  })
})

describe('source-preserving Word import', () => {
  const parse = (...lines: string[]) => recognizeWordQuestions(lines.map((text, paragraphIndex) => ({text, paragraphIndex, images:[]})))
  const choice = ['A. 左边','B. 右边','C. 上方','D. AC']
  const body = (lines: WordAnalysisLine[]) => lines.map(l => l.text).join('\n')
  it.each(['以下说法中，正确的两项是（ ）。','请选两项（每项一分）。'])('honors the printed number of correct options in %s', stem => {
    const [q] = parse('一、选择题','1. '+stem,...choice,'参考答案','1. AC')
    expect(q!.type).toBe('multiple_choice')
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(body(q!.answerLines)).toMatch(/^A[、,\s]*C$/u)
  })
  it.each(['一','1','１'])('keeps a printed request for %s option single-choice', one => {
    const [q] = parse('一、单选题', '1. 请选择' + one + '项：', 'A. 左边', 'B. 右边', '参考答案', '1. B')
    expect(q!.type).toBe('single_choice')
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(body(q!.answerLines)).toBe('B')
  })
  it.each(['蓝色', 'AC'])('preserves a single printed literal answer %s when exactly one is requested', literal => {
    const [q] = parse('一、选择题', '1. 请选择一项：', 'A. 其他', 'B. ' + literal, 'C. 第三项', '参考答案', '1. ' + literal)
    expect(q!.type).toBe('single_choice')
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(body(q!.answerLines)).toBe(literal)
  })
  it.each(['十','十一','10','１１'])('requires review when the printed %s choices exceed the key', count => {
    const options = [...'ABCDEFGHIJK'].map(letter => letter + '. 选项' + letter)
    const [q] = parse('一、选择题', '1. 请选择' + count + '项：', ...options, '参考答案', '1. AC')
    expect(q!.answerReviewRequired).toBe(true)
  })
  it.each([['材料一','材料二'],['','']])('finds a repeated question beyond multiple paragraphs', (first, second) => {
    const qs = parse('一、选择题','1. 第一道。','A. 红','B. 蓝','【答案】A','解析',
      '二、选择题','1. 第二道。',first,second,'A. 酸','B. 甜','【答案】B')
    expect(qs).toHaveLength(2)
    expect(body(qs[1]!.stemLines)).toContain('第二道。')
    expect(body(qs[1]!.answerLines)).toBe('B')
  })
  it('preserves English sentences and corroborates an inline lowercase series', () => {
    const [q] = parse('一、选择题','1. The program prints x. Which line is valid?', 'A. Print x. Then stop.', 'B. Exit.', '【答案】B')
    expect(body(q!.stemLines)).toContain('prints x. Which')
    expect(q!.options.map(body)).toEqual(['Print x. Then stop.','Exit.'])
    const [lower] = parse('一、选择题','1. 下列哪种是水果？ a: 苹果 b: 钢笔','【答案】A')
    expect(lower!.options.map(body)).toEqual(['苹果','钢笔'])
  })
  it('attaches the illustrated prefix of a continued option before opening B', () => {
    const b = lineBuilder()
    for (const line of ['一、选择题','1. 选有图项。','A. 前文']) b.add(line)
    b.add('见图 然后 B. 无图',[imageOccurrence('continued',3,2)])
    b.add('【答案】A')
    const [q] = recognizeWordQuestions(b.lines)
    expect(body(q!.stemLines)).toBe('选有图项。')
    expect(body(q!.options[0]!)).toContain('见图 然后')
    expect(q!.options[0]!.flatMap(l => l.images).map(img => img.resourceId)).toEqual(['resource-continued'])
  })
  it('keeps a ratio of two terms as one literal option', () => {
    const [q] = parse('一、选择题','1. 以下哪两项的比值符合要求？分子为 A，分母为 C。','A. A/B','B. B/C','C. C/D','D. A/C','参考答案','1. A/C')
    expect(q!.type).toBe('single_choice')
    expect(q!.answerReviewRequired).toBeFalsy()
    expect(body(q!.answerLines)).toBe('A/C')
  })
  it('requires review if only two of the requested three keys were printed', () => {
    const [q] = parse('一、选择题','1. 请选择三项：',...choice,'参考答案','1. AC')
    expect(q!.answerReviewRequired).toBe(true)
    expect(q!.sourceAnswers!.join('')).toMatch(/A.*C/)
    expect(q!.answerLines).toHaveLength(0)
  })
  it('keeps Python variables in both the stem and options', () => {
    const [q] = parse('一、单选题','1. 阅读 if x: pass，选择语句。','A. if x: pass','B. if x pass','【答案】A')
    expect(body(q!.stemLines)).toBe('阅读 if x: pass，选择语句。')
    expect(q!.options.map(body)).toEqual(['if x: pass','if x pass'])
  })
  it('keeps code variables named a or b and preserves printed gaps in a colon list', () => {
    const [q] = parse('一、单选题','1. 阅读 if a: pass。 A: if b: pass C: if b pass','【答案】C')
    expect(body(q!.stemLines)).toBe('阅读 if a: pass。')
    expect(q!.options.map(body)).toEqual(['if b: pass','if b pass'])
    expect(body(q!.answerLines)).toBe('B')
  })
  it('keeps a new body section following an empty explanation', () => {
    const qs = parse('一、单选题','1. 选择方向。',...choice,'【答案】A','解析','二、单选题','1. 选择位置。',...choice,'【答案】B')
    expect(qs.map(q=>body(q.answerLines))).toEqual(['A','B'])
  })
  it.each([
    [['一、简答题','1. 如何测温？','参考答案：','检查每题的编号。','1. 检查是否漏题。'],['检查每题的编号。\n1. 检查是否漏题。']],
    [['一、简答题','1. 如何测温？','参考答案：','1. 校准。','2. 读数。'],['1. 校准。\n2. 读数。']],
    [['一、简答题','1. 请给出温度。','2. 请描述流程。','参考答案：','先戴手套。','1. 校准。','2. 读数。','试题参考答案','1. 20 度。'],['20 度。','先戴手套。\n1. 校准。\n2. 读数。']],
    [['一、简答题','1. 输出代码。','【答案】    print(x)','','    print(y)'],['    print(x)\n\n    print(y)']],
    [['一、简答题（基础）','1. 表达式 len("a b") 的值是多少？','二、简答题（进阶）','1. 表达式 len("ab") 的值是多少？','参考答案','1. 表达式 len("ab") 的值是多少？','【答案】2','1. 表达式 len("a b") 的值是多少？','【答案】3'],['3','2']],
  ])('keeps each reference attached to its source question', (lines, expected) => {
    expect(parse(...lines).map(q=>body(q.answerLines))).toEqual(expected)
  })
  it.each([['1. 1. 校准温度计。'],['1. 【解析】先戴手套。','1. 校准温度计。']])('keeps the second explanation step with the first question', (...steps) => {
    const qs = parse('一、简答题','1. 测温方法？','【答案】探头。','2. 称量方法？','【答案】天平。','题目解析',...steps,'2. 读取温度。','第2题【解析】等天平稳定。')
    expect(body(qs[0]!.explanationLines)).toContain('1. 校准温度计。\n2. 读取温度。')
    expect(body(qs[1]!.explanationLines)).toBe('等天平稳定。')
  })
  it.each([true,false])('places the image in option A at the printed text offset (inline %s)', sameLine => {
    const b=lineBuilder()
    b.add('一、单选题')
    if (sameLine) {
      const line='1. 选含图项。 A. 图前图后 B. 无图   '
      b.add(line,[imageOccurrence('source',1,line.indexOf('图后'))])
    } else {
      b.add('1. 选含图项。'); b.add('A. 图前'); b.add('',[imageOccurrence('source',3,0)]); b.add('图后'); b.add('B. 无图')
    }
    b.add('【答案】A')
    const [q]=recognizeWordQuestions(b.lines)
    expect(q!.stemLines.flatMap(l=>l.images)).toHaveLength(0)
    expect(q!.options[1]!.flatMap(l=>l.images)).toHaveLength(0)
    const refs: Parameters<typeof buildWordImportRichContent>[2]=[]
    const result=buildWordImportRichContent(q!.options[0]!,[],refs,'option','a')
    expect(result.html).toMatch(/图前[\s\S]*<img [\s\S]*图后/u)
    expect(refs).toMatchObject([{contentSlot:'option',optionId:'a',resourceId:'resource-source'}])
  })
  it.each(['二、简答题','二、判断题'])('keeps a fresh section after an empty explanation (%s)', heading => {
    const qs = parse('一、单选题','1. 选择方向。','A. 左','B. 右','【答案】A','解析',heading,'1. 测值相同。','材料甲。','材料乙。','【答案】正确')
    expect(qs).toHaveLength(2)
    expect(body(qs[1]!.stemLines)).toContain('材料乙。')
    expect(body(qs[1]!.answerLines)).toBe('正确')
  })
  it.each(['请选择 3 项。','请从下列选项中选出三项。'])('holds conflicting printed counts: %s', stem => {
    const [q]=parse('一、多选题','1. '+stem,'A. 红','B. 绿','C. 蓝','D. 黄','试题参考答案','1. AC')
    expect(q!.answerReviewRequired).toBe(true)
  })
  it('preserves code indentation and distinct English prose and option labels', () => {
    const [q]=parse('一、单选题','1. Consider vitamin A. What does it do?','x. is a variable.','A.     print(x)','B. print(x)','【答案】A')
    expect(body(q!.stemLines)).toContain('vitamin A. What does it do?')
    expect(body(q!.stemLines)).toContain('x. is a variable.')
    expect(q!.options.map(body)).toEqual(['    print(x)','print(x)'])
  })
  it('keeps numbered option steps and recognizes a following separate option', () => {
    const [q]=parse('一、单选题','1. 请选择。','A. 结束','B. 具体步骤如下：','（1）准备。','（2）测量。','C. 放弃','附表（A、B 共同参照）','【答案】B')
    expect(q!.options.map(body)).toEqual(['结束','具体步骤如下：\n（1）准备。\n（2）测量。','放弃'])
    expect(body(q!.stemLines)).toContain('共同参照')
  })

  it('keeps a new choice section when its compact printed key precedes its options', () => {
    const qs = parse('一、单选题','1. 选择方向。','A. 左','B. 右','【答案】A','解析',
      '二、单选题','1. 判断下列论述。','材料甲显示红色。','【答案】B','A. 不一致','B. 一致')
    expect(qs).toHaveLength(2)
    expect(qs[1]!.options.map(body)).toEqual(['不一致','一致'])
    expect(body(qs[1]!.answerLines)).toBe('B')
  })

})

it.each([
  ['单选题','B',['A. 青海湖 B. 洞庭湖'],['青海湖','洞庭湖']],
  ['单选题','C',['A. 青海湖','C. 洞庭湖'],['青海湖','洞庭湖']],
  ['单选题','B',['a. 青海湖','b. 洞庭湖'],['青海湖','洞庭湖']],
  ['判断题','正确',['A. 错误','B. 正确'],['错误','正确']],
  ['判断题','B',['A. 错误','B. 正确'],['错误','正确']],
] as const)('preserves printed options after a %s answer %s', (section, key, choices, expected) => {
  const source = lineBuilder()
  for (const text of ['一、'+section,'1. 哪项正确？','【答案】'+key,...choices]) source.add(text)
  const [q] = recognizeWordQuestions(source.lines)
  expect(q!.options.map(lines => lines.map(line => line.text).join(''))).toEqual(expected)
  expect(q!.answerLines.map(line => line.text).join('')).toBe(key === 'C' ? 'B' : key)
})
it('keeps a Chinese letter reference and numbered conditions with the printed option', () => {
  const source = lineBuilder()
  for (const text of ['一、单选题','1. 哪项正确？','A. 查附录 B. 第一段','B. 本选项有两条规定','（1）本项仅限低温','（2）本项需签字','【答案】B']) source.add(text)
  const [q] = recognizeWordQuestions(source.lines)
  expect(q!.options.map(lines => lines.map(line => line.text))).toEqual([['查附录 B. 第一段'],['本选项有两条规定','（1）本项仅限低温','（2）本项需签字']])
})

it.each([
  [['1. 请选择。','【答案】B','A. 甲','B. 乙'],['甲','乙']],
  [['一、单选题','1. 请选择。','【答案】C','B. 甲','C. 乙'],['甲','乙']],
  [['一、单选题','1. 请选择。','A. 对照 B） 栏的解释','B. 乙','C. 丙','【答案】B'],['对照 B） 栏的解释','乙','丙']],
])('keeps objective question options and printed-key ownership for %j', (input,options) => {
  const [q] = recognizeWordQuestions(input!.map((text,paragraphIndex) => ({text,paragraphIndex,images:[]})))
  expect(q!.type).toBe('single_choice')
  expect(q!.options.map(lines => lines.map(line => line.text).join(''))).toEqual(options)
  expect(q!.answerLines.map(line => line.text).join('')).toBe('B')
})

it('preserves underline, emphasis and image offsets without leaking styles onto retained inline field prefixes', () => {
  // 正文行内保留前缀字段 `【考点】勾股定理` -> `考点：勾股定理`
  const inlineText = '【考点】勾股定理'
  const inlineQuestionLines: WordAnalysisLine[] = [
    { paragraphIndex: 0, text: '一、简答题', images: [] },
    { paragraphIndex: 1, text: '1. 简述定理。', images: [] },
    { paragraphIndex: 2, text: '【答案】略', images: [] },
    {
      paragraphIndex: 3,
      text: inlineText,
      // 旧标签【考点】加粗，正文“勾股”下划线；含一张位于旧前缀之前的图片与一张位于正文“勾股”后的图片
      emphasisRanges: [[0, 4, 'strong']],
      underlineRanges: [[4, 6, 'solid']],
      images: [
        imageOccurrence('before-prefix', 3, 1),
        imageOccurrence('in-body', 3, 6),
      ],
    },
  ]
  const [inlineQ] = recognizeWordQuestions(inlineQuestionLines)
  const expLine = inlineQ!.explanationLines[0]!
  expect(expLine.text).toBe('考点：勾股定理')
  expect(expLine.emphasisRanges).toEqual([])
  expect(expLine.underlineRanges).toEqual([[3, 5, 'solid']])
  expect(expLine.text.slice(3, 5)).toBe('勾股')
  expect(expLine.images.map((img) => img.textCharOffset)).toEqual([3, 5])

  // 卷末解析带题号 + 保留前缀 `1. 【考点】勾股定理` 与后续无题号 `【思路点拨】关键步骤`
  const endLines: WordAnalysisLine[] = [
    { paragraphIndex: 0, text: '一、简答题', images: [] },
    { paragraphIndex: 1, text: '1. 简述定理。', images: [] },
    { paragraphIndex: 2, text: '参考答案', images: [] },
    { paragraphIndex: 3, text: '1. 略', images: [] },
    { paragraphIndex: 4, text: '解析', images: [] },
    {
      paragraphIndex: 5,
      text: '1. 【考点】勾股定理',
      emphasisRanges: [[0, 7, 'strong']],
      underlineRanges: [[7, 9, 'solid']],
      images: [imageOccurrence('numbered-body', 5, 9)],
    },
    {
      paragraphIndex: 6,
      text: '【思路点拨】关键步骤',
      emphasisRanges: [[0, 6, 'strong'], [6, 8, 'em']],
      underlineRanges: [[4, 8, 'dotted']],
      images: [imageOccurrence('unnumbered-body', 6, 8)],
    },
  ]
  const [endQ] = recognizeWordQuestions(endLines)
  expect(endQ!.explanationLines).toHaveLength(2)

  const firstExp = endQ!.explanationLines[0]!
  expect(firstExp.text).toBe('考点：勾股定理')
  expect(firstExp.emphasisRanges).toEqual([])
  expect(firstExp.underlineRanges).toEqual([[3, 5, 'solid']])
  expect(firstExp.images.map((img) => img.textCharOffset)).toEqual([5])

  const secondExp = endQ!.explanationLines[1]!
  expect(secondExp.text).toBe('思路点拨：关键步骤')
  // 原 [0, 6] 全部落在被替换标签内被裁剪，[6, 8]（关键）精确平移至 [5, 7]
  expect(secondExp.emphasisRanges).toEqual([[5, 7, 'em']])
  // 原 [4, 8] 横跨标签与正文，标签部分被裁剪，仅保留正文 [5, 7]（关键）
  expect(secondExp.underlineRanges).toEqual([[5, 7, 'dotted']])
  expect(secondExp.text.slice(5, 7)).toBe('关键')
  expect(secondExp.images.map((img) => img.textCharOffset)).toEqual([7])
})

it('preserves exact character offsets for multi-question choice answers on one line and blocks answer-line media from leaking into explanations', () => {
  // 1. 同行多题答案 `1. A  2. B` 与同答案 `1. A  2. A` 按各自真实起始偏移裁切样式，互不错染
  const inlineAnswerPairLines: WordAnalysisLine[] = [
    { paragraphIndex: 0, text: '一、单选题', images: [] },
    { paragraphIndex: 1, text: '1. 第一题？', images: [] },
    { paragraphIndex: 2, text: 'A. 选项甲  B. 选项乙', images: [] },
    { paragraphIndex: 3, text: '2. 第二题？', images: [] },
    { paragraphIndex: 4, text: 'A. 选项丙  B. 选项丁', images: [] },
    { paragraphIndex: 5, text: '参考答案', images: [] },
    {
      paragraphIndex: 6,
      text: '1. A  2. B',
      // `1.` [0,2] 加粗，`A` [3,4] 下划线，`2.` [6,8] 加粗，`B` [9,10] 斜体
      emphasisRanges: [[0, 2, 'strong'], [6, 8, 'strong'], [9, 10, 'em']],
      underlineRanges: [[3, 4, 'solid']],
      images: [],
    },
  ]
  const pairQuestions = recognizeWordQuestions(inlineAnswerPairLines)
  expect(pairQuestions).toHaveLength(2)
  const firstAns = pairQuestions[0]!.answerLines[0]!
  const secondAns = pairQuestions[1]!.answerLines[0]!
  expect(firstAns.text).toBe('A')
  expect(firstAns.emphasisRanges).toEqual([])
  expect(firstAns.underlineRanges).toEqual([[0, 1, 'solid']])
  expect(secondAns.text).toBe('B')
  expect(secondAns.emphasisRanges).toEqual([[0, 1, 'em']])
  expect(secondAns.underlineRanges).toEqual([])

  // 2. 卷末“参考答案与解析”中带题号答案行附带图片/表格时，只归属答案，不泄露进解析区
  const sharedSectionLines: WordAnalysisLine[] = [
    { paragraphIndex: 0, text: '一、简答题', images: [] },
    { paragraphIndex: 1, text: '1. 请画出拓扑图并简述原理。', images: [] },
    { paragraphIndex: 2, text: '参考答案与解析', images: [] },
    {
      paragraphIndex: 3,
      text: '1. 【答案】参见下图和表格',
      images: [imageOccurrence('answer-only-img', 3, 12)],
      tables: [{
        rows: [[{ lines: [{ paragraphIndex: 3, text: '答案表单元格', images: [] }] }]],
      }],
    },
    {
      paragraphIndex: 4,
      text: '【解析】核心考察网络拓扑。',
      images: [],
    },
  ]
  const [sharedQ] = recognizeWordQuestions(sharedSectionLines)
  expect(sharedQ!.answerLines).toHaveLength(1)
  expect(sharedQ!.answerLines[0]!.images.map((img) => img.resourceId)).toEqual(['resource-answer-only-img'])
  expect(sharedQ!.answerLines[0]!.tables).toHaveLength(1)

  expect(sharedQ!.explanationLines).toHaveLength(1)
  expect(sharedQ!.explanationLines[0]!.text).toBe('核心考察网络拓扑。')
  expect(sharedQ!.explanationLines[0]!.images).toEqual([])
  expect(sharedQ!.explanationLines[0]!.tables).toBeUndefined()
})

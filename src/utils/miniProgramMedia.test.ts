import { afterEach, expect, it, vi } from 'vitest'
import { prepareMedia } from './miniProgramMedia'
import { miniProgramPaper } from './miniProgramPaper'
import { plainTextRichContent } from './richContent'
import type { Paper, Question, QuestionTypeDefinition } from '../types/domain'
import { createMediaPreparationCache, MediaCache } from './mediaCache'
afterEach(() => vi.useRealTimers())
const imagePaper = (count: number) => ({ items: [{ snapshot: {
  stem: { html: Array.from({ length: count }, (_, i) => `<img data-resource-id="id-${i}">`).join('') },
  answer: { html: '' }, explanation: { html: '' }, options: [],
} }] } as unknown as Paper)
const limited = () => Object.assign(new Error('busy'), { status: 429, code: 'RATE_LIMITED', retryAfterSeconds: 7 })
it('prepares the same marked editor document that the publisher renders, including its image', async () => {
  const field = { ...plainTextRichContent('x2'), document: {
    type:'doc', content:[{type:'paragraph', content:[
      {type:'text', text:'x'}, {type:'text', text:'2', marks:[{type:'superscript'}]},
      {type:'image', attrs:{resourceId:'inline-diagram', width:30}},
    ]}],
  } }
  const q = { type:'short_answer', stem:field, answer:plainTextRichContent('解答'), explanation:plainTextRichContent(''), options:[] }
  const paper = { status:'saved', items:[{ id:'one', position:0, snapshot:q }] } as unknown as Paper
  const getImage = vi.fn(async (id:string) => ({ resourceId:id, mimeType:'image/png' as const, dataBase64:'synthetic' }))
  const media = await prepareMedia(paper, { getImage, upload:async () => ({ id:'asset', width:60, height:40 }) })
  expect(getImage).toHaveBeenCalledWith('inline-diagram')
  const html = miniProgramPaper(paper, [], media).questions[0]!.stem
  expect(html).toContain('x<sup>2</sup>')
  expect(html).toContain('src="tkasset:asset" data-width="30"')
})
const getImage = vi.fn(async (id: string) => ({ resourceId: id, mimeType: 'image/png' as const, dataBase64: id }))

it('waits at the 121st resource and finishes without re-uploading the first 120', async () => {
  vi.useFakeTimers()
  let attempts = 0
  const upload = vi.fn(async (image: { dataBase64: string }) => {
    if (++attempts === 121) throw limited()
    return { id: image.dataBase64, width: 100, height: 100 }
  })
  const onProgress = vi.fn()
  const result = prepareMedia(imagePaper(121), { getImage, upload, onProgress })
  await vi.advanceTimersByTimeAsync(0)
  expect(upload).toHaveBeenCalledTimes(121)
  expect(onProgress).toHaveBeenLastCalledWith({ completed: 120, total: 121, phase: 'waiting', retryAfterSeconds: 7 })
  await vi.advanceTimersByTimeAsync(6999)
  expect(upload).toHaveBeenCalledTimes(121)
  await vi.advanceTimersByTimeAsync(1)
  expect((await result).size).toBe(121)
  expect(upload).toHaveBeenCalledTimes(122)
})

it('cancels a rate-limit wait immediately and reuses completed assets on retry', async () => {
  vi.useFakeTimers()
  const controller = new AbortController(), cache = createMediaPreparationCache()
  const upload = vi.fn(async (image: { dataBase64: string }) => ({ id: image.dataBase64, width: 100, height: 100 }))
    .mockResolvedValueOnce({ id: 'id-0', width: 100, height: 100 }).mockRejectedValueOnce(limited())
  const dependencies = { getImage, upload, cache, checkAssets: async () => ['id-0'] }
  const rejected = expect(prepareMedia(imagePaper(2), { ...dependencies, signal: controller.signal })).rejects.toThrow('已取消发布')
  await vi.advanceTimersByTimeAsync(0)
  controller.abort(); await rejected
  await vi.advanceTimersByTimeAsync(120_000)
  expect(upload).toHaveBeenCalledTimes(2)
  expect((await prepareMedia(imagePaper(2), dependencies)).size).toBe(2)
  expect(upload).toHaveBeenCalledTimes(3)
  expect(upload.mock.calls[2]![0].dataBase64).toBe('id-1')
})

it('bounds rate-limit retries and does not retry failures with an uncertain upload result', async () => {
  vi.useFakeTimers()
  const upload = vi.fn().mockRejectedValue(limited())
  const rejected = expect(prepareMedia(imagePaper(1), { getImage, upload })).rejects.toThrow('服务持续繁忙')
  await vi.advanceTimersByTimeAsync(21_000); await rejected
  expect(upload).toHaveBeenCalledTimes(4)
  upload.mockReset().mockRejectedValue(new Error('network disconnected'))
  await expect(prepareMedia(imagePaper(1), { getImage, upload })).rejects.toThrow('network disconnected')
  expect(upload).toHaveBeenCalledOnce()
})
it('uploads local images and formula PNGs, deduplicates references, and emits no local paths', async () => {
  const field = { schemaVersion:1, plainText:'图和公式', html: '<p><img data-resource-id="local-1"/><span data-latex="x^2"></span></p>' }
  const question={type:'short_answer',stem:field,options:[],answer:field,explanation:plainTextRichContent('解析')} as unknown as Question
  const paper={status:'saved',title:'试卷',items:[{id:'q1',position:0,snapshot:question}]} as unknown as Paper
  const getImage=vi.fn(async()=>({resourceId:'local-1',mimeType:'image/png' as const,dataBase64:'synthetic'}));
  const upload=vi.fn(async()=>({id:'10000000-0000-4000-8000-000000000001',width:200,height:100}));
  const formula=vi.fn(async()=>({mimeType:'image/png',dataBase64:'synthetic-formula',width:40}));
  const media=await prepareMedia(paper,{getImage,upload,formula});const result=miniProgramPaper(paper,[],media);
  expect(upload).toHaveBeenCalledTimes(2);expect(formula).toHaveBeenCalledOnce();
  expect(result.questions[0]!.stem).toContain('tkasset:');expect(result.questions[0]!.stem).not.toContain('local-1');
  expect(result.questions[0]!.answer).toContain('data-width="40"');
});
it('does not fetch external image URLs or turn failed formula conversions into a publication', async () => {
  const make=(html:string)=>({items:[{snapshot:{stem:{html},options:[],answer:{html:''},explanation:{html:''}}}]} as unknown as Paper);
  const upload=vi.fn(),getImage=vi.fn(),formula=vi.fn(async()=>{throw new Error('invalid formula')});
  await expect(prepareMedia(make('<img src="https://external.invalid/private">'),{upload,getImage,formula})).rejects.toThrow('外部图片');
  await expect(prepareMedia(make('<span data-latex="bad"></span>'),{upload,getImage,formula})).rejects.toThrow('invalid formula');
  expect(upload).not.toHaveBeenCalled();expect(getImage).not.toHaveBeenCalled();
});

it('uploads one image while preserving each occurrence width and bounding invalid widths', async () => {
  const rich = (width?: string) => ({ ...plainTextRichContent(''), html: `<p><img data-resource-id="shared"${width === undefined ? '' : ` width="${width}"`}/></p>` })
  const question = { type: 'short_answer', stem: rich('120'), answer: rich('480'), explanation: rich('Infinity'), options: [] } as unknown as Question
  const paper = { status: 'saved', title: '图片', items: [{ id: 'q1', position: 0, snapshot: question }, { id: 'q2', position: 1, snapshot: { ...question, stem: rich('9999'), answer: rich('-1'), explanation: rich() } }] } as unknown as Paper
  const upload = vi.fn(async () => ({ id: 'cloud-id', width: 640, height: 320 }))
  const media = await prepareMedia(paper, { upload, getImage: vi.fn(async () => ({ resourceId: 'shared', mimeType: 'image/png' as const, dataBase64: 'synthetic' })) })
  const result = miniProgramPaper(paper, [], media)
  expect(upload).toHaveBeenCalledOnce()
  expect(result.questions[0]!.stem).toContain('data-width="120"')
  expect(result.questions[0]!.answer).toContain('data-width="480"')
  expect(result.questions[0]!.explanation).toContain('data-width="640"')
  for (const field of ['stem', 'answer', 'explanation'] as const) expect(result.questions[1]![field]).toContain('data-width="640"')
})

it('reuses checked upload receipts and formula rendering, and repairs a stale cloud resource', async () => {
  const empty = plainTextRichContent('')
  const paper = { items: [{ snapshot: { stem: { ...empty, html: '<span data-latex="x^2"></span>' }, answer: empty, explanation: empty, options: [] } }] } as unknown as Paper
  const cache = createMediaPreparationCache()
  const formula = vi.fn(async () => ({ mimeType: 'image/png', dataBase64: 'rendered', width: 30 }))
  const upload = vi.fn(async () => ({ id: 'cloud', width: 60, height: 30 }))
  const checkAssets = vi.fn(async () => ['cloud'])
  const dependencies = { cache, formula, upload, checkAssets, getImage: vi.fn() }
  await prepareMedia(paper, dependencies)
  await prepareMedia(paper, dependencies)
  expect(formula).toHaveBeenCalledOnce(); expect(upload).toHaveBeenCalledOnce()
  expect(checkAssets).toHaveBeenCalledWith(['cloud'])
  checkAssets.mockResolvedValueOnce([])
  await prepareMedia(paper, dependencies)
  expect(upload).toHaveBeenCalledTimes(2); expect(formula).toHaveBeenCalledOnce()
  await prepareMedia(paper, { ...dependencies, cache: createMediaPreparationCache() })
  expect(upload).toHaveBeenCalledTimes(3)
})

it('checks every formula before uploading any preceding image', async () => {
  const empty = plainTextRichContent('')
  const paper = { items: [{ snapshot: { stem: { ...empty, html: '<img data-resource-id="id"/><span data-latex="\\notARealCommand{x}"></span>' }, answer: empty, explanation: empty, options: [] } }] } as unknown as Paper
  const upload = vi.fn()
  await expect(prepareMedia(paper, { getImage: vi.fn(), upload })).rejects.toThrow()
  expect(upload).not.toHaveBeenCalled()
})

it('bounds cache storage and evicts the least recently used result', () => {
  const cache = new MediaCache<string>(100, 2)
  cache.set('a', 'A'); cache.set('b', 'B'); cache.get('a'); cache.set('c', 'C')
  expect(cache.get('b')).toBeUndefined(); expect(cache.get('a')).toBe('A')
  cache.set('large', 'x'.repeat(100)); expect(cache.get('large')).toBeUndefined()
})

it('opens legacy image attributes in the editor, prepares and publishes the same image', async () => {
  const {mockBackend} = await import('../services/mockBackend')
  const {richContentToTiptapDocument} = await import('./richContent')
  const bytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZisAAAAASUVORK5CYII='
  const [saved] = await mockBackend.storeManagedImages([{dataBase64:bytes,originalFilename:'question.png'}])
  const id = saved!.resourceId.toUpperCase()
  expect((await mockBackend.getManagedImage(id)).resourceId).toBe(saved!.resourceId)
  const source = imagePaper(0)
  Object.assign(source, { status: 'saved', title: '图片' })
  const item = source.items[0]!.snapshot
  Object.assign(item, {type:'short_answer', answer:plainTextRichContent('答'), explanation:plainTextRichContent('空')})
  item.stem = { ...plainTextRichContent('图片'), html:'<p><img data-resource-id="'+id+'"></p>',plainText:'',
    document:{type:'doc',content:[{type:'paragraph',content:[{type:'image',attrs:{'data-resource-id':id,'data-node-id':'x'}}]}]} }
  expect(JSON.stringify(richContentToTiptapDocument(item.stem))).toContain('"nodeId":"x"')
  expect(miniProgramPaper(source, undefined, undefined, true).questions[0]!.stem).toContain('tkasset:')
  const media = await prepareMedia(source,{getImage:mockBackend.getManagedImage,upload:async()=>({id:'kept',width:1,height:1})})
  expect(miniProgramPaper(source,undefined,media).questions[0]!.stem).toContain('tkasset:kept')
  item.stem = {schemaVersion:1,html:'<img src="unknown">',plainText:''}
  expect(() => miniProgramPaper(source,undefined,undefined,true)).toThrow(/资源编号/)
})

it('aligns option and inert-tag scanning with miniProgramPaper and guards non-positive uploaded widths', async () => {
  const empty = plainTextRichContent('')
  // 1. 非选择题残留含外链图片的 options 不应触发扫描/报错；自定义选择题通过 questionTypes 正常扫描 options
  const customChoiceType: QuestionTypeDefinition = {
    code: 'custom_single',
    name: '自定义单选',
    behavior: 'single_choice',
    aliases: [],
    defaultOptions: [],
    isBuiltin: false,
    isEnabled: true,
    sortOrder: 100,
    questionCount: 0,
    paperItemCount: 0,
    createdAt: 0,
    updatedAt: 0,
  }
  const mixedPaper = {
    status: 'saved',
    title: '题型对齐测试',
    items: [
      {
        id: 'q1',
        position: 0,
        snapshot: {
          type: 'short_answer',
          stem: {
            schemaVersion: 1,
            plainText: '',
            html: '<html><head><meta data-latex="\\invalidHead"><title data-latex="\\invalidTitle"></title></head><body><p>正文</p><object><img src="https://evil.invalid/obj.png"><span data-latex="\\invalidObj"></span></object><iframe src="about:blank"><span data-latex="\\invalidIframe"></span></iframe><script><img src="https://evil.invalid/js.png"></script><style><img src="https://evil.invalid/css.png"></style></body></html>',
          },
          answer: plainTextRichContent('答案'),
          explanation: empty,
          options: [
            { id: 'opt-stale', position: 0, content: { schemaVersion: 1, plainText: '', html: '<img src="https://evil.invalid/stale-option.png">' } },
          ],
        },
      },
      {
        id: 'q2',
        position: 1,
        snapshot: {
          type: 'custom_single',
          stem: plainTextRichContent('自定义单选'),
          answer: plainTextRichContent('A'),
          explanation: empty,
          options: [
            { id: 'opt-b', position: 1, content: plainTextRichContent('乙') },
            { id: 'opt-a', position: 0, content: { schemaVersion: 1, plainText: '', html: '<p><img data-resource-id="choice-img-1"></p>' } },
          ],
        },
      },
    ],
  } as unknown as Paper

  const fetched: string[] = []
  const upload = vi.fn(async () => ({ id: 'uploaded-img', width: 120, height: 80 }))
  const media = await prepareMedia(mixedPaper, {
    questionTypes: [customChoiceType],
    getImage: async (id) => {
      fetched.push(id)
      return { resourceId: id, mimeType: 'image/png', dataBase64: 'synthetic' }
    },
    upload,
  })
  expect(fetched).toEqual(['choice-img-1'])
  expect(upload).toHaveBeenCalledTimes(1)
  expect(media.get('image:choice-img-1')).toEqual({ id: 'uploaded-img', width: 120, height: 80 })

  // 2. 公式上传返回 uploaded.width <= 0 时安全回退为正整数，不产出 NaN 或 Infinity
  const formulaPaper = {
    status: 'saved',
    title: '公式零宽防护',
    items: [{
      id: 'q3',
      position: 0,
      snapshot: {
        type: 'short_answer',
        stem: { schemaVersion: 1, plainText: '', html: '<span data-latex="a+b"></span><span data-latex="c+d"></span>' },
        answer: plainTextRichContent('答'),
        explanation: empty,
        options: [],
      },
    }],
  } as unknown as Paper

  const zeroWidthUpload = vi.fn()
    .mockResolvedValueOnce({ id: 'f-1', width: 0, height: 36 })
    .mockResolvedValueOnce({ id: 'f-2', width: 0, height: 0 })
  const formulaMedia = await prepareMedia(formulaPaper, {
    getImage: vi.fn(),
    formula: async () => ({ mimeType: 'image/png', dataBase64: 'rendered', width: 42 }),
    upload: zeroWidthUpload,
  })
  expect(formulaMedia.get('formula:a+b')).toEqual({ id: 'f-1', width: 42, height: 36 })
  expect(formulaMedia.get('formula:c+d')).toEqual({ id: 'f-2', width: 42, height: 42 })
})

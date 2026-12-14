import type { QuestionResourceRef, RichContent } from '../types/domain'
import { normalizeManagedResourceId } from './resourceId'

interface OptionResourceContent {
  id: string
  content: RichContent
}

export interface QuestionResourceContents {
  stem: RichContent
  options: OptionResourceContent[]
  answer: RichContent
  explanation: RichContent
}

interface ResourceLocation {
  contentSlot: QuestionResourceRef['contentSlot']
  optionId?: string
  content: RichContent
}

interface ManagedImageOccurrence {
  resourceId: string
  nodeId?: string
}

function managedImages(html: string) {
  const template = document.createElement('template')
  template.innerHTML = html
  return [...template.content.querySelectorAll<HTMLImageElement>('img[data-resource-id]')]
}

/** 递归收集 v2 Tiptap 文档 JSON 中的受管图片节点（兼容驼峰与 data-* 属性名） */
function collectDocumentManagedImages(node: unknown, out: ManagedImageOccurrence[]) {
  if (!node || typeof node !== 'object') return
  const entry = node as { type?: unknown; attrs?: Record<string, unknown>; content?: unknown[] }
  if (entry.type === 'image' && entry.attrs && typeof entry.attrs === 'object') {
    const rawResourceId = entry.attrs.resourceId ?? entry.attrs['data-resource-id']
    const resourceId = normalizeManagedResourceId(typeof rawResourceId === 'string' ? rawResourceId : null)
    if (resourceId) {
      const rawNodeId = entry.attrs.nodeId ?? entry.attrs['data-node-id']
      const nodeId = typeof rawNodeId === 'string' ? rawNodeId.trim() || undefined : undefined
      out.push({ resourceId, nodeId })
    }
  }
  if (Array.isArray(entry.content)) {
    for (const child of entry.content) {
      collectDocumentManagedImages(child, out)
    }
  }
}

/** 合并同一内容槽位内 HTML 与 v2 document 的受管图片引用，防止重复计数并兜底空 HTML 保护 */
function collectSlotManagedImages(content: RichContent): ManagedImageOccurrence[] {
  const htmlImages = managedImages(content.html)
    .map((image) => ({
      resourceId: normalizeManagedResourceId(image.dataset.resourceId),
      nodeId: image.dataset.nodeId?.trim() || undefined,
    }))
    .filter((entry) => Boolean(entry.resourceId))

  if (content.schemaVersion !== 2 || !content.document) {
    return htmlImages
  }

  const docImages: ManagedImageOccurrence[] = []
  collectDocumentManagedImages(content.document, docImages)
  if (!docImages.length) return htmlImages
  if (!htmlImages.length) return docImages

  const merged: ManagedImageOccurrence[] = htmlImages.map((entry) => ({ ...entry }))
  const matchedHtmlIndices = new Set<number>()
  const matchedDocIndices = new Set<number>()

  // 先按 (resourceId, nodeId) 精确配对
  docImages.forEach((docImg, docIdx) => {
    if (!docImg.nodeId) return
    const htmlIdx = merged.findIndex((htmlImg, idx) => (
      !matchedHtmlIndices.has(idx)
      && htmlImg.resourceId === docImg.resourceId
      && htmlImg.nodeId === docImg.nodeId
    ))
    if (htmlIdx >= 0) {
      matchedHtmlIndices.add(htmlIdx)
      matchedDocIndices.add(docIdx)
    }
  })

  // 再对缺省 nodeId 的同源引用按 resourceId 消去重复，并尽量补全 nodeId
  docImages.forEach((docImg, docIdx) => {
    if (matchedDocIndices.has(docIdx)) return
    const htmlIdx = merged.findIndex((htmlImg, idx) => (
      !matchedHtmlIndices.has(idx)
      && htmlImg.resourceId === docImg.resourceId
      && (!htmlImg.nodeId || !docImg.nodeId)
    ))
    if (htmlIdx >= 0) {
      matchedHtmlIndices.add(htmlIdx)
      matchedDocIndices.add(docIdx)
      if (!merged[htmlIdx]!.nodeId && docImg.nodeId) {
        merged[htmlIdx]!.nodeId = docImg.nodeId
      }
    }
  })

  // 追加仅在 document 中存在的受管图片引用
  docImages.forEach((docImg, docIdx) => {
    if (!matchedDocIndices.has(docIdx)) {
      merged.push(docImg)
    }
  })

  return merged
}

/**
 * 与后端 `resources::reconcile_question_resource_refs` 保持一致：
 * 优先复用已有引用记录，同时为自由录题或审查编辑中新插入的受管图片（含 v2 document）
 * 自动补齐引用，避免转入审查页或自动保存时遗漏图片资源保护。
 */
export function reconcileQuestionResourceRefs(
  refs: QuestionResourceRef[],
  contents: QuestionResourceContents,
) {
  const locations: ResourceLocation[] = [
    { contentSlot: 'stem', content: contents.stem },
    ...contents.options.map((option) => ({
      contentSlot: 'option' as const,
      optionId: option.id,
      content: option.content,
    })),
    { contentSlot: 'answer', content: contents.answer },
    { contentSlot: 'explanation', content: contents.explanation },
  ]
  const reconciled: QuestionResourceRef[] = []
  const consumed = new Set<number>()

  for (const location of locations) {
    for (const image of collectSlotManagedImages(location.content)) {
      const { resourceId, nodeId } = image
      if (!resourceId) continue
      const matchesLocation = (reference: QuestionResourceRef) => (
        reference.contentSlot === location.contentSlot
        && (reference.optionId ?? undefined) === location.optionId
        && normalizeManagedResourceId(reference.resourceId) === resourceId
      )
      let index = nodeId
        ? refs.findIndex((reference, candidate) => (
          !consumed.has(candidate)
          && reference.nodeId === nodeId
          && matchesLocation(reference)
        ))
        : -1
      if (index < 0) {
        index = refs.findIndex((reference, candidate) => (
          !consumed.has(candidate) && matchesLocation(reference)
        ))
      }
      if (index >= 0) {
        consumed.add(index)
        const matched = refs[index]!
        reconciled.push(matched.resourceId === resourceId ? matched : { ...matched, resourceId })
      } else {
        reconciled.push({
          nodeId: nodeId || crypto.randomUUID(),
          resourceId,
          contentSlot: location.contentSlot,
          ...(location.optionId ? { optionId: location.optionId } : {}),
        })
      }
    }
  }

  return reconciled
}

<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { Grid, Operation, Picture } from '@element-plus/icons-vue'
import { ElMessage } from 'element-plus'
import { EditorImage, EditorMath } from '../utils/editorMediaNodes'
import Placeholder from '@tiptap/extension-placeholder'
import Subscript from '@tiptap/extension-subscript'
import Superscript from '@tiptap/extension-superscript'
import { TableKit } from '@tiptap/extension-table'
import {
  EditorStarterKit,
  ListMarkerAttributes,
  UnderlineAttributes,
  tiptapDocumentHasStructuralContent,
} from '../utils/tiptapSchema'
import { EditorContent, useEditor } from '@tiptap/vue-3'
import AppContextMenu from './AppContextMenu.vue'
import { backend } from '../services/backend'
import { errorMessage } from '../services/errors'
import {
  getCachedManagedImage,
  loadManagedImage,
  primeManagedImageCache,
  type CachedManagedImage,
} from '../services/managedImageCache'
import type { RichContent } from '../types/domain'
import type { ContextMenuItem } from '../types/contextMenu'
import {
  richContentToTiptapDocument,
  richContentSearchText,
  TIPTAP_CONTENT_EDITOR_VERSION,
} from '../utils/richContent'
import { renderMathInto } from '../utils/mathRendering'
import { isImageOnlyWrapperHtml } from '../utils/clipboardHtml'
import { embedWpsClipboardImages, wpsClipboardImagePaths } from '../utils/wpsClipboard'
import { createEditorImageNodeView, type EditorImageSource } from '../utils/editorImageNodeView'
import { EditorTable, EditorTableRow } from '../utils/editorTable'

type ToolbarMode = 'full' | 'compact' | 'hidden'
type FormulaTemplate = 'superscript' | 'subscript' | 'fraction' | 'root' | 'plusMinus' | 'multiply' | 'divide'
type EditorSelectionRange = { from: number; to: number }
type ExternalEditorCommand =
  | 'undo'
  | 'redo'
  | 'bold'
  | 'italic'
  | 'underline'
  | 'strike'
  | 'superscript'
  | 'subscript'
  | 'bulletList'
  | 'orderedList'
  | 'clearFormat'
  | 'image'
  | 'table'
  | 'formula'

const model = defineModel<RichContent>({ required: true })
const emit = defineEmits<{
  focus: []
  formatChange: [state: Record<string, boolean>]
}>()

const props = withDefaults(defineProps<{
  placeholder?: string
  minHeight?: number
  toolbarMode?: ToolbarMode
  contextTools?: boolean
}>(), {
  placeholder: '请输入内容',
  minHeight: 120,
  toolbarMode: 'full',
  contextTools: false,
})

const editorHost = ref<HTMLElement | null>(null)
const fileInput = ref<HTMLInputElement | null>(null)
const boldActive = ref(false)
const italicActive = ref(false)
const tableDialogOpen = ref(false)
const tableRows = ref(2)
const tableColumns = ref(2)
const formulaDialogOpen = ref(false)
const formulaInput = ref('')
const formulaEditing = ref(false)
const formulaPreviewHost = ref<HTMLElement | null>(null)
const contextToolsOpen = ref(false)
const contextToolsX = ref(0)
const contextToolsY = ref(0)
let updatingFromModel = false
let modelSyncGeneration = 0
let contextSelection: EditorSelectionRange | null = null
let pendingImageSelection: EditorSelectionRange | null = null
let pendingTableSelection: EditorSelectionRange | null = null
let pendingFormulaSelection: EditorSelectionRange | null = null
function toEditorImageSource(entry: CachedManagedImage): EditorImageSource {
  return {
    src: entry.src,
    width: entry.widthPx,
    height: entry.heightPx,
  }
}

const ManagedImage = EditorImage.extend({
  addNodeView() {
    return createEditorImageNodeView({
      cached: (resourceId) => {
        const entry = getCachedManagedImage(resourceId)
        return entry ? toEditorImageSource(entry) : undefined
      },
      load: (resourceId, retry) => loadManagedImage(resourceId, { retry }).then(toEditorImageSource),
    })
  },
})

const MathNode = EditorMath.extend({
  addNodeView() {
    return ({ node }) => {
      const dom = document.createElement('span')
      dom.className = 'math-node'
      dom.dataset.latex = String(node.attrs.latex ?? '')
      renderMathInto(dom, dom.dataset.latex)
      return {
        dom,
        update: (updatedNode) => {
          if (updatedNode.type.name !== this.name) return false
          const latex = String(updatedNode.attrs.latex ?? '')
          dom.dataset.latex = latex
          renderMathInto(dom, latex)
          return true
        },
        selectNode: () => dom.classList.add('is-selected'),
        deselectNode: () => dom.classList.remove('is-selected'),
      }
    }
  },
})

watch([formulaInput, formulaDialogOpen], async ([latex, open]) => {
  if (!open) return
  await nextTick()
  if (formulaPreviewHost.value) renderMathInto(formulaPreviewHost.value, latex)
}, { immediate: true })

function updateFormatState() {
  boldActive.value = tiptap.value?.isActive('bold') ?? false
  italicActive.value = tiptap.value?.isActive('italic') ?? false
  emit('formatChange', {
    undo: tiptap.value?.can().undo() ?? false,
    redo: tiptap.value?.can().redo() ?? false,
    bold: boldActive.value,
    italic: italicActive.value,
    underline: tiptap.value?.isActive('underline') ?? false,
    strike: tiptap.value?.isActive('strike') ?? false,
    superscript: tiptap.value?.isActive('superscript') ?? false,
    subscript: tiptap.value?.isActive('subscript') ?? false,
    bulletList: tiptap.value?.isActive('bulletList') ?? false,
    orderedList: tiptap.value?.isActive('orderedList') ?? false,
  })
}

const contextToolItems = computed<ContextMenuItem[]>(() => [
  {
    id: 'bold',
    label: boldActive.value ? '✓ 加粗' : '加粗',
    hint: 'Ctrl+B',
  },
  {
    id: 'bulletList',
    label: tiptap.value?.isActive('bulletList') ? '✓ 项目符号' : '项目符号',
  },
  {
    id: 'clearFormat',
    label: '清除格式',
  },
  {
    id: 'image',
    label: '插入图片',
    dividerBefore: true,
  },
  {
    id: 'table',
    label: '插入表格',
  },
  {
    id: 'formula',
    label: '插入公式',
  },
])

function showContextTools(x: number, y: number) {
  const selection = tiptap.value?.state.selection
  contextSelection = selection ? { from: selection.from, to: selection.to } : null
  updateFormatState()
  contextToolsX.value = x
  contextToolsY.value = y
  contextToolsOpen.value = true
}

function openContextToolsFromButton(event: MouseEvent) {
  if (!props.contextTools) return
  const button = event.currentTarget as HTMLElement
  const rect = button.getBoundingClientRect()
  showContextTools(rect.right, rect.bottom + 4)
}

function onEditorContextMenu(event: MouseEvent) {
  if (!props.contextTools || !event.ctrlKey) return
  event.preventDefault()
  event.stopPropagation()
  showContextTools(event.clientX, event.clientY)
}

function selectContextTool(item: ContextMenuItem) {
  execute(item.id as ExternalEditorCommand, contextSelection)
  updateFormatState()
}

function syncModel() {
  const instance = tiptap.value
  if (!instance || updatingFromModel) return
  const document = instance.getJSON()
  const html = instance.isEmpty && !tiptapDocumentHasStructuralContent(document)
    ? ''
    : instance.getHTML()
  model.value = {
    ...model.value,
    schemaVersion: 2,
    editor: 'tiptap',
    editorVersion: TIPTAP_CONTENT_EDITOR_VERSION,
    document: document as Record<string, unknown>,
    html,
    plainText: richContentSearchText({ schemaVersion: 2, document, html, plainText: '' }),
  }
}

const tiptap = useEditor({
  content: richContentToTiptapDocument(model.value),
  extensions: [
    EditorStarterKit,
    ListMarkerAttributes,
    UnderlineAttributes,
    ManagedImage,
    MathNode,
    TableKit.configure({ table: false, tableRow: false }),
    EditorTable,
    EditorTableRow,
    Placeholder.configure({ placeholder: () => props.placeholder }),
    Subscript,
    Superscript,
  ],
  editorProps: {
    attributes: {
      role: 'textbox',
      'aria-multiline': 'true',
      class: 'tiptap',
    },
  },
  onUpdate: syncModel,
  onSelectionUpdate: updateFormatState,
  onTransaction: updateFormatState,
})

function run(command: () => boolean) {
  command()
  updateFormatState()
}

function focusedChain(instance: NonNullable<typeof tiptap.value>, selection?: EditorSelectionRange | null) {
  let chain = instance.chain().focus()
  if (!selection) return chain
  const maximum = instance.state.doc.content.size
  const from = Math.max(0, Math.min(selection.from, maximum))
  const to = Math.max(from, Math.min(selection.to, maximum))
  chain = chain.setTextSelection({ from, to })
  return chain
}

function execute(command: ExternalEditorCommand, selection?: EditorSelectionRange | null) {
  const instance = tiptap.value
  if (!instance) return false
  if (command === 'image') {
    chooseImage(selection)
    return true
  }
  if (command === 'table') {
    openTableDialog(selection)
    return true
  }
  if (command === 'formula') {
    openFormulaDialog(selection)
    return true
  }
  const chain = focusedChain(instance, selection)
  if (command === 'undo') return chain.undo().run()
  if (command === 'redo') return chain.redo().run()
  if (command === 'bold') return chain.toggleBold().run()
  if (command === 'italic') return chain.toggleItalic().run()
  if (command === 'underline') return chain.toggleUnderline().run()
  if (command === 'strike') return chain.toggleStrike().run()
  if (command === 'superscript') return chain.toggleSuperscript().run()
  if (command === 'subscript') return chain.toggleSubscript().run()
  if (command === 'bulletList') return chain.toggleBulletList().run()
  if (command === 'orderedList') return chain.toggleOrderedList().run()
  if (command === 'clearFormat') return chain.unsetAllMarks().clearNodes().run()
  return false
}

function openTableDialog(selection?: EditorSelectionRange | null) {
  pendingTableSelection = selection ?? null
  tableRows.value = 2
  tableColumns.value = 2
  tableDialogOpen.value = true
}

function insertTable() {
  const rows = Math.max(1, Math.min(10, Number(tableRows.value) || 1))
  const cols = Math.max(1, Math.min(10, Number(tableColumns.value) || 1))
  tableDialogOpen.value = false
  const selection = pendingTableSelection
  pendingTableSelection = null
  run(() => {
    const instance = tiptap.value
    return instance
      ? focusedChain(instance, selection).insertTable({ rows, cols, withHeaderRow: false }).run()
      : false
  })
}

function openFormulaDialog(selection?: EditorSelectionRange | null) {
  const instance = tiptap.value
  pendingFormulaSelection = selection ?? null
  if (instance && selection) focusedChain(instance, selection).run()
  formulaEditing.value = instance?.isActive('mathNode') ?? false
  formulaInput.value = formulaEditing.value
    ? String(instance?.getAttributes('mathNode').latex ?? '')
    : ''
  formulaDialogOpen.value = true
}

function applyFormulaTemplate(template: FormulaTemplate) {
  const current = formulaInput.value.trim()
  if (template === 'superscript') formulaInput.value = current ? `${current}^{2}` : 'x^{2}'
  if (template === 'subscript') formulaInput.value = current ? `${current}_{1}` : 'x_{1}'
  if (template === 'fraction') formulaInput.value = current ? `\\frac{${current}}{b}` : '\\frac{a}{b}'
  if (template === 'root') formulaInput.value = current ? `\\sqrt{${current}}` : '\\sqrt{x}'
  if (template === 'plusMinus') formulaInput.value = `${current}\\pm`
  if (template === 'multiply') formulaInput.value = `${current}\\times`
  if (template === 'divide') formulaInput.value = `${current}\\div`
}

function insertFormula() {
  const latex = formulaInput.value.trim()
  if (!latex) return
  formulaDialogOpen.value = false
  const selection = pendingFormulaSelection
  pendingFormulaSelection = null
  if (formulaEditing.value) {
    formulaEditing.value = false
    run(() => {
      const instance = tiptap.value
      return instance
        ? focusedChain(instance, selection).updateAttributes('mathNode', { latex }).run()
        : false
    })
    return
  }
  run(() => {
    const instance = tiptap.value
    return instance
      ? focusedChain(instance, selection).insertContent([
          { type: 'mathNode', attrs: { latex } },
          { type: 'text', text: ' ' },
        ]).run()
      : false
  })
}

function chooseImage(selection?: EditorSelectionRange | null) {
  pendingImageSelection = selection ?? null
  fileInput.value?.click()
}

function fileDataBase64(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(reader.error ?? new Error('图片读取失败'))
    reader.onload = () => {
      const result = String(reader.result ?? '')
      const comma = result.indexOf(',')
      if (comma < 0) reject(new Error('图片数据格式无效'))
      else resolve(result.slice(comma + 1))
    }
    reader.readAsDataURL(file)
  })
}

function isStaleEditorSession(
  instance: NonNullable<typeof tiptap.value>,
  syncGeneration: number,
): boolean {
  return instance.isDestroyed || tiptap.value !== instance || syncGeneration !== modelSyncGeneration
}

function insertManagedImage(
  instance: NonNullable<typeof tiptap.value>,
  payload: Awaited<ReturnType<typeof backend.storeManagedImages>>[number],
  alt: string,
  selection?: EditorSelectionRange | null,
  expectedGeneration?: number,
) {
  if (
    instance.isDestroyed
    || tiptap.value !== instance
    || (expectedGeneration !== undefined && expectedGeneration !== modelSyncGeneration)
  ) return
  primeManagedImageCache(payload)
  const nodeId = crypto.randomUUID()
  const clampedSelection = selection ? clampSelectionRange(instance, selection) : null
  run(() => {
    if (
      instance.isDestroyed
      || tiptap.value !== instance
      || (expectedGeneration !== undefined && expectedGeneration !== modelSyncGeneration)
    ) return false
    return focusedChain(instance, clampedSelection).insertContent({
      type: 'image',
      attrs: {
        src: null,
        alt,
        resourceId: payload.resourceId,
        nodeId,
        width: payload.widthPx ?? null,
        height: payload.heightPx ?? null,
      },
    }).run()
  })
}

async function insertImageFile(file: File, selection?: EditorSelectionRange | null) {
  const instance = tiptap.value
  if (!instance || instance.isDestroyed || tiptap.value !== instance) return
  const syncGeneration = modelSyncGeneration
  try {
    const dataBase64 = await fileDataBase64(file)
    if (isStaleEditorSession(instance, syncGeneration)) return
    const [payload] = await backend.storeManagedImages([{
      dataBase64,
      originalFilename: file.name || null,
    }])
    if (isStaleEditorSession(instance, syncGeneration)) return
    if (!payload) throw new Error('图片保存后没有返回资源信息')
    insertManagedImage(instance, payload, file.name || '插入图片', selection, syncGeneration)
  } catch (reason) {
    if (isStaleEditorSession(instance, syncGeneration)) return
    ElMessage.error(errorMessage(reason, '图片保存失败，请确认图片为有效的 PNG 或 JPEG。'))
  }
}

function onImageSelected(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  const selection = pendingImageSelection
  pendingImageSelection = null
  if (file) void insertImageFile(file, selection)
  input.value = ''
}

function clampSelectionRange(
  instance: NonNullable<typeof tiptap.value>,
  range: EditorSelectionRange,
): EditorSelectionRange {
  const maxPos = instance.state.doc.content.size
  const from = Math.max(0, Math.min(range.from, maxPos))
  const to = Math.max(from, Math.min(range.to, maxPos))
  return { from, to }
}

/** 将纯文本拆分为 ProseMirror 内联节点数组（行间插入 hardBreak），彻底绕过 HTML 字符串解析以保留 `<`/`>` 数学不等式 */
function plainTextToInlineNodes(
  text: string,
): Array<{ type: 'text'; text: string } | { type: 'hardBreak' }> {
  const lines = text.split(/\r\n|\r|\n/u)
  const nodes: Array<{ type: 'text'; text: string } | { type: 'hardBreak' }> = []
  lines.forEach((line, index) => {
    if (index > 0) nodes.push({ type: 'hardBreak' })
    if (line) nodes.push({ type: 'text', text: line })
  })
  return nodes
}

async function onPaste(event: ClipboardEvent) {
  const html = event.clipboardData?.getData('text/html') ?? ''
  const wpsPaths = html ? wpsClipboardImagePaths(html) : []
  if (wpsPaths.length) {
    const instance = tiptap.value
    if (!instance || instance.isDestroyed) return
    const syncGeneration = modelSyncGeneration
    event.preventDefault()
    const range = {
      from: instance.state.selection.from,
      to: instance.state.selection.to,
    }
    const plainText = event.clipboardData?.getData('text/plain') ?? ''
    try {
      const payloads = await backend.readWpsClipboardImages(wpsPaths)
      if (isStaleEditorSession(instance, syncGeneration)) return
      const stored = await backend.storeManagedImages(payloads.map((payload) => ({
        dataBase64: payload.dataBase64,
        originalFilename: payload.path.split(/[\\/]/u).at(-1) ?? null,
      })))
      if (isStaleEditorSession(instance, syncGeneration)) return
      const managedPayloads = stored.map((payload, index) => ({
        ...payload,
        path: payloads[index]!.path,
      }))
      for (const payload of managedPayloads) {
        primeManagedImageCache(payload)
      }
      const embeddedHtml = embedWpsClipboardImages(html, managedPayloads)
      const clamped = clampSelectionRange(instance, range)
      run(() => {
        if (isStaleEditorSession(instance, syncGeneration)) return false
        return instance.chain().focus().insertContentAt(clamped, embeddedHtml).run()
      })
    } catch (reason) {
      if (isStaleEditorSession(instance, syncGeneration)) return
      if (plainText) {
        const clamped = clampSelectionRange(instance, range)
        const nodes = plainTextToInlineNodes(plainText)
        if (nodes.length) {
          run(() => {
            if (isStaleEditorSession(instance, syncGeneration)) return false
            return instance.chain().focus().insertContentAt(clamped, nodes).run()
          })
        }
      }
      ElMessage.error(errorMessage(
        reason,
        'WPS 图片保存失败，请在 WPS 中重新复制后立即粘贴。',
      ))
    }
    return
  }
  const imageItem = [...(event.clipboardData?.items ?? [])]
    .find((item) => item.kind === 'file' && item.type.startsWith('image/'))
  const imageFile = imageItem?.getAsFile()
  if (!imageFile) return
  // 仅当无 HTML 或 HTML 仅为单图包装时才拦截并优先插图；含实质富文本正文时交由 Tiptap 正常粘贴，防止误吞文字
  if (html && !isImageOnlyWrapperHtml(html)) return
  const instance = tiptap.value
  if (!instance || instance.isDestroyed) return
  event.preventDefault()
  const range = { from: instance.state.selection.from, to: instance.state.selection.to }
  void insertImageFile(imageFile, range)
}

watch(
  () => props.placeholder,
  () => {
    const instance = tiptap.value
    if (!instance) return
    instance.view.dispatch(instance.state.tr)
  },
)

watch(
  () => model.value,
  (content) => {
    const instance = tiptap.value
    if (!instance) return
    const desired = richContentToTiptapDocument(content)
    const desiredDocument = typeof desired === 'string' ? null : JSON.stringify(desired)
    if (desiredDocument && desiredDocument === JSON.stringify(instance.getJSON())) return
    // 外部切换 model 时递增代数，令此前挂起的异步插图与 WPS 粘贴回调静默失效
    modelSyncGeneration += 1
    updatingFromModel = true
    instance.commands.setContent(desired, { emitUpdate: false })
    updatingFromModel = false
    updateFormatState()
  },
  { deep: true },
)

defineExpose({
  execute,
  focus: () => tiptap.value?.commands.focus(),
})
</script>

<template>
  <div
    class="rich-editor"
    :class="{ 'has-context-tools': props.toolbarMode === 'hidden' && props.contextTools }"
  >
    <div
      v-if="props.toolbarMode !== 'hidden'"
      class="rich-editor__toolbar"
      :class="{ 'is-compact': props.toolbarMode === 'compact' }"
    >
      <el-tooltip content="加粗" placement="top">
        <button
          type="button"
          aria-label="加粗"
          :aria-pressed="boldActive"
          :class="{ 'is-active': boldActive }"
          @mousedown.prevent
          @click="run(() => tiptap?.chain().focus().toggleBold().run() ?? false)"
        ><strong>B</strong></button>
      </el-tooltip>

      <template v-if="props.toolbarMode === 'full'">
        <el-tooltip content="斜体" placement="top">
          <button
            type="button"
            aria-label="斜体"
            :aria-pressed="italicActive"
            :class="{ 'is-active': italicActive }"
            @mousedown.prevent
            @click="run(() => tiptap?.chain().focus().toggleItalic().run() ?? false)"
          ><em>I</em></button>
        </el-tooltip>
        <el-tooltip content="项目符号列表" placement="top">
          <button
            type="button"
            aria-label="项目符号列表"
            @mousedown.prevent
            @click="run(() => tiptap?.chain().focus().toggleBulletList().run() ?? false)"
          ><span class="bullet-list-icon" aria-hidden="true"><i /><i /><i /></span></button>
        </el-tooltip>
      </template>

      <span class="rich-editor__divider" />

      <el-tooltip content="插入图片" placement="top">
        <button type="button" aria-label="插入图片" @mousedown.prevent @click="chooseImage()">
          <el-icon><Picture /></el-icon>
        </button>
      </el-tooltip>
      <el-tooltip v-if="props.toolbarMode === 'full'" content="插入表格" placement="top">
        <button type="button" aria-label="插入表格" @mousedown.prevent @click="openTableDialog()">
          <el-icon><Grid /></el-icon>
        </button>
      </el-tooltip>
      <el-tooltip content="插入公式" placement="top">
        <button type="button" aria-label="插入公式" @mousedown.prevent @click="openFormulaDialog()">
          <el-icon><Operation /></el-icon>
        </button>
      </el-tooltip>
    </div>

    <input ref="fileInput" class="rich-editor__file" type="file" accept="image/png,image/jpeg" @change="onImageSelected">

    <div
      ref="editorHost"
      class="rich-editor__content"
      :style="{ minHeight: `${props.minHeight}px` }"
      @paste.capture="onPaste"
      @focusin="emit('focus')"
      @contextmenu="onEditorContextMenu"
    >
      <EditorContent :editor="tiptap" />
    </div>

    <button
      v-if="props.toolbarMode === 'hidden' && props.contextTools"
      type="button"
      class="rich-editor__more"
      :class="{ 'is-open': contextToolsOpen }"
      aria-label="更多编辑工具"
      title="更多编辑工具（Ctrl + 右键）"
      @mousedown.prevent
      @click="openContextToolsFromButton"
    >⋯</button>
  </div>

  <AppContextMenu
    v-if="props.contextTools"
    v-model="contextToolsOpen"
    :x="contextToolsX"
    :y="contextToolsY"
    :items="contextToolItems"
    @select="selectContextTool"
  />

  <el-dialog v-model="tableDialogOpen" title="插入表格" width="420px" append-to-body :close-on-click-modal="false">
    <div class="table-settings">
      <label><span>行数</span><el-input-number v-model="tableRows" :min="1" :max="10" controls-position="right" /></label>
      <label><span>列数</span><el-input-number v-model="tableColumns" :min="1" :max="10" controls-position="right" /></label>
    </div>
    <p class="dialog-hint">最多可插入 10 行 × 10 列，插入后可直接在单元格中输入内容。</p>
    <template #footer>
      <el-button @click="tableDialogOpen = false">取消</el-button>
      <el-button type="primary" @click="insertTable">插入表格</el-button>
    </template>
  </el-dialog>

  <el-dialog
    v-model="formulaDialogOpen"
    :title="formulaEditing ? '编辑公式' : '插入公式'"
    width="520px"
    append-to-body
    :close-on-click-modal="false"
  >
    <div class="formula-dialog">
      <label for="formula-input">公式内容</label>
      <el-input
        id="formula-input"
        v-model="formulaInput"
        placeholder="例如：x^{2}、\frac{a}{b}、\sqrt{x}"
        clearable
        @keyup.enter="insertFormula"
      />
      <div class="formula-templates" aria-label="常用公式模板">
        <el-button size="small" @click="applyFormulaTemplate('superscript')">上标</el-button>
        <el-button size="small" @click="applyFormulaTemplate('subscript')">下标</el-button>
        <el-button size="small" @click="applyFormulaTemplate('fraction')">分数</el-button>
        <el-button size="small" @click="applyFormulaTemplate('root')">根号</el-button>
        <el-button size="small" @click="applyFormulaTemplate('plusMinus')">±</el-button>
        <el-button size="small" @click="applyFormulaTemplate('multiply')">×</el-button>
        <el-button size="small" @click="applyFormulaTemplate('divide')">÷</el-button>
      </div>
      <div class="formula-preview">
        <span>预览</span>
        <strong
          v-if="formulaInput.trim()"
          ref="formulaPreviewHost"
          class="math-node"
          :data-latex="formulaInput.trim()"
        />
        <em v-else>输入公式后可在这里预览</em>
      </div>
      <p class="dialog-hint">原始公式与 Tiptap JSON 会随题目保存；纯文本预览继续供搜索和 DOCX 导出使用。</p>
    </div>
    <template #footer>
      <el-button @click="formulaDialogOpen = false">取消</el-button>
      <el-button type="primary" :disabled="!formulaInput.trim()" @click="insertFormula">
        {{ formulaEditing ? '保存修改' : '插入公式' }}
      </el-button>
    </template>
  </el-dialog>
</template>

<style scoped>
.rich-editor {
  position: relative;
  overflow: hidden;
  border: 1px solid var(--tk-editor-border);
  border-radius: var(--tk-radius-sm);
  background: var(--tk-editor-bg);
  transition: border-color var(--tk-dur-fast) ease, box-shadow var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease;
}

.rich-editor:hover {
  border-color: var(--tk-editor-border-hover);
}

.rich-editor.has-context-tools .rich-editor__content {
  padding-right: 48px;
}

.rich-editor__more {
  position: absolute;
  z-index: 3;
  top: 6px;
  right: 6px;
  width: 28px;
  height: 28px;
  display: grid;
  place-items: center;
  border: 1px solid var(--tk-border-base);
  border-radius: var(--tk-radius-xs);
  background: var(--tk-bg-glass);
  box-shadow: var(--tk-shadow-xs);
  color: var(--tk-ink-muted);
  cursor: pointer;
  font-size: 18px;
  line-height: 1;
  opacity: 0;
  pointer-events: none;
  transition: opacity .16s, color .16s, border-color .16s, background .16s;
}

.rich-editor:hover .rich-editor__more,
.rich-editor:focus-within .rich-editor__more,
.rich-editor__more.is-open {
  opacity: 1;
  pointer-events: auto;
}

.rich-editor__more:hover,
.rich-editor__more:focus-visible,
.rich-editor__more.is-open {
  border-color: var(--tk-brand-300);
  outline: none;
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
}

.rich-editor:focus-within {
  border-color: var(--tk-brand-600);
  box-shadow: 0 0 0 3px var(--tk-brand-glow);
}

.rich-editor__toolbar {
  min-height: 38px;
  padding: 0 8px;
  display: flex;
  align-items: center;
  gap: 2px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-sidebar);
}

.rich-editor__toolbar.is-compact { min-height: 36px; }

.rich-editor__toolbar button {
  width: 30px;
  height: 28px;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: var(--tk-radius-xs);
  background: transparent;
  color: var(--tk-ink-muted);
  cursor: pointer;
}

.rich-editor__toolbar button:hover,
.rich-editor__toolbar button.is-active { background: var(--tk-brand-50); color: var(--tk-brand-600); }
.rich-editor__toolbar button.is-active { box-shadow: inset 0 0 0 1px var(--tk-brand-200); }
.rich-editor__divider { width: 1px; height: 18px; margin: 0 5px; background: var(--tk-border-solid); }
.rich-editor__file { display: none; }

.bullet-list-icon { width: 17px; display: grid; gap: 3px; }
.bullet-list-icon i { position: relative; height: 2px; margin-left: 6px; border-radius: 2px; background: currentColor; }
.bullet-list-icon i::before { position: absolute; top: 0; left: -6px; width: 2px; height: 2px; border-radius: 50%; background: currentColor; content: ''; }

.rich-editor__content { padding: 12px 14px; color: var(--tk-ink-primary); font-size: var(--tk-text-base); line-height: 1.75; }
.rich-editor__content :deep(.tiptap) { min-height: inherit; outline: 0; }
.rich-editor__content :deep(.tiptap p) { margin: 0 0 8px; }
.rich-editor__content :deep(.tiptap p:last-child) { margin-bottom: 0; }
.rich-editor__content :deep(.tiptap p.is-editor-empty:first-child::before) { float: left; height: 0; color: var(--tk-ink-subtle); content: attr(data-placeholder); pointer-events: none; }
.rich-editor__content :deep(.tiptap img) { max-width: 100%; height: auto; }
.rich-editor__content :deep(.rich-editor-image-node) {
  position: relative;
  display: inline-block;
  max-width: 100%;
  line-height: 0;
  vertical-align: middle;
}
.rich-editor__content :deep(.rich-editor-image-node > img) { display: block; }
.rich-editor__content :deep(.rich-editor-image-node[data-resource-state='loading']),
.rich-editor__content :deep(.rich-editor-image-node[data-resource-state='error']) {
  min-width: min(140px, 100%);
  min-height: 60px;
}
.rich-editor__content :deep(.rich-editor-image-node[data-resource-state='error'] > img) { visibility: hidden; }
.rich-editor__content :deep(.rich-editor-image-node__status) {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  box-sizing: border-box;
  padding: 8px;
  border: 1px dashed var(--tk-warning);
  border-radius: 4px;
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
  font-size: var(--tk-text-xs);
  line-height: 1.4;
}
.rich-editor__content :deep(.rich-editor-image-node__status[hidden]) { display: none; }
.rich-editor__content :deep(.rich-editor-image-node__status button) {
  padding: 3px 8px;
  border: 1px solid var(--tk-warning-border);
  border-radius: 4px;
  background: var(--tk-bg-surface);
  color: var(--tk-warning);
  cursor: pointer;
  font-size: var(--tk-text-xs);
}
.rich-editor__content :deep(.rich-editor-image-node.is-selected) {
  outline: 2px solid var(--tk-brand-600);
  outline-offset: 2px;
}
.rich-editor__content :deep(.rich-editor-image-node__handle) {
  position: absolute;
  right: -6px;
  bottom: -6px;
  width: 12px;
  height: 12px;
  display: none;
  box-sizing: border-box;
  border: 2px solid #fff;
  border-radius: 3px;
  background: var(--tk-brand-600);
  box-shadow: 0 0 0 1px var(--tk-brand-600);
  cursor: nwse-resize;
  touch-action: none;
  user-select: none;
}
.rich-editor__content :deep(.rich-editor-image-node__size) {
  position: absolute;
  right: 0;
  bottom: 10px;
  display: none;
  padding: 2px 6px;
  border-radius: 4px;
  background: rgb(15 23 42 / 84%);
  color: #fff;
  font-size: 11px;
  line-height: 1.4;
  white-space: nowrap;
}
.rich-editor__content :deep(.rich-editor-image-node.is-selected .rich-editor-image-node__handle),
.rich-editor__content :deep(.rich-editor-image-node.is-selected .rich-editor-image-node__size),
.rich-editor__content :deep(.rich-editor-image-node.is-resizing .rich-editor-image-node__handle),
.rich-editor__content :deep(.rich-editor-image-node.is-resizing .rich-editor-image-node__size) {
  display: block;
}
.rich-editor__content :deep(.tiptap table) { max-width: 100%; border-collapse: collapse; table-layout: fixed; }
.rich-editor__content :deep(.rich-editor-table-node) { position: relative; max-width: 100%; margin: 22px 0 14px; }
.rich-editor__content :deep(.rich-editor-table-node.is-selected > table),
.rich-editor__content :deep(.rich-editor-table-node.is-resizing > table) { outline: 2px solid var(--tk-brand-300); outline-offset: 1px; }
.rich-editor__content :deep(.rich-editor-table-node__controls) { display: none; font-size: var(--tk-text-xs); line-height: 1.4; }
.rich-editor__content :deep(.rich-editor-table-node.is-selected > .rich-editor-table-node__controls),
.rich-editor__content :deep(.rich-editor-table-node.is-resizing > .rich-editor-table-node__controls),
.rich-editor__content :deep(.rich-editor-table-node:focus-within > .rich-editor-table-node__controls) { display: block; }
.rich-editor__content :deep(.rich-editor-table-node__controls button) { touch-action: none; user-select: none; }
.rich-editor__content :deep(.rich-editor-table-node__handle) { position: absolute; z-index: 5; width: 11px; height: 11px; padding: 0; border: 2px solid #fff; border-radius: 2px; background: var(--tk-brand-600); box-shadow: 0 0 0 1px var(--tk-brand-600); cursor: nwse-resize; }
.rich-editor__content :deep(.rich-editor-table-node__column-handle) { position: absolute; top: 0; z-index: 2; width: 7px; padding: 0; border: 0; transform: translateX(-3px); background: transparent; cursor: col-resize; }
.rich-editor__content :deep(.rich-editor-table-node__row-handle) { position: absolute; left: 0; z-index: 3; height: 7px; padding: 0; border: 0; transform: translateY(-3px); background: transparent; cursor: row-resize; }
.rich-editor__content :deep(.rich-editor-table-node__column-handle:hover),
.rich-editor__content :deep(.rich-editor-table-node__row-handle:hover) { background: var(--tk-brand-glow); }
.rich-editor__content :deep(.rich-editor-table-node__toolbar) { position: absolute; left: 0; top: -26px; display: flex; gap: 5px; }
.rich-editor__content :deep(.rich-editor-table-node__toolbar button) { border: 1px solid var(--tk-border-base); border-radius: 5px; background: var(--tk-bg-surface); color: var(--tk-ink-secondary); padding: 2px 7px; cursor: pointer; font-size: var(--tk-text-xs); }
.rich-editor__content :deep(.rich-editor-table-node__size) { position: absolute; right: 0; bottom: -18px; color: var(--tk-ink-muted); font-size: 11px; white-space: nowrap; }
.rich-editor__content :deep(.tiptap td),
.rich-editor__content :deep(.tiptap th) { padding: 5px 8px; border: 1px solid var(--tk-border-strong); vertical-align: top; overflow-wrap: anywhere; }
.rich-editor__content :deep(.tiptap td p:last-child),
.rich-editor__content :deep(.tiptap th p:last-child) { margin-bottom: 0; }
.rich-editor__content :deep(.math-node) {
  display: inline-block;
  min-width: 2px;
  padding: 0 1px;
  border-radius: 3px;
  color: inherit;
  line-height: 1;
  vertical-align: -0.12em;
}
.rich-editor__content :deep(.math-node.is-selected) {
  background: var(--tk-brand-50);
  outline: 1px solid var(--tk-brand-300);
}

.table-settings { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
.table-settings label { display: grid; gap: 8px; color: var(--tk-ink-secondary); font-size: var(--tk-text-sm); }
.dialog-hint { margin: 16px 0 0; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); line-height: 1.6; }
.formula-dialog { display: grid; gap: 12px; }
.formula-dialog > label { color: var(--tk-ink-secondary); font-size: var(--tk-text-sm); font-weight: 600; }
.formula-templates { display: flex; flex-wrap: wrap; gap: 6px; }
.formula-preview { min-height: 64px; padding: 12px 14px; display: grid; gap: 6px; border: 1px solid var(--tk-brand-200); border-radius: var(--tk-radius-sm); background: var(--tk-brand-50); }
.formula-preview span { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.formula-preview strong { color: var(--tk-brand-700); font-family: Cambria Math, STIX Two Math, serif; font-size: 20px; font-weight: 500; }
.formula-preview em { color: var(--tk-ink-subtle); font-size: var(--tk-text-sm); font-style: normal; }
</style>

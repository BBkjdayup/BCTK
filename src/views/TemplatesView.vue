<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { CopyDocument, MoreFilled, Plus, Refresh, RefreshLeft, Upload } from '@element-plus/icons-vue'
import PageHeader from '../components/PageHeader.vue'
import TemplateRegionConfigDialog from '../components/TemplateRegionConfigDialog.vue'
import { backend, isDesktopRuntime } from '../services/backend'
import type { DocxDiagnostic, WordTemplate } from '../types/domain'
import { templateExportAvailability } from '../utils/paperExport'

type TemplateMode = 'list' | 'analyzing' | 'detail'

const mode = ref<TemplateMode>('list')
const loading = ref(false)
const busy = ref(false)
const importing = ref(false)
const restoringBuiltins = ref(false)
const pickingImport = ref(false)
let pageActive = true
const analysisProgress = ref(0)
const importingFileName = ref('')
const templates = ref<WordTemplate[]>([])
const selectedTemplateId = ref<string | null>(null)
const configurationOpen = ref(false)
const desktopAvailable = isDesktopRuntime()
let progressTimer: number | undefined

function requireDesktopTemplateAccess() {
  if (desktopAvailable) return true
  ElMessage.info('浏览器只能查看模板管理界面，不能选择、复制或删除电脑中的模板文件。请在 Windows 桌面版中执行。')
  return false
}

const selectedTemplate = computed(() =>
  templates.value.find((item) => item.id === selectedTemplateId.value) ?? null,
)

const missingBuiltinCount = computed(() => {
  const existing = new Set(templates.value.map((item) => item.builtinKey).filter(Boolean))
  return (['standard_exam', 'classroom_quiz'] as const).filter((key) => !existing.has(key)).length
})

function stopProgress() {
  if (progressTimer !== undefined) {
    window.clearInterval(progressTimer)
    progressTimer = undefined
  }
}

function showList() {
  stopProgress()
  mode.value = 'list'
}

function showDetail(template: WordTemplate) {
  selectedTemplateId.value = template.id
  mode.value = 'detail'
}

function baseName(path: string) {
  return path.split(/[\\/]/).pop() || 'Word 模板.docx'
}

function formatBytes(bytes: number) {
  if (!Number.isFinite(bytes) || bytes < 0) return '未知大小'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`
}

function formatDate(timestamp: number) {
  if (!Number.isFinite(timestamp)) return '未知时间'
  return new Intl.DateTimeFormat('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  }).format(new Date(timestamp))
}

function packageKindLabel(kind: WordTemplate['packageKind']) {
  if (kind === 'document') return 'Word 文档（.docx）'
  if (kind === 'template') return 'Word 模板（.dotx）'
  return '未识别类型'
}

function diagnosticSeverityLabel(severity: DocxDiagnostic['severity']) {
  if (severity === 'error') return '错误'
  if (severity === 'warning') return '警告'
  return '提示'
}

function layoutSummaryText(template: WordTemplate) {
  const summary = template.layoutSummary
  if (!summary) return ''
  const parts = [
    summary.paperLabel,
    summary.orientation === 'landscape' ? '横向' : '竖向',
    summary.columnCount > 1 ? `${summary.columnCount} 栏` : '单栏',
  ]
  if (summary.hasSideSeal) parts.push('密封线')
  return parts.join(' · ')
}

function isLandscapePreview(template: WordTemplate) {
  return template.layoutSummary?.orientation === 'landscape'
}

function isMultiColumnPreview(template: WordTemplate) {
  return (template.layoutSummary?.columnCount ?? 1) > 1
}

function hasSideSealPreview(template: WordTemplate) {
  return Boolean(template.layoutSummary?.hasSideSeal)
}

function analysisLabel(template: WordTemplate) {
  if (!template.fileAvailable) return '文件不可用'
  if (template.analysisStatus === 'failed') return '分析失败'
  if (template.packageKind !== 'document') return '需要转换为 .docx'
  if (!templateCanExport(template)) return '需要配置替换区域'
  if (template.analysisStatus === 'needs_configuration') return '需要配置替换区域'
  if (template.analysisStatus === 'warning') return '分析有警告'
  return '分析完成'
}

function analysisTagType(template: WordTemplate): 'success' | 'warning' | 'danger' | 'info' {
  if (!template.fileAvailable || template.analysisStatus === 'failed') return 'danger'
  if (!templateCanExport(template)
    || template.analysisStatus === 'needs_configuration'
    || template.analysisStatus === 'warning') return 'warning'
  return 'success'
}

function templateCanExport(template: WordTemplate) {
  return templateExportAvailability(template, 'paper_only').usable
}

function openConfiguration(template: WordTemplate) {
  if (!requireDesktopTemplateAccess()) return
  if (!template.fileAvailable) {
    ElMessage.warning('软件管理的模板副本当前不可用，请重新导入原 .docx 文件。')
    return
  }
  if (template.packageKind !== 'document') {
    ElMessage.warning('替换区域配置只支持 .docx 文档，请先在 Word 中将模板另存为 .docx 后重新导入。')
    return
  }
  selectedTemplateId.value = template.id
  configurationOpen.value = true
}

function onTemplateConfigured(template: WordTemplate) {
  const index = templates.value.findIndex((item) => item.id === template.id)
  if (index >= 0) templates.value[index] = template
  selectedTemplateId.value = template.id
  mode.value = 'detail'
}

function errorMessage(error: unknown) {
  if (typeof error === 'object' && error !== null && 'message' in error) {
    const message = (error as { message?: unknown }).message
    if (typeof message === 'string' && message.trim()) return message
  }
  return typeof error === 'string' && error.trim() ? error : '操作没有完成，请稍后重试。'
}

function isDialogCancel(error: unknown) {
  return error === 'cancel' || error === 'close'
}

function diagnosticSummary(diagnostics: DocxDiagnostic[]) {
  const firstError = diagnostics.find((item) => item.severity === 'error')
  return firstError?.message ?? diagnostics[0]?.message ?? '该文件未通过安全性或格式检查，未保存到模板库。'
}

async function copyHash(sha256: string) {
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(sha256)
    } else {
      throw new Error('当前环境不支持剪贴板写入')
    }
    ElMessage.success('SHA-256 摘要已复制')
  } catch (error) {
    ElMessage.error(errorMessage(error))
  }
}

async function loadTemplates(showError = true) {
  loading.value = true
  try {
    templates.value = await backend.listTemplates()
    if (selectedTemplateId.value && !templates.value.some((item) => item.id === selectedTemplateId.value)) {
      selectedTemplateId.value = null
      mode.value = 'list'
    }
  } catch (error) {
    if (showError) ElMessage.error(errorMessage(error))
  } finally {
    loading.value = false
  }
}

async function restoreBuiltinTemplates() {
  if (!requireDesktopTemplateAccess()) return
  if (busy.value || restoringBuiltins.value || pickingImport.value) return
  restoringBuiltins.value = true
  busy.value = true
  try {
    const result = await backend.restoreBuiltinTemplates()
    if (!pageActive) return
    templates.value = result.templates
    if (result.addedCount > 0) {
      ElMessage.success(`已恢复 ${result.addedCount} 套缺失的默认模板。`)
    } else {
      ElMessage.info('内置默认模板（标准考试试卷、课堂小测卷）均已齐全。')
    }
  } catch (error) {
    if (pageActive) ElMessage.error(errorMessage(error))
  } finally {
    restoringBuiltins.value = false
    busy.value = false
  }
}

async function startImport() {
  if (!requireDesktopTemplateAccess()) return
  if (busy.value || pickingImport.value) return

  pickingImport.value = true
  let sourcePath: string | null
  try {
    sourcePath = await backend.pickDocxFile()
  } catch (error) {
    if (pageActive) ElMessage.error(errorMessage(error))
    return
  } finally {
    pickingImport.value = false
  }
  if (!sourcePath || !pageActive) return
  if (!sourcePath.toLocaleLowerCase('en-US').endsWith('.docx')) {
    ElMessage.warning('当前版本只支持导入 .docx 文件。')
    return
  }

  importingFileName.value = baseName(sourcePath)
  analysisProgress.value = 12
  mode.value = 'analyzing'
  importing.value = true
  busy.value = true
  stopProgress()
  progressTimer = window.setInterval(() => {
    analysisProgress.value = Math.min(88, analysisProgress.value + 4)
  }, 280)

  try {
    const result = await backend.importTemplate(sourcePath)
    if (!pageActive) return
    analysisProgress.value = 100
    stopProgress()
    await loadTemplates(false)
    if (!pageActive) return

    if (!result.imported || !result.template) {
      mode.value = 'list'
      ElMessage.error(diagnosticSummary(result.diagnostics))
      return
    }

    selectedTemplateId.value = result.template.id
    mode.value = 'detail'
    const detachedTemplate = result.diagnostics.some((item) => item.code === 'TEMPLATE_ATTACHED_TEMPLATE_REMOVED')
    if (!templateCanExport(result.template)) {
      ElMessage.warning(detachedTemplate
        ? '已解除旧 Word 模板关联并导入，请选择试题内容的放置位置。'
        : '模板已安全导入，请选择试题内容在 Word 中的放置位置。')
      openConfiguration(result.template)
    } else if (result.template.analysisStatus === 'warning') {
      ElMessage.warning(detachedTemplate
        ? '模板已导入，并已解除旧 Word 模板关联；详情见分析诊断。'
        : '模板已导入，请查看分析警告。')
    } else {
      ElMessage.success('模板已导入并由软件统一管理。')
    }
  } catch (error) {
    if (pageActive) {
      mode.value = 'list'
      ElMessage.error(errorMessage(error))
    }
  } finally {
    stopProgress()
    importing.value = false
    busy.value = false
  }
}

async function renameTemplate(template: WordTemplate) {
  if (!requireDesktopTemplateAccess() || busy.value || pickingImport.value) return
  let acquiredBusy = false
  try {
    const result = await ElMessageBox.prompt('请输入新的模板名称。', '重命名模板', {
      inputValue: template.name,
      inputPattern: /\S+/,
      inputErrorMessage: '模板名称不能为空',
      confirmButtonText: '保存',
      cancelButtonText: '取消',
    })
    if (busy.value || !pageActive) return
    busy.value = true
    acquiredBusy = true
    const updated = await backend.renameTemplate(template.id, result.value, template.rowVersion)
    if (!pageActive) return
    const index = templates.value.findIndex((item) => item.id === updated.id)
    if (index >= 0) templates.value[index] = updated
    ElMessage.success('模板名称已更新。')
  } catch (error) {
    if (!isDialogCancel(error) && pageActive) {
      ElMessage.error(errorMessage(error))
      await loadTemplates(false)
    }
  } finally {
    if (acquiredBusy) busy.value = false
  }
}

async function deleteTemplate(template: WordTemplate) {
  if (!requireDesktopTemplateAccess() || busy.value || pickingImport.value) return
  let acquiredBusy = false
  try {
    const builtinTip = template.builtinKey ? '删除后可随时通过顶部“恢复默认模板”重新补回。' : '软件管理目录中的对应副本也会删除。'
    await ElMessageBox.confirm(
      `确定删除模板“${template.name}”吗？${builtinTip}`,
      '删除模板',
      {
        type: 'warning',
        confirmButtonText: '删除',
        cancelButtonText: '取消',
      },
    )
    if (busy.value || !pageActive) return
    busy.value = true
    acquiredBusy = true
    await backend.deleteTemplate(template.id, template.rowVersion)
    if (!pageActive) return
    await loadTemplates(false)
    if (pageActive) ElMessage.success('模板已删除。')
  } catch (error) {
    if (!isDialogCancel(error) && pageActive) {
      ElMessage.error(errorMessage(error))
      await loadTemplates(false)
    }
  } finally {
    if (acquiredBusy) busy.value = false
  }
}

async function setDefault(template: WordTemplate) {
  if (!requireDesktopTemplateAccess()) return
  if (template.isDefault || busy.value || pickingImport.value) return
  if (!templateCanExport(template)) {
    ElMessage.warning('请先配置唯一的题目替换区域，再把模板设为默认。')
    openConfiguration(template)
    return
  }
  try {
    busy.value = true
    await backend.setDefaultTemplate(template.id, template.rowVersion)
    if (!pageActive) return
    await loadTemplates(false)
    if (!pageActive) return
    ElMessage.success(`“${template.name}”已设为默认模板。`)
  } catch (error) {
    if (pageActive) {
      ElMessage.error(errorMessage(error))
      await loadTemplates(false)
    }
  } finally {
    busy.value = false
  }
}

onBeforeRouteLeave(() => {
  if (!busy.value && !pickingImport.value && !configurationOpen.value) return true
  ElMessage.warning('请先完成当前模板操作。')
  return false
})
onMounted(() => loadTemplates())
onBeforeUnmount(() => {
  pageActive = false
  stopProgress()
})
</script>

<template>
  <div class="settings-pane">
    <section v-if="mode === 'list'" class="page-main templates-page" v-loading="loading">
      <div class="surface template-library">
      <div class="template-toolbar">
        <span>共 {{ templates.length }} 个模板</span>
        <div class="template-toolbar__actions">
          <el-button
            :icon="RefreshLeft"
            :loading="restoringBuiltins"
            :disabled="busy || !desktopAvailable"
            @click="restoreBuiltinTemplates"
          >{{ missingBuiltinCount > 0 ? `恢复默认模板（缺 ${missingBuiltinCount}）` : '恢复默认模板' }}</el-button>
          <el-button :icon="Refresh" :loading="loading" @click="loadTemplates()">刷新</el-button>
          <el-button type="primary" :icon="Upload" :loading="importing" :disabled="busy || pickingImport || !desktopAvailable" @click="startImport">导入 .docx</el-button>
        </div>
      </div>

      <div v-if="templates.length" class="template-grid">
        <article
          v-for="template in templates"
          :key="template.id"
          class="surface template-card"
          :class="{ 'is-default': template.isDefault, 'is-unavailable': !template.fileAvailable }"
        >
          <div class="card-badges">
            <el-tag v-if="template.isDefault" size="small">默认</el-tag>
            <el-tag v-if="template.builtinKey" size="small" type="info" effect="plain">系统预置</el-tag>
            <el-tag size="small" :type="analysisTagType(template)">{{ analysisLabel(template) }}</el-tag>
          </div>
          <button type="button" class="template-preview" @click="showDetail(template)">
            <div
              class="mini-page"
              :class="{
                'mini-page--landscape': isLandscapePreview(template),
                'mini-page--seal': hasSideSealPreview(template),
              }"
            >
              <span v-if="hasSideSealPreview(template)" class="mini-seal" aria-hidden="true">
                <span class="mini-seal__text" />
                <span class="mini-seal__dash" />
              </span>
              <div class="mini-body">
                <i class="mini-title" />
                <i class="mini-subtitle" />
                <div v-if="isMultiColumnPreview(template)" class="mini-columns">
                  <div class="mini-col"><i v-for="line in 5" :key="`l-${line}`" /></div>
                  <div class="mini-col mini-col--right"><i v-for="line in 5" :key="`r-${line}`" /></div>
                </div>
                <div v-else class="mini-single">
                  <i v-for="line in 6" :key="line" />
                </div>
              </div>
            </div>
          </button>
          <h3 :title="template.name">{{ template.name }}</h3>
          <p v-if="layoutSummaryText(template)" class="template-layout-line">{{ layoutSummaryText(template) }}</p>
          <p>{{ template.fileName }} · {{ formatBytes(template.fileByteSize) }}</p>
          <p>更新于 {{ formatDate(template.updatedAt) }}</p>
          <div class="template-actions">
            <el-button link type="primary" @click="showDetail(template)">分析详情</el-button>
            <el-button
              link
              type="primary"
              :disabled="busy || !desktopAvailable || !template.fileAvailable"
              @click="openConfiguration(template)"
            >{{ templateCanExport(template) ? '调整区域' : '配置区域' }}</el-button>
            <el-button link type="primary" :disabled="busy || !desktopAvailable" @click="renameTemplate(template)">重命名</el-button>
            <el-dropdown trigger="click" :disabled="busy || !desktopAvailable">
              <el-button link type="primary" :icon="MoreFilled">更多</el-button>
              <template #dropdown>
                <el-dropdown-menu>
                  <el-dropdown-item :disabled="template.isDefault || !templateCanExport(template)" @click="setDefault(template)">设为默认模板</el-dropdown-item>
                  <el-dropdown-item divided @click="deleteTemplate(template)">删除模板</el-dropdown-item>
                </el-dropdown-menu>
              </template>
            </el-dropdown>
          </div>
        </article>

        <button type="button" class="import-card" :disabled="busy || !desktopAvailable" @click="startImport">
          <span><el-icon><Plus /></el-icon></span>
          <strong>导入 Word 模板</strong>
          <small>{{ desktopAvailable ? '仅支持 .docx 文件' : '仅 Windows 桌面版可用' }}</small>
        </button>
      </div>

      <div v-else-if="!loading" class="empty-state">
        <el-empty :image-size="72" description="还没有 Word 模板">
          <div class="empty-actions">
            <el-button type="primary" :icon="RefreshLeft" :loading="restoringBuiltins" :disabled="busy || !desktopAvailable" @click="restoreBuiltinTemplates">恢复默认模板</el-button>
            <el-button :icon="Upload" :loading="importing" :disabled="busy || pickingImport || !desktopAvailable" @click="startImport">导入 .docx</el-button>
          </div>
        </el-empty>
      </div>
      </div>
    </section>

    <section v-else-if="mode === 'analyzing'" class="page-main analyze-page">
      <div class="breadcrumb">模板管理 / 安全导入</div>
      <PageHeader title="正在检查 Word 模板" subtitle="会先检查文件结构和安全风险，再写入模板库。" />
      <div class="surface analysis-stage">
        <div class="word-file-icon"><strong>W</strong><small>DOCX</small></div>
        <h2>{{ importingFileName }}</h2>
        <p>分析过程中不会修改您选择的原文件。</p>
        <div class="analysis-progress">
          <el-progress :percentage="analysisProgress" :stroke-width="8" />
          <span>{{ analysisProgress < 45 ? '正在读取并限制文件大小…' : analysisProgress < 80 ? '正在检查 Word 包结构与安全性…' : '正在识别可替换锚点…' }}</span>
        </div>
      </div>
    </section>

    <section v-else class="page-main detail-page">
      <div class="breadcrumb">模板管理 / 分析详情</div>
      <PageHeader :title="selectedTemplate?.name ?? '模板详情'" subtitle="这里展示软件实际保存的分析结果，不会执行最终 Word 导出。">
        <el-button @click="showList">返回列表</el-button>
        <el-button
          v-if="selectedTemplate"
          :disabled="busy || !desktopAvailable"
          @click="renameTemplate(selectedTemplate)"
        >重命名</el-button>
        <el-button
          v-if="selectedTemplate"
          :type="templateCanExport(selectedTemplate) ? 'default' : 'primary'"
          :disabled="busy || !desktopAvailable || !selectedTemplate.fileAvailable"
          @click="openConfiguration(selectedTemplate)"
        >{{ templateCanExport(selectedTemplate) ? '调整替换区域' : '配置替换区域' }}</el-button>
        <el-button
          v-if="selectedTemplate && !selectedTemplate.isDefault"
          type="primary"
          :disabled="busy || !desktopAvailable || !templateCanExport(selectedTemplate)"
          @click="setDefault(selectedTemplate)"
        >设为默认</el-button>
        <el-button
          v-if="selectedTemplate"
          type="danger"
          plain
          :disabled="busy || !desktopAvailable"
          @click="deleteTemplate(selectedTemplate)"
        >删除</el-button>
      </PageHeader>

      <template v-if="selectedTemplate">
        <el-alert
          v-if="!selectedTemplate.fileAvailable"
          title="软件管理目录中的模板文件缺失或大小不一致，请重新导入。"
          type="error"
          :closable="false"
          show-icon
        />
        <el-alert
          v-else-if="!templateCanExport(selectedTemplate)"
          title="模板已安全保存，但还不能用于导出。点击“配置替换区域”，指定所有试题内容在 Word 中的放置位置。"
          type="warning"
          :closable="false"
          show-icon
        />

        <div class="detail-grid">
          <section class="surface detail-card">
            <h3>文件与版本</h3>
            <dl>
              <div><dt>原始文件名</dt><dd>{{ selectedTemplate.fileName }}</dd></div>
              <div v-if="layoutSummaryText(selectedTemplate)"><dt>页面版式</dt><dd>{{ layoutSummaryText(selectedTemplate) }}</dd></div>
              <div v-if="selectedTemplate.builtinKey"><dt>模板来源</dt><dd><el-tag size="small" type="info" effect="plain">系统预置模板</el-tag></dd></div>
              <div><dt>文件大小</dt><dd>{{ formatBytes(selectedTemplate.fileByteSize) }}</dd></div>
              <div><dt>Word 包类型</dt><dd>{{ packageKindLabel(selectedTemplate.packageKind) }}</dd></div>
              <div><dt>分析状态</dt><dd><el-tag size="small" :type="analysisTagType(selectedTemplate)">{{ analysisLabel(selectedTemplate) }}</el-tag></dd></div>
              <div><dt>分析器版本</dt><dd>{{ selectedTemplate.parserVersion }}</dd></div>
              <div><dt>数据版本</dt><dd>{{ selectedTemplate.rowVersion }}</dd></div>
              <div>
                <dt>SHA-256</dt>
                <dd class="hash-cell">
                  <span class="hash-value" :title="selectedTemplate.fileSha256Hex">{{ selectedTemplate.fileSha256Hex }}</span>
                  <el-button link type="primary" :icon="CopyDocument" @click="copyHash(selectedTemplate.fileSha256Hex)">复制</el-button>
                </dd>
              </div>
            </dl>
          </section>

          <section class="surface detail-card">
            <h3>可替换锚点（{{ selectedTemplate.anchors.length }}）</h3>
            <div v-if="selectedTemplate.anchors.length" class="anchor-list">
              <article v-for="anchor in selectedTemplate.anchors" :key="`${anchor.name}-${anchor.containerSpan.start}`">
                <strong>{{ anchor.name }}</strong>
                <span>{{ anchor.kind === 'content_control' ? 'Word 内容控件' : '整段标记' }}</span>
                <small>{{ anchor.partName }} · 字节 {{ anchor.replacementSpan.start }}–{{ anchor.replacementSpan.end }}</small>
              </article>
            </div>
            <el-empty v-else :image-size="70" description="未识别到锚点" />
          </section>

          <section class="surface detail-card diagnostics-card">
            <h3>分析诊断（{{ selectedTemplate.diagnostics.length }}）</h3>
            <div v-if="selectedTemplate.diagnostics.length" class="diagnostic-list">
              <article v-for="(diagnostic, index) in selectedTemplate.diagnostics" :key="`${diagnostic.code}-${index}`" :class="`is-${diagnostic.severity}`">
                <div><el-tag size="small" :type="diagnostic.severity === 'error' ? 'danger' : diagnostic.severity === 'warning' ? 'warning' : 'info'">{{ diagnosticSeverityLabel(diagnostic.severity) }}</el-tag><strong>{{ diagnostic.code }}</strong></div>
                <p>{{ diagnostic.message }}</p>
                <small v-if="diagnostic.suggestedAction">建议：{{ diagnostic.suggestedAction }}</small>
              </article>
            </div>
            <el-empty v-else :image-size="70" description="没有发现问题" />
          </section>
        </div>
      </template>
    </section>

    <TemplateRegionConfigDialog
      v-model="configurationOpen"
      :template="selectedTemplate"
      @configured="onTemplateConfigured"
    />
  </div>
</template>

<style scoped>
.template-library { display: flex; flex-direction: column; min-height: 0; flex: 1; overflow: auto; }
.template-library > .empty-state { flex: 1; min-height: 240px; }
.empty-actions { display: flex; align-items: center; justify-content: center; gap: 10px; }
.template-toolbar { flex-shrink: 0; }
.settings-pane { display: flex; min-width: 0; min-height: 0; flex: 1; }
.breadcrumb { margin-bottom: 8px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.template-toolbar { min-height: 58px; border-bottom: 1px solid var(--tk-border-subtle); padding: 10px 16px; display: flex; align-items: center; justify-content: space-between; gap: 16px; flex-wrap: wrap; }
.template-toolbar > span { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.template-toolbar__actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.template-toolbar__actions :deep(.el-button + .el-button) { margin-left: 0; }
.templates-page, .analyze-page, .detail-page { display: flex; flex-direction: column; }
.template-grid { padding: 16px; display: grid; grid-template-columns: repeat(auto-fill, minmax(248px, 1fr)); gap: 14px; }
.template-card { position: relative; min-width: 0; padding: 14px; overflow: hidden; }
.template-card.is-default { border-color: var(--tk-brand-600); box-shadow: 0 0 0 1px var(--tk-brand-600), var(--tk-shadow-sm); }
.template-card.is-unavailable { border-color: var(--tk-danger-border); }
.card-badges { position: absolute; z-index: 2; top: 10px; right: 10px; display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 5px; max-width: calc(100% - 20px); }
.template-preview { width: 100%; height: 205px; display: grid; place-items: center; border: 1px solid var(--tk-border-base); border-radius: var(--tk-radius-sm); background: var(--tk-bg-subtle); cursor: pointer; }
.mini-page { position: relative; width: 118px; height: 164px; padding: 22px 14px 16px; display: flex; gap: 6px; border: 1px solid #d8dee8; background: var(--tk-paper-bg); box-shadow: 0 5px 12px rgb(15 23 42 / 14%); }
.mini-page--landscape { width: 172px; height: 122px; padding: 14px 12px 12px 10px; }
.mini-seal { width: 16px; flex: 0 0 16px; display: flex; align-items: stretch; justify-content: space-between; padding-right: 4px; }
.mini-seal__text { width: 4px; border-radius: 2px; background: repeating-linear-gradient(to bottom, #94a3b8 0 6px, transparent 6px 10px); }
.mini-seal__dash { width: 0; border-right: 1px dashed #64748b; }
.mini-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 6px; }
.mini-body i { display: block; height: 4px; border-radius: 1px; background: #d6dce5; }
.mini-body i.mini-title { width: 68%; height: 5px; margin: 0 auto; background: #475569; }
.mini-body i.mini-subtitle { width: 84%; height: 2px; margin: 0 auto 4px; background: #cbd5e1; }
.mini-single { display: flex; flex-direction: column; gap: 7px; }
.mini-columns { flex: 1; display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
.mini-col { display: flex; flex-direction: column; gap: 6px; }
.mini-col--right { padding-left: 7px; border-left: 1px solid #cbd5e1; }
.template-card h3 { margin: 12px 0 4px; overflow: hidden; color: var(--tk-ink-primary); font-size: var(--tk-text-base); text-overflow: ellipsis; white-space: nowrap; }
.template-card p { margin: 3px 0 0; overflow: hidden; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); text-overflow: ellipsis; white-space: nowrap; }
.template-card p.template-layout-line { color: var(--tk-brand-600); font-weight: 500; }
.template-actions { margin-top: 8px; display: flex; align-items: center; gap: 2px; }
.import-card { min-height: 355px; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px; border: 1px dashed var(--tk-border-strong); border-radius: var(--tk-radius-md); background: var(--tk-bg-surface); color: var(--tk-ink-secondary); cursor: pointer; transition: border-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease; }
.import-card:hover { border-color: var(--tk-brand-500); background: var(--tk-bg-hover); color: var(--tk-brand-600); }
.import-card span { width: 46px; height: 46px; margin-bottom: 4px; display: grid; place-items: center; border-radius: 50%; background: var(--tk-brand-50); color: var(--tk-brand-600); font-size: 20px; }
.import-card strong { font-size: var(--tk-text-base); }
.import-card small { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.empty-state { min-height: 480px; display: grid; place-items: center; }
.analysis-stage { min-height: 500px; flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; }
.word-file-icon { width: 72px; height: 84px; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 5px; border: 1px solid var(--tk-brand-200); border-radius: var(--tk-radius-md); background: var(--tk-brand-50); color: var(--tk-brand-600); }
.word-file-icon strong { font-size: 18px; }
.word-file-icon small { font-size: var(--tk-text-xs); }
.analysis-stage h2 { margin: 14px 0 4px; color: var(--tk-ink-primary); font-size: 18px; }
.analysis-stage > p { margin: 0; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.analysis-progress { width: min(520px, 80%); margin-top: 25px; }
.analysis-progress > span { display: block; color: var(--tk-ink-secondary); font-size: var(--tk-text-xs); }
.detail-page > .el-alert { margin-bottom: 14px; }
.detail-grid { display: grid; grid-template-columns: minmax(330px, .8fr) minmax(390px, 1.2fr); gap: 14px; }
.detail-card { padding: 18px; }
.detail-card h3 { margin: 0 0 14px; color: var(--tk-ink-primary); font-size: var(--tk-text-base); }
.detail-card dl { margin: 0; }
.detail-card dl > div { min-height: 40px; display: grid; grid-template-columns: 110px minmax(0, 1fr); align-items: center; border-bottom: 1px solid var(--tk-border-subtle); font-size: var(--tk-text-xs); }
.detail-card dt { color: var(--tk-ink-muted); }
.detail-card dd { min-width: 0; margin: 0; color: var(--tk-ink-primary); font-weight: 600; }
.hash-cell { display: flex; align-items: center; gap: 8px; min-width: 0; }
.hash-value { min-width: 0; flex: 1; overflow: hidden; font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); text-overflow: ellipsis; white-space: nowrap; }
.anchor-list, .diagnostic-list { display: flex; flex-direction: column; gap: 9px; }
.anchor-list article, .diagnostic-list article { padding: 11px 12px; border: 1px solid var(--tk-border-base); border-radius: var(--tk-radius-sm); background: var(--tk-bg-sidebar); }
.anchor-list article { display: grid; grid-template-columns: minmax(120px, 1fr) auto; gap: 5px 12px; }
.anchor-list strong { color: var(--tk-brand-600); font-size: var(--tk-text-sm); }
.anchor-list span { color: var(--tk-ink-secondary); font-size: var(--tk-text-xs); }
.anchor-list small { grid-column: 1 / -1; color: var(--tk-ink-muted); font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); }
.diagnostics-card { grid-column: 1 / -1; }
.diagnostic-list article.is-error { border-color: var(--tk-danger-border); background: var(--tk-danger-soft); }
.diagnostic-list article.is-warning { border-color: var(--tk-warning-border); background: var(--tk-warning-soft); }
.diagnostic-list article > div { display: flex; align-items: center; gap: 8px; }
.diagnostic-list article strong { font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); color: var(--tk-ink-primary); }
.diagnostic-list p { margin: 8px 0 3px; color: var(--tk-ink-secondary); font-size: var(--tk-text-xs); }
.diagnostic-list small { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
@media (max-width: 1280px) { .template-grid { grid-template-columns: repeat(3, minmax(210px, 1fr)); } }
@media (max-width: 980px) { .template-grid { grid-template-columns: repeat(2, minmax(210px, 1fr)); } .detail-grid { grid-template-columns: 1fr; } .diagnostics-card { grid-column: auto; } }
</style>

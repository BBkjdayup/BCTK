<script setup lang="ts">
import { ref } from 'vue'
import { onBeforeRouteLeave } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { QuestionBankExportFormat } from '../types/domain'
import { formatByteSize } from '../utils/formatters'

const appStore = useAppStore()
const desktopAvailable = isDesktopRuntime()
const wordExporting = ref(false)
const excelExporting = ref(false)
onBeforeRouteLeave(() => {
  if (!wordExporting.value && !excelExporting.value) return true
  ElMessage.warning('正在导出题库，请等待导出完成。')
  return false
})

function suggestedQuestionBankExportName(format: QuestionBankExportFormat) {
  const now = new Date()
  const date = [now.getFullYear(), now.getMonth() + 1, now.getDate()]
    .map((value, index) => index === 0 ? String(value) : String(value).padStart(2, '0'))
    .join('-')
  return `TK试题题库_${date}.${format}`
}

async function openQuestionBankExport(path: string, format: QuestionBankExportFormat) {
  let action: 'open' | 'reveal'
  try {
    await ElMessageBox.confirm(
      `${format === 'docx' ? 'Word 题库' : 'Excel 数据'}已完成导出。`,
      '导出成功',
      {
        type: 'success',
        confirmButtonText: '打开文件',
        cancelButtonText: '打开所在位置',
        distinguishCancelAndClose: true,
      },
    )
    action = 'open'
  } catch (reason) {
    if (reason !== 'cancel') return
    action = 'reveal'
  }

  try {
    if (action === 'open') {
      await backend.openExportedFile(path)
    } else {
      await backend.revealExportedFile(path)
    }
  } catch (reason) {
    ElMessage.error(errorMessage(
      reason,
      action === 'open' ? '无法打开导出文件' : '无法在文件资源管理器中定位导出文件',
    ))
  }
}

async function exportQuestionBank(format: QuestionBankExportFormat) {
  if (!desktopAvailable) return
  if (!appStore.databaseHealthy || wordExporting.value || excelExporting.value) return

  const loading = format === 'docx' ? wordExporting : excelExporting
  loading.value = true
  try {
    const suggestedName = suggestedQuestionBankExportName(format)
    const outputPath = format === 'docx'
      ? await backend.pickDocxSavePath(suggestedName)
      : await backend.pickXlsxSavePath(suggestedName)
    if (!outputPath) return

    const result = await backend.exportQuestionBank(format, outputPath)
    ElMessage.success(`已导出 ${result.questionCount} 道题，文件大小 ${formatByteSize(result.outputBytes)}`)
    await openQuestionBankExport(result.outputPath, format)
  } catch (reason) {
    ElMessage.error(errorMessage(reason, format === 'docx' ? 'Word 题库导出失败' : 'Excel 数据导出失败'))
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <section class="surface export-panel">
    <div class="export-panel__head">
      <strong>整库导出</strong>
      <span class="export-panel__badge">支持 Word 与 Excel</span>
    </div>
    <article class="export-row">
      <span class="file-mark file-mark--word" aria-hidden="true">W</span>
      <div class="export-copy"><strong>Word 题库</strong><p>按学科和章节排版，包含题目、答案与解析</p></div>
      <span class="file-format">.docx</span>
      <el-button :loading="wordExporting" :disabled="!desktopAvailable || !appStore.databaseHealthy || excelExporting" @click="exportQuestionBank('docx')">导出 Word</el-button>
    </article>
    <article class="export-row">
      <span class="file-mark file-mark--excel" aria-hidden="true">X</span>
      <div class="export-copy"><strong>Excel 数据</strong><p>每题一行，便于筛选、统计和整理</p></div>
      <span class="file-format">.xlsx</span>
      <el-button :loading="excelExporting" :disabled="!desktopAvailable || !appStore.databaseHealthy || wordExporting" @click="exportQuestionBank('xlsx')">导出 Excel</el-button>
    </article>
  </section>
</template>

<style scoped>
.export-panel { overflow: hidden; }
.export-panel__head { padding: 13px 24px; display: flex; align-items: center; justify-content: space-between; border-bottom: 1px solid var(--tk-border-subtle); background: var(--tk-bg-sidebar); }
.export-panel__head strong { color: var(--tk-ink-primary); font-size: var(--tk-text-sm); font-weight: 600; }
.export-panel__badge { padding: 2px 9px; border-radius: var(--tk-radius-pill); background: var(--tk-bg-subtle); color: var(--tk-ink-muted); font-size: 11px; font-weight: 500; }
.export-row { display: flex; align-items: center; gap: 20px; min-height: 100px; padding: 20px 24px; }
.export-row + .export-row { border-top: 1px solid var(--tk-border-subtle); }
.file-mark { width: 46px; height: 52px; flex-shrink: 0; display: grid; place-items: center; border: 1px solid var(--tk-border-base); border-radius: 10px; background: var(--tk-bg-subtle); color: var(--tk-ink-muted); font-size: 20px; font-weight: 700; }
.file-mark--word { color: var(--tk-brand-600); background: var(--tk-brand-50); border-color: var(--tk-brand-200); }
.file-mark--excel { color: var(--tk-success); background: var(--tk-success-soft); border-color: var(--tk-success-border); }
.export-copy { flex: 1; min-width: 0; }
.export-copy strong { font-size: var(--tk-text-base); color: var(--tk-ink-primary); font-weight: 600; }
.export-copy p { margin: 6px 0 0; font-size: var(--tk-text-xs); color: var(--tk-ink-muted); line-height: 1.65; }
.file-format { color: var(--tk-ink-subtle); font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); margin-right: 12px; }
.export-row > .el-button { width: 110px; }
@media (max-width: 1000px) {
  .export-row { gap: 14px; padding: 20px 18px; }
  .file-format { display: none; }
}
</style>

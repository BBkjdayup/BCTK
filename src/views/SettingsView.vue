<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref } from 'vue'
import { onBeforeRouteLeave, useRouter } from 'vue-router'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Check, CopyDocument, FolderOpened } from '@element-plus/icons-vue'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import { useAppStore } from '../stores/app'
import type { AppSettings, WordTemplate } from '../types/domain'
import { checkAndOfferAppUpdate } from '../services/appUpdateFlow'
import { buildDiagnosticInfoText, resolveDisplayDataRoot } from '../utils/diagnosticInfo'
import { formatDate } from '../utils/formatters'
import {
  listDensity,
  setListDensity,
  setThemePreference,
  themePreference,
  type ListDensity,
  type ThemePreference,
} from '../utils/appearance'
import AutomaticBackupSettingsForm from '../components/AutomaticBackupSettingsForm.vue'
import QuestionBankExportPanel from '../components/QuestionBankExportPanel.vue'

type SettingsPage = 'general' | 'backup' | 'maintenance' | 'about'
const props = withDefaults(defineProps<{ page?: SettingsPage; embedded?: boolean }>(), { page: 'general', embedded: false })
const activePage = computed(() => props.page)
const router = useRouter()
const appStore = useAppStore()
const backupForm = ref<InstanceType<typeof AutomaticBackupSettingsForm> | null>(null)
const editablePage = computed(() => activePage.value !== 'about' && activePage.value !== 'backup')
const loading = ref(false)
const saving = ref(false)
const savedSnapshot = ref('')
const desktopAvailable = isDesktopRuntime()
const updateBusy = ref(false)
const updateStatusCustom = ref('')
const appLogoPath = '/tk-logo.png'
const defaultTemplate = ref<WordTemplate | null>(null)
const templateSummaryLoaded = ref(false)
const availableUpdate = computed(() => appStore.availableUpdate ?? null)
const canOpenDataDir = computed(() => appStore.recoveryCapabilities?.canOpenDataDir ?? true)
const updateButtonLabel = computed(() => (
  availableUpdate.value ? `立即更新至 v${availableUpdate.value.version}` : '检查更新'
))
const updateStatus = computed(() => {
  if (updateStatusCustom.value) return updateStatusCustom.value
  if (desktopAvailable && availableUpdate.value) {
    return `发现新版本 v${availableUpdate.value.version}，可立即下载并安装`
  }
  return '启动后后台下载更新，正常关闭软件时自动安装'
})

const DEFAULT_EXPORT_FILENAME_PATTERN = '{title}_{date}'

const themeOptions: Array<{ value: ThemePreference; label: string }> = [
  { value: 'light', label: '浅色纸白' },
  { value: 'dark', label: '柔暗护眼' },
  { value: 'system', label: '跟随系统' },
]

const densityOptions: Array<{ value: ListDensity; label: string }> = [
  { value: 'comfortable', label: '舒适' },
  { value: 'compact', label: '紧凑' },
]

const filenameTokens: Array<{ token: string; label: string }> = [
  { token: '{title}', label: '试卷标题' },
  { token: '{date}', label: '导出日期' },
]

const themeRadioButtons = ref<Array<HTMLButtonElement | null>>([])
const densityRadioButtons = ref<Array<HTMLButtonElement | null>>([])

/** 遵循 WAI-ARIA radiogroup 规范处理方向键与 Home/End 切换及焦点跟进 */
function handleSegmentedRadioKeydown<T extends string>(
  event: KeyboardEvent,
  options: ReadonlyArray<{ value: T }>,
  currentValue: T,
  onSelect: (value: T) => void,
  buttons: ReadonlyArray<HTMLButtonElement | null | undefined>,
) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  if (!options.length) return
  const currentIndex = Math.max(0, options.findIndex((item) => item.value === currentValue))
  let nextIndex = -1
  if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
    nextIndex = (currentIndex + 1) % options.length
  } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
    nextIndex = (currentIndex - 1 + options.length) % options.length
  } else if (event.key === 'Home') {
    nextIndex = 0
  } else if (event.key === 'End') {
    nextIndex = options.length - 1
  }
  if (nextIndex < 0) return
  event.preventDefault()
  const targetOption = options[nextIndex]
  if (!targetOption) return
  onSelect(targetOption.value)
  void nextTick(() => {
    buttons[nextIndex]?.focus()
  })
}

const form = reactive<AppSettings>({
  defaultExportDirectory: '',
  defaultTemplateId: null,
  exportFilenamePattern: DEFAULT_EXPORT_FILENAME_PATTERN,
  optionalConfirmations: true,
  recentUnusedDays: 90,
  recentAddedDays: 30,
  recentUsedDays: 30,
  recycleRetentionDays: 30,
  recyclePolicy: 'remind_only',
  automaticBackupEnabled: true,
  automaticBackupIntervalDays: 7,
  automaticBackupRetentionCount: 5,
})

const dirty = computed(() => !!savedSnapshot.value && JSON.stringify(form) !== savedSnapshot.value)
const filenameExample = computed(() => {
  const date = formatDate(Date.now()).split('/').join('-')
  return (form.exportFilenamePattern.trim() || DEFAULT_EXPORT_FILENAME_PATTERN)
    .split('{title}').join('教育学期末试卷')
    .split('{date}').join(date)
})

const defaultTemplateLayoutTag = computed(() => {
  const summary = defaultTemplate.value?.layoutSummary
  if (!summary) return ''
  const parts = [
    summary.paperLabel,
    summary.orientation === 'landscape' ? '横向' : '竖向',
    summary.columnCount > 1 ? `${summary.columnCount} 栏` : '单栏',
  ]
  if (summary.hasSideSeal) parts.push('带密封线')
  return parts.join(' · ')
})

const showOpenLogsButton = computed(
  () => desktopAvailable && (!appStore.databaseHealthy || Boolean(appStore.startupLogPath)),
)
const aboutDataRoot = computed(() => resolveDisplayDataRoot({
  desktopAvailable,
  dataRoot: appStore.dataRoot,
  databaseHealthy: appStore.databaseHealthy,
  databaseErrorCode: appStore.databaseErrorCode,
  canOpenDataDir: canOpenDataDir.value,
  loadingFallback: '正在读取…',
  browserFallback: '浏览器演示模式未绑定本地数据目录',
}))

onMounted(() => {
  // “关于软件”页不依赖数据库设置表，避免在数据库异常态误请求 getSettings 触发报错
  if (activePage.value !== 'backup' && activePage.value !== 'about') void loadSettings()
  if (activePage.value === 'general') void loadDefaultTemplateSummary()
})

async function loadDefaultTemplateSummary() {
  if (typeof backend.listTemplates !== 'function') {
    templateSummaryLoaded.value = true
    return
  }
  try {
    const list = await backend.listTemplates()
    defaultTemplate.value = list.find((item) => item.isDefault) ?? null
  } catch {
    defaultTemplate.value = null
  } finally {
    templateSummaryLoaded.value = true
  }
}

async function checkAppUpdateManually() {
  if (!desktopAvailable || updateBusy.value || appStore.checkingUpdate) return
  updateBusy.value = true
  if ('checkingUpdate' in appStore) appStore.checkingUpdate = true
  updateStatusCustom.value = '正在连接更新服务…'
  try {
    const result = await checkAndOfferAppUpdate()
    if (result.outcome === 'current') {
      appStore.setAvailableUpdate?.(null)
      updateStatusCustom.value = `当前 ${appStore.appVersion} 已是最新版本。`
    } else if (result.outcome === 'deferred') {
      if (result.update) appStore.setAvailableUpdate?.(result.update)
      updateStatusCustom.value = `发现 ${result.update?.version ?? '新版本'}，已选择稍后安装。`
    } else if (result.outcome === 'staged') {
      if (result.update) appStore.setAvailableUpdate?.(result.update)
      updateStatusCustom.value = `新版本 ${result.update?.version ?? ''} 已在后台下载，关闭软件时会自动安装。`
    } else {
      if (result.update) appStore.setAvailableUpdate?.(result.update)
      updateStatusCustom.value = '更新已下载，正在启动安装程序。'
    }
  } catch (reason) {
    updateStatusCustom.value = errorMessage(reason, '更新检查失败，请稍后重试')
    ElMessage.error(updateStatusCustom.value)
  } finally {
    updateBusy.value = false
    if ('checkingUpdate' in appStore) appStore.checkingUpdate = false
  }
}

async function loadSettings() {
  loading.value = true
  try {
    Object.assign(form, await backend.getSettings())
    savedSnapshot.value = JSON.stringify(form)
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '设置加载失败'))
  } finally { loading.value = false }
}

async function canLeave() {
  if (activePage.value === 'backup') {
    return backupForm.value ? backupForm.value.canLeave() : true
  }
  if (saving.value) return false
  if (!savedSnapshot.value || !dirty.value) return true
  try {
    await ElMessageBox.confirm('有未保存的设置，离开将放弃这些修改。', '未保存的修改', {
      confirmButtonText: '放弃修改', cancelButtonText: '继续编辑', type: 'warning',
    })
    return true
  } catch { return false }
}
onBeforeRouteLeave(canLeave)
defineExpose({ canLeave })

function isIntegerInRange(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max
}

async function saveSettings() {
  if (activePage.value === 'general' && !form.exportFilenamePattern.trim()) {
    ElMessage.warning('文件命名规则不能为空')
    return
  }
  if (activePage.value === 'maintenance') {
    if (!isIntegerInRange(form.recentAddedDays, 1, 3650)) {
      ElMessage.warning('最近新增天数必须是 1 到 3650 之间的整数')
      return
    }
    if (!isIntegerInRange(form.recentUsedDays, 1, 3650)) {
      ElMessage.warning('最近使用天数必须是 1 到 3650 之间的整数')
      return
    }
    if (!isIntegerInRange(form.recycleRetentionDays, 1, 3650)) {
      ElMessage.warning('回收站参考保留天数必须是 1 到 3650 之间的整数')
      return
    }
  }

  saving.value = true
  try {
    const latest = await backend.getSettings()
    const patch: Partial<AppSettings> = activePage.value === 'general' ? {
      defaultExportDirectory: form.defaultExportDirectory.trim(),
      exportFilenamePattern: form.exportFilenamePattern.trim(),
    } : {
      recentAddedDays: form.recentAddedDays,
      recentUsedDays: form.recentUsedDays,
      recycleRetentionDays: form.recycleRetentionDays,
    }
    const saved = await backend.saveSettings({ ...latest, ...patch })
    Object.assign(form, saved)
    savedSnapshot.value = JSON.stringify(form)
    ElMessage.success(desktopAvailable ? '设置已保存' : '演示设置已保存到浏览器缓存，不会修改电脑中的桌面版设置')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '设置保存失败'))
  } finally {
    saving.value = false
  }
}

function restoreSavedSettings() {
  if (!savedSnapshot.value) return
  Object.assign(form, JSON.parse(savedSnapshot.value) as AppSettings)
  ElMessage.info('已恢复为上次保存的设置')
}

function insertFilenameToken(token: string) {
  const current = form.exportFilenamePattern.trim()
  if (!current) {
    form.exportFilenamePattern = token
    return
  }
  const separator = current.endsWith('_') || current.endsWith('-') || current.endsWith(' ') ? '' : '_'
  form.exportFilenamePattern = `${current}${separator}${token}`
}

function resetFilenamePattern() {
  form.exportFilenamePattern = DEFAULT_EXPORT_FILENAME_PATTERN
}

function clearExportDirectory() {
  form.defaultExportDirectory = ''
}

async function openManagedDirectory(component: 'root' | 'export' | 'logs') {
  if (!desktopAvailable) {
    ElMessage.info('浏览器演示不能打开电脑中的文件夹。请在 Windows 桌面版中查看。')
    return
  }
  if (component === 'root' && !canOpenDataDir.value) return
  try {
    await backend.openDataDirectory(component)
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '无法打开目标目录'))
  }
}

async function chooseExportDirectory() {
  if (!desktopAvailable) {
    ElMessage.info('浏览器演示不能选择电脑中的文件夹。请在 Windows 桌面版中设置真实导出目录。')
    return
  }
  try {
    const result = await backend.pickExportDirectory()
    if (result) form.defaultExportDirectory = result
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '无法打开导出文件夹选择窗口'))
  }
}

async function copyDiagnosticInfo() {
  const text = buildDiagnosticInfoText({
    appVersion: appStore.appVersion,
    desktopAvailable,
    databaseHealthy: appStore.databaseHealthy,
    dataRoot: appStore.dataRoot,
    databaseErrorCode: appStore.databaseErrorCode,
    databaseErrorSummary: appStore.databaseErrorSummary,
    error: appStore.error,
    startupLogPath: appStore.startupLogPath,
    canOpenDataDir: canOpenDataDir.value,
  })
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
    } else {
      throw new Error('当前环境不支持剪贴板写入')
    }
    ElMessage.success('诊断信息已复制到剪贴板')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '复制诊断信息失败'))
  }
}

function navigateTo(path: string) {
  void router?.push(path)
}
</script>

<template>
  <AutomaticBackupSettingsForm v-if="activePage === 'backup'" ref="backupForm" :embedded="embedded" />
  <div v-else class="settings-pane" :class="{ 'settings-pane--embedded': embedded }">
    <main class="page-main settings-page" v-loading="loading">
      <div class="settings-content">
        <template v-if="activePage === 'general'">
          <section class="surface settings-card">
            <div class="card-section-head">
              <strong>外观与显示</strong>
              <span class="instant-badge">即时生效</span>
            </div>
            <div class="setting-row">
              <div class="setting-label">外观主题<small>试卷画布与打印排版恒定保持纸白保真</small></div>
              <div class="tk-segmented" role="radiogroup" aria-label="外观主题">
                <button
                  v-for="(option, index) in themeOptions"
                  :key="option.value"
                  :ref="(el) => { themeRadioButtons[index] = el ? (el as HTMLButtonElement) : null }"
                  type="button"
                  role="radio"
                  :aria-checked="themePreference === option.value"
                  :tabindex="themePreference === option.value ? 0 : -1"
                  class="tk-segmented__item"
                  :class="{ 'is-active': themePreference === option.value }"
                  @click="setThemePreference(option.value)"
                  @keydown="handleSegmentedRadioKeydown($event, themeOptions, themePreference, setThemePreference, themeRadioButtons)"
                >
                  {{ option.label }}
                </button>
              </div>
            </div>
            <div class="setting-row">
              <div class="setting-label">列表显示密度<small>调整题库表格行距，兼顾大屏浏览与信息密度</small></div>
              <div class="tk-segmented" role="radiogroup" aria-label="列表显示密度">
                <button
                  v-for="(option, index) in densityOptions"
                  :key="option.value"
                  :ref="(el) => { densityRadioButtons[index] = el ? (el as HTMLButtonElement) : null }"
                  type="button"
                  role="radio"
                  :aria-checked="listDensity === option.value"
                  :tabindex="listDensity === option.value ? 0 : -1"
                  class="tk-segmented__item"
                  :class="{ 'is-active': listDensity === option.value }"
                  @click="setListDensity(option.value)"
                  @keydown="handleSegmentedRadioKeydown($event, densityOptions, listDensity, setListDensity, densityRadioButtons)"
                >
                  {{ option.label }}
                </button>
              </div>
            </div>
          </section>
          <section class="surface settings-card">
            <div class="card-section-head">
              <strong>导出与文件命名</strong>
              <span class="save-badge" :class="{ 'is-dirty': dirty }">{{ dirty ? '待保存' : '已同步' }}</span>
            </div>
            <div class="setting-row setting-row--start">
              <div class="setting-label">
                <label for="default-export-directory">默认保存路径</label>
                <small>留空时默认使用软件内置导出目录（export/）</small>
              </div>
              <div class="wide-control path-control">
                <div class="path-input-group">
                  <el-input
                    id="default-export-directory"
                    v-model="form.defaultExportDirectory"
                    placeholder="留空则默认使用软件内置导出目录（export/）"
                  />
                  <el-button :disabled="!desktopAvailable" @click="chooseExportDirectory">选择文件夹</el-button>
                </div>
                <div class="path-quick-actions">
                  <el-button link type="primary" :icon="FolderOpened" :disabled="!desktopAvailable" @click="openManagedDirectory('export')">打开导出目录</el-button>
                  <el-button v-if="form.defaultExportDirectory.trim()" link type="info" @click="clearExportDirectory">清空为内置默认</el-button>
                </div>
              </div>
            </div>
            <div class="setting-row setting-row--start">
              <div class="setting-label">
                <label for="export-filename">文件命名规则</label>
                <small>点击下方变量可快速追加到文件名中</small>
              </div>
              <div class="wide-control filename-control">
                <el-input id="export-filename" v-model="form.exportFilenamePattern" placeholder="{title}_{date}" />
                <div class="token-toolbar">
                  <button
                    v-for="item in filenameTokens"
                    :key="item.token"
                    type="button"
                    class="token-chip"
                    @click="insertFilenameToken(item.token)"
                  >
                    <code>{{ item.token }}</code>
                    <span>{{ item.label }}</span>
                  </button>
                  <el-button
                    v-if="form.exportFilenamePattern.trim() !== DEFAULT_EXPORT_FILENAME_PATTERN"
                    link
                    type="primary"
                    @click="resetFilenamePattern"
                  >
                    恢复默认
                  </el-button>
                </div>
                <span class="filename-example">预览：{{ filenameExample }}.docx</span>
              </div>
            </div>
            <div class="setting-row">
              <div class="setting-label">
                默认 Word 模板
                <small>组卷导出时默认选中的试卷版式模板</small>
              </div>
              <div class="default-template-summary">
                <template v-if="defaultTemplate">
                  <div class="default-template-meta">
                    <strong>{{ defaultTemplate.name }}</strong>
                    <span v-if="defaultTemplateLayoutTag" class="template-layout-pill">{{ defaultTemplateLayoutTag }}</span>
                  </div>
                </template>
                <span v-else class="field-hint">{{ templateSummaryLoaded ? '尚未设置默认模板（导出时可手动选择）' : '正在读取…' }}</span>
                <el-button link type="primary" @click="navigateTo('/settings/templates')">前往管理</el-button>
              </div>
            </div>
          </section>
          <QuestionBankExportPanel />
        </template>

        <template v-else-if="activePage === 'maintenance'">
          <section class="surface settings-card">
            <div class="card-section-head">
              <strong>题库活跃度统计窗口</strong>
              <span class="save-badge" :class="{ 'is-dirty': dirty }">{{ dirty ? '待保存' : '已同步' }}</span>
            </div>
            <div class="setting-row">
              <div class="setting-label">最近新增<small>用于“题库统计”按设置口径统计近期新录入题目数量</small></div>
              <div class="number-control"><el-input-number v-model="form.recentAddedDays" :min="1" :max="3650" :precision="0" :step-strictly="true" :value-on-clear="30" controls-position="right" aria-label="最近新增天数" /><span>天内</span></div>
            </div>
            <div class="setting-row">
              <div class="setting-label">最近使用<small>用于“题库统计”按设置口径统计近期组卷出题频次</small></div>
              <div class="number-control"><el-input-number v-model="form.recentUsedDays" :min="1" :max="3650" :precision="0" :step-strictly="true" :value-on-clear="30" controls-position="right" aria-label="最近使用天数" /><span>天内</span></div>
            </div>
          </section>
          <section class="surface settings-card">
            <div class="card-section-head">
              <strong>回收站保留参考</strong>
              <span class="instant-badge">仅作提醒</span>
            </div>
            <div class="setting-row">
              <div class="setting-label">回收站参考保留天数<small>超期题目会在回收站中提示清理，仍需您手动确认</small></div>
              <div class="number-control"><el-input-number v-model="form.recycleRetentionDays" :min="1" :max="3650" :precision="0" :step-strictly="true" :value-on-clear="30" controls-position="right" aria-label="回收站参考保留天数" /><span>天</span></div>
            </div>
            <div class="card-footnote">为防误删，软件绝不会在后台自动永久删除任何题目。</div>
          </section>
          <section class="surface settings-card">
            <div class="card-section-head">
              <strong>维护快捷入口</strong>
              <span class="save-badge">常用工具</span>
            </div>
            <div class="setting-row">
              <div class="setting-label">重复题检查与归并<small>按学科/章节扫描完全重复或高相似题目，一键归并标签并清理冗余</small></div>
              <el-button @click="navigateTo('/duplicate-check')">前往查重</el-button>
            </div>
            <div class="setting-row">
              <div class="setting-label">回收站管理<small>恢复误删题目，或手动彻底清理不再需要的历史试题</small></div>
              <el-button @click="navigateTo('/recycle-bin')">打开回收站</el-button>
            </div>
          </section>
        </template>

        <template v-else>
          <section class="surface settings-card about-card">
            <div class="about-identity"><img :src="appLogoPath" alt="" /><div><h2>TK试题题库</h2><span class="field-hint">版本 {{ appStore.appVersion }}</span></div></div>
            <dl class="directory-list">
              <div><dt>运行模式</dt><dd>{{ desktopAvailable ? 'Windows · 离线使用' : '浏览器演示' }}</dd></div>
              <div><dt>数据状态</dt><dd :class="desktopAvailable && !appStore.databaseHealthy ? 'text-danger' : 'text-success'">{{ desktopAvailable ? (appStore.databaseHealthy ? '数据库正常' : '数据库异常') : '演示数据' }}</dd></div>
              <div>
                <dt>数据目录</dt>
                <dd class="about-path-cell">
                  <span class="about-path-text" :title="aboutDataRoot">{{ aboutDataRoot }}</span>
                  <el-button v-if="desktopAvailable" link type="primary" :icon="FolderOpened" :disabled="!canOpenDataDir" @click="openManagedDirectory('root')">打开目录</el-button>
                  <el-button v-if="showOpenLogsButton" link type="primary" :icon="FolderOpened" @click="openManagedDirectory('logs')">打开日志目录</el-button>
                </dd>
              </div>
            </dl>
            <div class="card-action-row">
              <span class="field-hint" role="status">{{ updateStatus }}</span>
              <div class="setting-inline">
                <el-button :icon="CopyDocument" @click="copyDiagnosticInfo">复制诊断信息</el-button>
                <el-button type="primary" :loading="updateBusy || Boolean(appStore.checkingUpdate)" :disabled="!desktopAvailable" @click="checkAppUpdateManually">{{ updateButtonLabel }}</el-button>
              </div>
            </div>
          </section>
        </template>
      </div>
      <footer v-if="editablePage" class="surface settings-savebar" :class="{ 'is-dirty': dirty }">
        <span class="save-state">{{ dirty ? '有未保存的修改' : activePage === 'maintenance' ? '数据维护配置已保存' : '导出与常规配置已保存' }}</span>
        <div class="setting-inline"><el-button v-if="dirty" :disabled="saving" @click="restoreSavedSettings">撤销修改</el-button><el-button type="primary" :icon="Check" :loading="saving" :disabled="loading || !savedSnapshot || !dirty" @click="saveSettings">保存设置</el-button></div>
      </footer>
    </main>
  </div>
</template>

<style scoped>
.settings-pane { display: flex; min-width: 0; min-height: 0; flex: 1; }
.settings-pane--embedded { height: 100%; }
.settings-pane--embedded .settings-page { padding: 0; }
.settings-pane--embedded .setting-label small { max-width: 240px; }
.settings-pane--embedded .settings-savebar { border-radius: 0; box-shadow: none; }

.settings-page { display: flex; flex-direction: column; gap: 16px; }
.settings-content { display: grid; gap: 16px; align-content: start; max-width: 980px; }
.settings-card { overflow: hidden; }
.card-section-head { padding: 13px 24px; display: flex; align-items: center; justify-content: space-between; border-bottom: 1px solid var(--tk-border-subtle); background: var(--tk-bg-sidebar); }
.card-section-head strong { color: var(--tk-ink-primary); font-size: var(--tk-text-sm); font-weight: 600; }
.instant-badge { padding: 2px 9px; border-radius: var(--tk-radius-pill); background: var(--tk-success-soft); color: var(--tk-success); font-size: 11px; font-weight: 600; }
.save-badge { padding: 2px 9px; border-radius: var(--tk-radius-pill); background: var(--tk-bg-subtle); color: var(--tk-ink-muted); font-size: 11px; font-weight: 500; }
.save-badge.is-dirty { background: var(--tk-warning-soft); color: var(--tk-warning); font-weight: 600; }
.path-control { display: flex; flex-direction: column; gap: 6px; }
.path-input-group { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 8px; }
.path-quick-actions { display: flex; align-items: center; gap: 14px; }
.path-quick-actions :deep(.el-button + .el-button) { margin-left: 0; }
.setting-row { min-height: 76px; margin: 0 24px; padding: 16px 0; display: flex; align-items: center; justify-content: space-between; gap: 32px; }
.setting-row + .setting-row { border-top: 1px solid var(--tk-border-subtle); }
.setting-row > label, .setting-label { flex-shrink: 0; color: var(--tk-ink-primary); font-size: var(--tk-text-base); font-weight: 500; }
.setting-label > label { color: inherit; font-weight: inherit; }
.setting-label small { display: block; margin-top: 5px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); font-weight: 400; line-height: 1.5; }
.setting-row--start { align-items: flex-start; }
.setting-row--start > label, .setting-row--start > .setting-label { padding-top: 4px; }
.wide-control { width: min(62%, 560px); }
.filename-control { display: flex; flex-direction: column; gap: 8px; }
.token-toolbar { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.token-chip { display: inline-flex; align-items: center; gap: 6px; padding: 3px 9px; border: 1px solid var(--tk-border-base); border-radius: var(--tk-radius-pill); background: var(--tk-bg-subtle); color: var(--tk-ink-secondary); font-size: var(--tk-text-xs); cursor: pointer; transition: border-color var(--tk-dur-fast) ease, background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease; }
.token-chip:hover { border-color: var(--tk-brand-400); background: var(--tk-brand-50); color: var(--tk-brand-600); }
.token-chip code { font-family: var(--tk-font-mono); font-size: 11px; font-weight: 600; color: var(--tk-brand-600); }
.filename-example { padding: 9px 12px; background: var(--tk-bg-subtle); border-radius: var(--tk-radius-sm); color: var(--tk-ink-secondary); font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); overflow-wrap: anywhere; }
.default-template-summary { display: flex; align-items: center; justify-content: flex-end; gap: 14px; flex-wrap: wrap; min-width: 0; }
.default-template-meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.default-template-meta strong { color: var(--tk-ink-primary); font-size: var(--tk-text-sm); font-weight: 600; }
.template-layout-pill { padding: 2px 8px; border-radius: var(--tk-radius-pill); background: var(--tk-brand-50); color: var(--tk-brand-600); font-size: 11px; font-weight: 500; }
.field-hint { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); line-height: 1.6; }
.number-control { display: flex; align-items: center; gap: 12px; color: var(--tk-ink-muted); font-size: var(--tk-text-sm); }
.number-control :deep(.el-input-number) { width: 140px; }
.number-control > span { min-width: 44px; }
.setting-inline { display: flex; align-items: center; gap: 10px; }
.setting-inline :deep(.el-button + .el-button) { margin-left: 0; }
.card-footnote { padding: 14px 24px; border-top: 1px solid var(--tk-border-subtle); background: var(--tk-bg-sidebar); color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.settings-savebar { position: sticky; bottom: 0; margin-top: 4px; max-width: 980px; padding: 12px 20px; display: flex; align-items: center; justify-content: space-between; gap: 16px; flex-shrink: 0; transition: border-color var(--tk-dur-fast) ease, box-shadow var(--tk-dur-fast) ease; }
.settings-savebar.is-dirty { border-color: var(--tk-brand-300); box-shadow: var(--tk-shadow-md); }
.save-state { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.settings-savebar.is-dirty .save-state { color: var(--tk-brand-600); font-weight: 600; }
.directory-list { margin: 0; padding: 4px 24px; }
.directory-list > div { min-height: 56px; display: flex; align-items: center; justify-content: space-between; gap: 20px; border-bottom: 1px solid var(--tk-border-subtle); font-size: var(--tk-text-sm); }
.directory-list > div:last-child { border-bottom: 0; }
.directory-list dt { color: var(--tk-ink-muted); flex-shrink: 0; }
.directory-list dd { margin: 0; color: var(--tk-ink-primary); font-weight: 500; overflow-wrap: anywhere; }
.directory-list dd.text-danger { color: var(--tk-danger); }
.directory-list dd.text-success { color: var(--tk-success); }
.directory-list dd.text-warning { color: var(--tk-warning); }
.about-path-cell { display: flex; align-items: center; justify-content: flex-end; gap: 12px; min-width: 0; }
.about-path-text { font-family: var(--tk-font-mono); font-size: var(--tk-text-xs); color: var(--tk-ink-secondary); overflow-wrap: anywhere; text-align: right; }
.card-action-row { padding: 18px 24px; display: flex; align-items: center; justify-content: space-between; gap: 20px; border-top: 1px solid var(--tk-border-subtle); }
.about-identity { padding: 28px 24px; display: flex; align-items: center; gap: 18px; border-bottom: 1px solid var(--tk-border-subtle); }
.about-identity img { width: 56px; height: 56px; object-fit: contain; }
.about-identity h2 { margin: 0 0 6px; color: var(--tk-ink-primary); font-size: 20px; font-weight: 700; }
@media (max-width: 1000px) {
  .setting-row { gap: 20px; margin: 0 18px; flex-wrap: wrap; }
  .setting-label small { max-width: 240px; }
  .wide-control { width: 100%; }
  .card-action-row { flex-wrap: wrap; }
}
</style>

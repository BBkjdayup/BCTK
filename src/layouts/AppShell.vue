<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { ElMessage } from 'element-plus'
import {
  Minus,
  FullScreen,
  Close,
  Collection,
  EditPen,
  DocumentAdd,
  Files,
  Iphone,
  DataAnalysis,
  Setting,
  Sunny,
  Moon,
} from '@element-plus/icons-vue'
import { useAppStore } from '../stores/app'
import { errorMessage } from '../services/errors'
import { isDesktopRuntime } from '../services/backend'
import { suppressUnconfiguredContextMenu } from '../utils/contextMenuGuard'
import { usePaperStore } from '../stores/paper'
import { canCloseApplication, registerCloseGuard } from '../services/closeProtection'
import { isAppUpdateInstalling } from '../services/appUpdater'
import { checkAndOfferAppUpdate, installStagedAppUpdateOnClose } from '../services/appUpdateFlow'
import { resolvedTheme, toggleResolvedTheme } from '../utils/appearance'
import StartupLoading from '../components/StartupLoading.vue'
import DatabaseUnavailablePanel from '../components/DatabaseUnavailablePanel.vue'
import DatabaseRecoveryDialog from '../components/DatabaseRecoveryDialog.vue'
import RouteErrorBoundary from '../components/RouteErrorBoundary.vue'

const route = useRoute()
const router = useRouter()
const appStore = useAppStore()
const paperStore = usePaperStore()
let unlistenClose: (() => void) | undefined
let shellActive = true
let closing = false
const removePaperGuard = registerCloseGuard(() => paperStore.prepareToClose(), 100)

async function completeSafeClose() {
  if (isAppUpdateInstalling()) return
  if (!(await canCloseApplication())) return
  if (await installStagedAppUpdateOnClose()) return
  if (isAppUpdateInstalling()) return
  await getCurrentWindow().destroy()
}

function warnBeforeClose(event: BeforeUnloadEvent) {
  if (!paperStore.isDirty && !paperStore.saving) return
  event.preventDefault()
  event.returnValue = ''
}

async function restorePaper() {
  try {
    if (await paperStore.recoverPaper()) await router.push('/papers')
  } catch (reason) { ElMessage.error(errorMessage(reason, '恢复试卷失败')) }
}

async function discardRecovery() {
  try { await paperStore.discardPendingRecovery() }
  catch (reason) { ElMessage.error(errorMessage(reason, '丢弃草稿失败，草稿仍保留')) }
}
const firstSubjectName = ref('')
const creatingSubject = ref(false)
const skipOnboarding = ref(false)
const localCheckingUpdate = ref(false)
const retryingDatabase = ref(false)
const navResetNonce = ref(0)
let hasAutoOpenedDiagnostic = false
// 只要在正常就绪态下已存在初始化完成的工作区，或恢复健康时当前已位于小程序管理/系统设置页，就永久跳过欢迎引导页；
// 防止删除最后一个空学科，或空库从降级态恢复健康瞬间覆盖当前正在操作的小程序管理/系统设置页面。
watch(
  () => [appStore.loading, appStore.databaseHealthy, appStore.initialized, route.path] as const,
  ([loading, healthy, initialized, currentPath]) => {
    if (loading) return
    if (healthy && initialized) {
      skipOnboarding.value = true
      return
    }
    if (
      healthy
      && !initialized
      && (currentPath === '/mini-program' || currentPath === '/settings' || currentPath.startsWith('/settings/'))
    ) {
      skipOnboarding.value = true
    }
  },
  { immediate: true },
)
// 首次进入数据库异常态时自动弹出一次可关闭的诊断弹窗（若慢启动页已主动点开检查更新则跳过叠弹）；恢复健康后复位并自动关闭
watch(
  () => [appStore.loading, appStore.databaseHealthy, appStore.checkingUpdate] as const,
  ([loading, healthy, checkingUpdate]) => {
    if (!loading && !healthy) {
      if (checkingUpdate) {
        hasAutoOpenedDiagnostic = true
      } else if (!hasAutoOpenedDiagnostic) {
        hasAutoOpenedDiagnostic = true
        appStore.openDiagnosticDialog?.()
      }
    } else if (!loading && healthy) {
      hasAutoOpenedDiagnostic = false
      appStore.closeDiagnosticDialog?.()
    }
  },
  { immediate: true },
)
const desktopAvailable = isDesktopRuntime()
const appLogoPath = '/tk-logo.png'
const databaseAlertSummary = computed(
  () => appStore.databaseErrorSummary || '本地题库暂时无法打开，原数据已受保护不会丢失',
)
const canRetryDatabase = computed(() => appStore.recoveryCapabilities?.canRetry ?? true)
const updateBusy = computed(() => localCheckingUpdate.value || Boolean(appStore.checkingUpdate))
const statusClickable = computed(() => desktopAvailable && !appStore.loading && !appStore.databaseHealthy)
const routeResetKey = computed(() => `${route.fullPath ?? route.path}::${navResetNonce.value}`)
const routeBlockedByDatabase = computed(() => {
  if (appStore.databaseHealthy) return false
  const path = route.path
  // 兼容单测未提供完整 route.meta / route.matched 的轻量路由 mock
  if (path === '/mini-program' || path === '/settings' || path.startsWith('/settings/')) {
    return false
  }
  const access = route.meta?.databaseAccess
  if (access === 'none' || access === 'rescue' || access === 'partial') {
    return false
  }
  if (Array.isArray(route.matched) && route.matched.some((record) => record.meta?.databaseAccess === 'partial')) {
    return false
  }
  return true
})

const navItems = [
  { label: '题库管理', path: '/questions', icon: Collection, matches: ['/questions', '/duplicate-check', '/recycle-bin', '/taxonomy', '/tags', '/question-types'] },
  { label: '题目录入', path: '/questions/new', icon: EditPen, matches: ['/questions/new', '/questions/document', '/word-import'] },
  { label: '选题组卷', path: '/papers', icon: DocumentAdd, matches: ['/papers'] },
  { label: '历史试卷', path: '/history', icon: Files, matches: ['/history'] },
  { label: '小程序管理', path: '/mini-program', icon: Iphone, matches: ['/mini-program'] },
  { label: '题库统计', path: '/statistics', icon: DataAnalysis, matches: ['/statistics'] },
  { label: '系统设置', path: '/settings', icon: Setting, footer: true, matches: ['/settings'] },
]

const primaryNavItems = navItems.filter((item) => !item.footer)
const footerNavItems = navItems.filter((item) => item.footer)

const activePath = computed(() => {
  const path = route.path
  const exactMatch = navItems.find((item) => item.matches.includes(path))
  if (exactMatch) return exactMatch.path
  return navItems.find((item) => item.matches.some((match) => path.startsWith(`${match}/`)))?.path
})

const activeSectionTitle = computed(() => {
  const path = route.path
  if (path === '/questions/document') return '文档式批量录入'
  if (path === '/word-import') return 'Word / Excel 批量导入'
  if (path === '/duplicate-check') return '重复题检查'
  if (path === '/taxonomy') return '学科与章节管理'
  if (path === '/tags') return '标签管理'
  if (path === '/question-types') return '题型管理'
  if (path === '/recycle-bin') return '回收站'
  if (path === '/settings/general') return '系统设置 · 常规与导出'
  if (path === '/settings/templates') return '系统设置 · 模板管理'
  if (path === '/settings/backup') return '系统设置 · 备份与存储'
  if (path === '/settings/maintenance') return '系统设置 · 数据维护'
  if (path === '/settings/about') return '系统设置 · 关于软件'
  return navItems.find((item) => item.path === activePath.value)?.label ?? '题库管理'
})

const desktopModeLabel = computed(() => {
  if (!desktopAvailable) return '浏览器演示模式'
  if (appStore.loading) return '正在准备题库'
  if (!appStore.databaseHealthy) return '数据库异常'
  return '免费离线版'
})

const statusTone = computed(() => {
  if (!desktopAvailable) return 'is-demo'
  if (appStore.loading) return 'is-loading'
  if (!appStore.databaseHealthy) return 'is-error'
  return 'is-ok'
})

onMounted(async () => {
  window.addEventListener('contextmenu', suppressUnconfiguredContextMenu)
  window.addEventListener('beforeunload', warnBeforeClose)
  if (desktopAvailable) {
    try {
      const remove = await getCurrentWindow().onCloseRequested(async (event) => {
        event.preventDefault()
        if (closing) return
        closing = true
        try {
          await completeSafeClose()
        } catch (reason) { ElMessage.error(errorMessage(reason, '关闭前保存失败，窗口保持打开')) }
        finally { closing = false }
      })
      if (shellActive) unlistenClose = remove
      else remove()
    } catch (reason) { ElMessage.error(errorMessage(reason, '关闭保护未能启动，请先保存再退出')) }
  }
})

onBeforeUnmount(() => {
  shellActive = false
  unlistenClose?.()
  removePaperGuard()
  window.removeEventListener('beforeunload', warnBeforeClose)
  window.removeEventListener('contextmenu', suppressUnconfiguredContextMenu)
})

async function minimize() {
  if (desktopAvailable) await getCurrentWindow().minimize()
}

async function toggleMaximize() {
  if (desktopAvailable) await getCurrentWindow().toggleMaximize()
}

async function closeWindow() {
  if (!desktopAvailable || closing) return
  closing = true
  try {
    await completeSafeClose()
  } catch (reason) { ElMessage.error(errorMessage(reason, '关闭前保存失败，窗口保持打开')) }
  finally { closing = false }
}

async function navigateTo(path: string) {
  if (appStore.loading) return
  if (!appStore.initialized && !skipOnboarding.value) {
    skipOnboarding.value = true
  }
  const prevFullPath = route.fullPath ?? route.path
  try {
    await router.push(path)
  } finally {
    // 若重定向或同页重按后仍落在原路由（如 /settings/general 点击 /settings），递增计数器以复位错误边界
    if ((route.fullPath ?? route.path) === prevFullPath) {
      navResetNonce.value += 1
    }
  }
}

function openDiagnosticDialog() {
  appStore.openDiagnosticDialog?.()
}

async function handleBannerCheckUpdate() {
  if (!desktopAvailable || updateBusy.value) return
  localCheckingUpdate.value = true
  if ('checkingUpdate' in appStore) appStore.checkingUpdate = true
  try {
    const result = await checkAndOfferAppUpdate()
    if (result.outcome === 'current') {
      appStore.setAvailableUpdate?.(null)
    } else if (result.update) {
      appStore.setAvailableUpdate?.(result.update)
    }
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '更新检查失败，请稍后重试'))
  } finally {
    localCheckingUpdate.value = false
    if ('checkingUpdate' in appStore) appStore.checkingUpdate = false
  }
}

async function handleBannerRetryDatabase() {
  if (!canRetryDatabase.value || Boolean(appStore.retrying) || retryingDatabase.value) return
  retryingDatabase.value = true
  try {
    await appStore.retryDatabase()
  } finally {
    retryingDatabase.value = false
  }
}

async function createFirstSubject() {
  if (!firstSubjectName.value.trim()) {
    ElMessage.warning('请先填写一个学科名称')
    return
  }
  creatingSubject.value = true
  try {
    await appStore.createInitialSubject(firstSubjectName.value)
    ElMessage.success('首个学科已创建，现在可以录入或导入题目')
  } catch (reason) {
    ElMessage.error(errorMessage(reason, '创建学科失败'))
  } finally {
    creatingSubject.value = false
  }
}
</script>

<template>
  <div class="shell" :class="{ 'is-browser-preview': !desktopAvailable }">
    <header class="titlebar" data-tauri-drag-region>
      <div class="titlebar__brand" data-tauri-drag-region>
        <img class="app-logo" :src="appLogoPath" alt="" />
        <span class="titlebar__name">TK试题题库</span>
        <span class="titlebar__version">v{{ appStore.appVersion }} · {{ desktopAvailable ? 'Windows 桌面版' : '浏览器界面演示' }}</span>
        <span class="titlebar__divider" aria-hidden="true">/</span>
        <span class="titlebar__section">{{ activeSectionTitle }}</span>
      </div>

      <div class="titlebar__right">
        <button
          v-if="statusClickable"
          type="button"
          class="topnav__status topnav__status--interactive"
          :class="statusTone"
          title="点击打开题库异常诊断与修复"
          @click="openDiagnosticDialog"
        >
          <span class="status-dot" />
          <span>{{ desktopModeLabel }}</span>
        </button>
        <div v-else class="topnav__status" :class="statusTone">
          <span class="status-dot" />
          <span>{{ desktopModeLabel }}</span>
        </div>
        <button
          type="button"
          class="titlebar__theme-toggle"
          :title="resolvedTheme === 'dark' ? '切换为浅色主题' : '切换为柔暗护眼主题'"
          :aria-label="resolvedTheme === 'dark' ? '切换为浅色主题' : '切换为柔暗护眼主题'"
          @click="toggleResolvedTheme"
        >
          <el-icon><Sunny v-if="resolvedTheme === 'dark'" /><Moon v-else /></el-icon>
        </button>
        <div v-if="desktopAvailable" class="titlebar__controls">
          <button aria-label="最小化" title="最小化" @click="minimize"><el-icon><Minus /></el-icon></button>
          <button aria-label="最大化或还原" title="最大化或还原" @click="toggleMaximize"><el-icon><FullScreen /></el-icon></button>
          <button class="titlebar__close" aria-label="关闭" title="关闭" @click="closeWindow"><el-icon><Close /></el-icon></button>
        </div>
      </div>
    </header>

    <div v-if="!desktopAvailable" class="browser-preview-banner" role="status" aria-live="polite">
      <strong>浏览器界面演示</strong>
      <span>不会读写真实文件；Word / Excel 导入、模板导入、备份恢复、目录选择和数据迁移只能在桌面版执行。</span>
    </div>

    <div v-if="!appStore.loading && !appStore.databaseHealthy" class="database-alert-banner" role="alert">
      <div class="database-alert-banner__message">
        <strong class="database-alert-banner__badge">题库异常</strong>
        <span>{{ databaseAlertSummary }}</span>
      </div>
      <div class="database-alert-banner__actions">
        <el-button
          v-if="desktopAvailable"
          size="small"
          type="primary"
          :loading="updateBusy"
          @click="handleBannerCheckUpdate"
        >
          {{ appStore.availableUpdate ? `立即更新 v${appStore.availableUpdate.version}` : '检查更新' }}
        </el-button>
        <el-button
          v-if="canRetryDatabase"
          size="small"
          :loading="Boolean(appStore.retrying) || retryingDatabase"
          @click="handleBannerRetryDatabase"
        >
          重新加载
        </el-button>
        <el-button size="small" @click="openDiagnosticDialog">查看详情与修复</el-button>
      </div>
    </div>

    <div v-if="paperStore.recoveryError" class="browser-preview-banner" role="alert">{{ paperStore.recoveryError }}</div>

    <DatabaseRecoveryDialog />

    <el-dialog :model-value="Boolean(paperStore.pendingRecovery)" title="恢复上次试卷" width="560px"
      :show-close="false" :close-on-click-modal="false" :close-on-press-escape="false">
      <div v-if="paperStore.pendingRecovery" class="recovery-dialog-body">
        <strong>发现上次未保存的试卷“{{ paperStore.pendingRecovery.paper.title || '未命名试卷' }}”</strong>
        <p>恢复后可继续编辑，并另存为草稿或历史试卷。</p>
      </div>
      <template #footer>
        <el-button :disabled="paperStore.transitioning" @click="discardRecovery">丢弃草稿</el-button>
        <el-button type="primary" :loading="paperStore.transitioning" @click="restorePaper">恢复试卷</el-button>
      </template>
    </el-dialog>

    <div class="shell__body">
      <nav class="app-rail topnav" aria-label="主功能导航">
        <div class="app-rail__group topnav__items">
          <button
            v-for="item in primaryNavItems"
            :key="item.path"
            type="button"
            class="topnav__item"
            :class="{ 'is-active': activePath === item.path }"
            :disabled="appStore.loading"
            :title="item.label"
            :aria-current="activePath === item.path ? 'page' : undefined"
            @click="navigateTo(item.path)"
          >
            <span class="topnav__icon"><el-icon><component :is="item.icon" /></el-icon></span>
            <span class="topnav__label">{{ item.label }}</span>
          </button>
        </div>

        <div class="app-rail__footer">
          <button
            v-for="item in footerNavItems"
            :key="item.path"
            type="button"
            class="topnav__item"
            :class="{ 'is-active': activePath === item.path }"
            :disabled="appStore.loading"
            :title="item.label"
            :aria-current="activePath === item.path ? 'page' : undefined"
            @click="navigateTo(item.path)"
          >
            <span class="topnav__icon"><el-icon><component :is="item.icon" /></el-icon></span>
            <span class="topnav__label">{{ item.label }}</span>
          </button>
        </div>
      </nav>

      <main class="shell__content">
        <div v-if="appStore.loading" class="shell-loading">
          <StartupLoading />
        </div>
        <div v-else-if="appStore.databaseHealthy && !appStore.initialized && !skipOnboarding" class="onboarding">
          <section class="onboarding__card surface">
            <div class="onboarding__badge">
              <img class="onboarding__logo" :src="appLogoPath" alt="" />
            </div>
            <h1>欢迎使用 TK试题题库</h1>
            <p v-if="desktopAvailable">软件已完成本地数据库和数据目录初始化。创建第一个学科后，就可以开始录题、导入 Word 和组卷。</p>
            <p v-else>这是浏览器界面演示。可以浏览和体验题库界面，但不会读取 Word、写入备份或迁移电脑中的真实文件。</p>
            <div class="onboarding__steps">
              <div><strong>1</strong><span>创建学科</span><small>例如教育学、语文或数学</small></div>
              <div><strong>2</strong><span>录入或导入</span><small>支持单题精编、文档与 .docx</small></div>
              <div><strong>3</strong><span>选题并导出</span><small>组卷排版后生成 Word 文件</small></div>
            </div>
            <div class="onboarding__form">
              <el-input v-model="firstSubjectName" size="large" placeholder="请输入第一个学科名称" @keyup.enter="createFirstSubject" />
              <el-button type="primary" size="large" :loading="creatingSubject" @click="createFirstSubject">创建并进入题库</el-button>
            </div>
            <button type="button" class="onboarding__skip" @click="skipOnboarding = true; router.push('/questions')">暂时跳过，先看看空题库</button>
          </section>
        </div>
        <RouteErrorBoundary v-else :reset-key="routeResetKey">
          <DatabaseUnavailablePanel v-if="routeBlockedByDatabase" />
          <router-view v-else />
        </RouteErrorBoundary>
      </main>
    </div>
  </div>
</template>

<style scoped>
.shell {
  height: 100%;
  display: flex;
  flex-direction: column;
  background: var(--tk-bg-canvas);
}

.titlebar {
  flex: 0 0 var(--tk-titlebar-height);
  height: var(--tk-titlebar-height);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border-bottom: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-surface);
  color: var(--tk-ink-secondary);
  user-select: none;
}

.titlebar__brand {
  height: 100%;
  min-width: 0;
  padding-left: 16px;
  display: flex;
  align-items: center;
  gap: 9px;
  font-size: var(--tk-text-sm);
}

.app-logo {
  width: 22px;
  height: 22px;
  display: block;
  object-fit: contain;
  border-radius: 5px;
}

.titlebar__name {
  color: var(--tk-ink-primary);
  font-weight: 700;
  letter-spacing: -0.01em;
  white-space: nowrap;
}

.titlebar__version {
  padding: 2px 8px;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  font-weight: 500;
  white-space: nowrap;
}

.titlebar__divider {
  color: var(--tk-border-strong);
  font-size: var(--tk-text-xs);
}

.titlebar__section {
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.titlebar__right {
  height: 100%;
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.topnav__status {
  height: 26px;
  padding: 0 10px;
  display: inline-flex;
  align-items: center;
  gap: 7px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-pill);
  background: var(--tk-bg-subtle);
  color: var(--tk-ink-secondary);
  font-size: var(--tk-text-xs);
  font-weight: 500;
  white-space: nowrap;
}

.topnav__status--interactive {
  cursor: pointer;
  transition:
    background-color var(--tk-dur-fast) var(--tk-ease-out),
    border-color var(--tk-dur-fast) var(--tk-ease-out),
    color var(--tk-dur-fast) var(--tk-ease-out);
}

.topnav__status--interactive:hover {
  border-color: var(--tk-danger-border);
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
}

.topnav__status.is-demo .status-dot {
  background: var(--tk-warning);
  box-shadow: 0 0 0 3px var(--tk-warning-soft);
}

.topnav__status.is-error .status-dot {
  background: var(--tk-danger);
  box-shadow: 0 0 0 3px var(--tk-danger-soft);
}

.topnav__status.is-loading .status-dot {
  background: var(--tk-brand-600);
  box-shadow: 0 0 0 3px var(--tk-brand-50);
}

.titlebar__theme-toggle {
  width: 30px;
  height: 30px;
  margin-right: 6px;
  display: grid;
  place-items: center;
  border: 1px solid transparent;
  border-radius: var(--tk-radius-sm);
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: 16px;
  transition:
    background-color var(--tk-dur-fast) var(--tk-ease-out),
    color var(--tk-dur-fast) var(--tk-ease-out),
    border-color var(--tk-dur-fast) var(--tk-ease-out);
}

.titlebar__theme-toggle:hover {
  border-color: var(--tk-border-subtle);
  background: var(--tk-bg-hover);
  color: var(--tk-brand-600);
}

.titlebar__controls {
  height: 100%;
  display: flex;
}

.titlebar__controls button {
  width: 44px;
  height: 100%;
  display: grid;
  place-items: center;
  border: 0;
  background: transparent;
  color: var(--tk-ink-muted);
  transition: background-color var(--tk-dur-fast) ease, color var(--tk-dur-fast) ease;
}

.titlebar__controls button:hover {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.titlebar__controls .titlebar__close:hover {
  background: #e11d48;
  color: #ffffff;
}

.browser-preview-banner {
  flex: 0 0 auto;
  min-height: 36px;
  padding: 6px 18px;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  border-bottom: 1px solid var(--tk-warning-border);
  background: var(--tk-warning-soft);
  color: var(--tk-warning);
  font-size: var(--tk-text-xs);
  line-height: 1.5;
  text-align: center;
}

.browser-preview-banner strong {
  flex: 0 0 auto;
  padding: 2px 8px;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-warning-badge-bg);
  color: var(--tk-warning-badge-ink);
  font-weight: 600;
}

.database-alert-banner {
  flex: 0 0 auto;
  min-height: 40px;
  padding: 6px 18px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 10px 16px;
  border-bottom: 1px solid var(--tk-danger-border);
  background: var(--tk-danger-soft);
  color: var(--tk-danger);
  font-size: var(--tk-text-xs);
  line-height: 1.5;
}

.database-alert-banner__message {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  flex: 1 1 320px;
}

.database-alert-banner__badge {
  flex: 0 0 auto;
  padding: 2px 8px;
  border-radius: var(--tk-radius-pill);
  background: var(--tk-danger-btn);
  color: var(--tk-ink-inverse);
  font-weight: 600;
}

.database-alert-banner__actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
  flex-shrink: 0;
}

.database-alert-banner__actions :deep(.el-button + .el-button) {
  margin-left: 0;
}

.shell__body {
  min-width: 0;
  min-height: 0;
  flex: 1;
  display: flex;
  overflow: hidden;
}

/* 左侧现代原生图标主轨 */
.app-rail {
  width: 82px;
  flex: 0 0 82px;
  padding: 12px 6px;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 12px;
  border-right: 1px solid var(--tk-border-subtle);
  background: var(--tk-bg-rail);
  overflow-y: auto;
  overflow-x: hidden;
}

.app-rail__group,
.app-rail__footer {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.app-rail__footer {
  padding-top: 10px;
  border-top: 1px solid var(--tk-border-subtle);
}

.topnav__item {
  position: relative;
  width: 100%;
  padding: 8px 2px 7px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 4px;
  border: 0;
  border-radius: 10px;
  background: transparent;
  color: var(--tk-ink-muted);
  text-align: center;
  transition:
    background-color var(--tk-dur-fast) var(--tk-ease-out),
    color var(--tk-dur-fast) var(--tk-ease-out);
}

.topnav__item:hover:not(:disabled) {
  background: var(--tk-bg-hover);
  color: var(--tk-ink-primary);
}

.topnav__item:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.topnav__item.is-active {
  background: var(--tk-bg-selected);
  color: var(--tk-brand-600);
}

.topnav__item.is-active::before {
  position: absolute;
  top: 11px;
  bottom: 11px;
  left: -6px;
  width: 3px;
  border-radius: 0 3px 3px 0;
  background: var(--tk-brand-600);
  content: '';
}

.topnav__icon {
  width: 28px;
  height: 24px;
  display: grid;
  place-items: center;
  font-size: 18px;
}

.topnav__label {
  display: block;
  max-width: 100%;
  overflow: hidden;
  font-size: 12px;
  font-weight: 500;
  line-height: 1.25;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.topnav__item.is-active .topnav__label {
  font-weight: 700;
}

.shell__content {
  min-width: 0;
  min-height: 0;
  flex: 1;
  overflow: hidden;
}

.shell-loading {
  height: 100%;
  display: grid;
  place-items: center;
  padding: 32px;
}

.recovery-dialog-body strong {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-base);
}

.recovery-dialog-body p {
  margin: 8px 0 0;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
  line-height: 1.65;
}

.onboarding {
  height: 100%;
  display: grid;
  place-items: center;
  padding: 32px;
  background:
    radial-gradient(circle at 20% 20%, var(--tk-brand-50) 0%, transparent 45%),
    radial-gradient(circle at 80% 80%, var(--tk-brand-50) 0%, transparent 45%),
    var(--tk-bg-canvas);
}

.onboarding__card {
  width: min(640px, 100%);
  padding: 40px 44px 34px;
  border-radius: var(--tk-radius-lg);
  box-shadow: var(--tk-shadow-md);
  text-align: center;
}

.onboarding__badge {
  width: 72px;
  height: 72px;
  margin: 0 auto 18px;
  display: grid;
  place-items: center;
  border: 1px solid var(--tk-border-subtle);
  border-radius: 20px;
  background: var(--tk-bg-surface);
  box-shadow: var(--tk-shadow-sm);
}

.onboarding__logo {
  width: 52px;
  height: 52px;
  display: block;
  object-fit: contain;
}

.onboarding h1 {
  margin: 0;
  color: var(--tk-ink-primary);
  font-size: 24px;
  font-weight: 750;
  letter-spacing: -0.02em;
}

.onboarding > section > p {
  max-width: 490px;
  margin: 10px auto 24px;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-base);
  line-height: 1.75;
}

.onboarding__steps {
  margin-bottom: 24px;
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 12px;
}

.onboarding__steps div {
  padding: 16px 12px;
  display: grid;
  gap: 6px;
  border: 1px solid var(--tk-border-subtle);
  border-radius: var(--tk-radius-md);
  background: var(--tk-bg-sidebar);
}

.onboarding__steps strong {
  width: 26px;
  height: 26px;
  margin: 0 auto 2px;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--tk-brand-50);
  color: var(--tk-brand-600);
  font-size: var(--tk-text-xs);
  font-weight: 700;
}

.onboarding__steps span {
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-sm);
  font-weight: 600;
}

.onboarding__steps small {
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
  line-height: 1.45;
}

.onboarding__form {
  display: grid;
  grid-template-columns: 1fr 172px;
  gap: 10px;
}

.onboarding__skip {
  margin-top: 16px;
  padding: 4px 10px;
  border: 0;
  border-radius: var(--tk-radius-xs);
  background: transparent;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-xs);
}

.onboarding__skip:hover {
  color: var(--tk-brand-600);
  background: var(--tk-bg-hover);
}

@media (max-width: 1280px) {
  .titlebar__divider,
  .titlebar__section {
    display: none;
  }
}
</style>

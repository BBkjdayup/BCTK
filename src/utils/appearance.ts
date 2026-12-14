import { ref } from 'vue'

export type ThemePreference = 'light' | 'dark' | 'system'
export type ListDensity = 'comfortable' | 'compact'

const THEME_STORAGE_KEY = 'tkup.appearance.theme'
const DENSITY_STORAGE_KEY = 'tkup.appearance.density'
const SIDEBAR_STORAGE_KEY = 'tkup.appearance.sidebarCollapsed'

function readStorage(key: string): string | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage.getItem(key) : null
  } catch {
    return null
  }
}

function writeStorage(key: string, value: string) {
  try {
    if (typeof window !== 'undefined') window.localStorage.setItem(key, value)
  } catch {
    // 忽略受限环境存储异常
  }
}

function parseTheme(raw: string | null): ThemePreference {
  return raw === 'light' || raw === 'dark' || raw === 'system' ? raw : 'light'
}

function parseDensity(raw: string | null): ListDensity {
  return raw === 'compact' ? 'compact' : 'comfortable'
}

function systemPrefersDark(): boolean {
  try {
    return typeof window !== 'undefined'
      && typeof window.matchMedia === 'function'
      && window.matchMedia('(prefers-color-scheme: dark)').matches
  } catch {
    return false
  }
}

function resolveEffectiveTheme(pref: ThemePreference): 'light' | 'dark' {
  return pref === 'system' ? (systemPrefersDark() ? 'dark' : 'light') : pref
}

export const themePreference = ref<ThemePreference>(parseTheme(readStorage(THEME_STORAGE_KEY)))
export const resolvedTheme = ref<'light' | 'dark'>(resolveEffectiveTheme(themePreference.value))
export const listDensity = ref<ListDensity>(parseDensity(readStorage(DENSITY_STORAGE_KEY)))
export const sidebarCollapsed = ref<boolean>(readStorage(SIDEBAR_STORAGE_KEY) === '1')

let mediaListenerBound = false
let boundMediaQuery: MediaQueryList | null = null
let boundMediaListener: (() => void) | null = null

/** 将当前主题与列表密度应用到根文档节点 */
export function applyAppearance() {
  const effective = resolveEffectiveTheme(themePreference.value)
  resolvedTheme.value = effective
  if (typeof document !== 'undefined') {
    const root = document.documentElement
    root.dataset.theme = effective
    root.dataset.density = listDensity.value
    root.classList.toggle('dark', effective === 'dark')
    root.style.colorScheme = effective
    // 兜底清除可能残留的内联背景与前景色，确保由主题样式表统一接管
    root.style.removeProperty('background-color')
    root.style.removeProperty('color')
  }
}

/** 初始化外观状态并监听系统深色偏好变化 */
export function initAppearance() {
  applyAppearance()
  if (mediaListenerBound || typeof window === 'undefined' || typeof window.matchMedia !== 'function') return
  mediaListenerBound = true
  try {
    const query = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = () => {
      if (themePreference.value === 'system') applyAppearance()
    }
    if (typeof query.addEventListener === 'function') {
      query.addEventListener('change', onChange)
      boundMediaQuery = query
      boundMediaListener = onChange
    }
  } catch {
    // 忽略旧环境兼容异常
  }
}

/** 仅用于单元测试重置监听绑定并重新同步本地存储状态 */
export function resetAppearanceForTest() {
  if (boundMediaQuery && boundMediaListener && typeof boundMediaQuery.removeEventListener === 'function') {
    boundMediaQuery.removeEventListener('change', boundMediaListener)
  }
  boundMediaQuery = null
  boundMediaListener = null
  mediaListenerBound = false
  themePreference.value = parseTheme(readStorage(THEME_STORAGE_KEY))
  listDensity.value = parseDensity(readStorage(DENSITY_STORAGE_KEY))
  sidebarCollapsed.value = readStorage(SIDEBAR_STORAGE_KEY) === '1'
  applyAppearance()
}

export function setThemePreference(next: ThemePreference) {
  themePreference.value = next
  writeStorage(THEME_STORAGE_KEY, next)
  applyAppearance()
}

export function toggleResolvedTheme() {
  setThemePreference(resolvedTheme.value === 'dark' ? 'light' : 'dark')
}

export function setListDensity(next: ListDensity) {
  listDensity.value = next
  writeStorage(DENSITY_STORAGE_KEY, next)
  applyAppearance()
}

export function setSidebarCollapsed(collapsed: boolean) {
  sidebarCollapsed.value = collapsed
  writeStorage(SIDEBAR_STORAGE_KEY, collapsed ? '1' : '0')
}

export function toggleSidebarCollapsed() {
  setSidebarCollapsed(!sidebarCollapsed.value)
}

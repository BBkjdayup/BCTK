import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  applyAppearance,
  initAppearance,
  listDensity,
  resetAppearanceForTest,
  resolvedTheme,
  setListDensity,
  setSidebarCollapsed,
  setThemePreference,
  sidebarCollapsed,
  themePreference,
  toggleResolvedTheme,
  toggleSidebarCollapsed,
} from './appearance'

function createMatchMediaMock(initialDark: boolean) {
  let matches = initialDark
  const listeners = new Set<() => void>()
  const mql = {
    get matches() {
      return matches
    },
    media: '(prefers-color-scheme: dark)',
    onchange: null,
    addEventListener: vi.fn((event: string, listener: () => void) => {
      if (event === 'change') listeners.add(listener)
    }),
    removeEventListener: vi.fn((event: string, listener: () => void) => {
      if (event === 'change') listeners.delete(listener)
    }),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  } as unknown as MediaQueryList

  return {
    mql,
    setDark(next: boolean) {
      matches = next
      listeners.forEach((listener) => listener())
    },
    listenerCount: () => listeners.size,
  }
}

describe('appearance', () => {
  const originalMatchMedia = window.matchMedia

  beforeEach(() => {
    window.localStorage.clear()
    document.documentElement.removeAttribute('data-theme')
    document.documentElement.removeAttribute('data-density')
    document.documentElement.classList.remove('dark')
    const mock = createMatchMediaMock(false)
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: vi.fn(() => mock.mql),
    })
    resetAppearanceForTest()
  })

  afterEach(() => {
    resetAppearanceForTest()
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: originalMatchMedia,
    })
    vi.restoreAllMocks()
  })

  it('defaults to light theme and comfortable density and syncs root DOM', () => {
    expect(themePreference.value).toBe('light')
    expect(resolvedTheme.value).toBe('light')
    expect(listDensity.value).toBe('comfortable')
    expect(sidebarCollapsed.value).toBe(false)
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.dataset.density).toBe('comfortable')
    expect(document.documentElement.classList.contains('dark')).toBe(false)
  })

  it('persists theme preference and toggles resolved dark class on html', () => {
    setThemePreference('dark')
    expect(window.localStorage.getItem('tkup.appearance.theme')).toBe('dark')
    expect(resolvedTheme.value).toBe('dark')
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.classList.contains('dark')).toBe(true)

    toggleResolvedTheme()
    expect(themePreference.value).toBe('light')
    expect(resolvedTheme.value).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.classList.contains('dark')).toBe(false)
  })

  it('follows system color scheme changes only when preference is system', () => {
    const media = createMatchMediaMock(true)
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: vi.fn(() => media.mql),
    })

    setThemePreference('system')
    initAppearance()
    initAppearance()

    expect(media.listenerCount()).toBe(1)
    expect(resolvedTheme.value).toBe('dark')
    expect(document.documentElement.classList.contains('dark')).toBe(true)

    media.setDark(false)
    expect(resolvedTheme.value).toBe('light')
    expect(document.documentElement.dataset.theme).toBe('light')

    setThemePreference('dark')
    media.setDark(false)
    expect(resolvedTheme.value).toBe('dark')
  })

  it('persists density and sidebar collapsed state', () => {
    setListDensity('compact')
    expect(window.localStorage.getItem('tkup.appearance.density')).toBe('compact')
    expect(document.documentElement.dataset.density).toBe('compact')

    setSidebarCollapsed(true)
    expect(window.localStorage.getItem('tkup.appearance.sidebarCollapsed')).toBe('1')
    expect(sidebarCollapsed.value).toBe(true)

    toggleSidebarCollapsed()
    expect(window.localStorage.getItem('tkup.appearance.sidebarCollapsed')).toBe('0')
    expect(sidebarCollapsed.value).toBe(false)
  })

  it('falls back safely when localStorage contains invalid values or throws', () => {
    window.localStorage.setItem('tkup.appearance.theme', 'sepia')
    window.localStorage.setItem('tkup.appearance.density', 'ultra')
    resetAppearanceForTest()
    expect(themePreference.value).toBe('light')
    expect(listDensity.value).toBe('comfortable')

    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('QuotaExceededError')
    })
    expect(() => setThemePreference('dark')).not.toThrow()
    expect(resolvedTheme.value).toBe('dark')
    applyAppearance()
    expect(document.documentElement.dataset.theme).toBe('dark')
  })

  it('keeps public/theme-init.js aligned with storage keys without leaving inline colors and loads external public/theme-init.css', () => {
    const initScriptPath = resolve(process.cwd(), 'public/theme-init.js')
    const script = readFileSync(initScriptPath, 'utf8')
    expect(script).toContain('tkup.appearance.theme')
    expect(script).toContain('tkup.appearance.density')
    expect(script).not.toContain('backgroundColor')

    const indexHtml = readFileSync(resolve(process.cwd(), 'index.html'), 'utf8')
    // 禁止在 index.html 内联 <style>，防止 Tauri 编译期注入 style-src nonce 屏蔽运行期动态样式表
    expect(indexHtml).not.toMatch(/<style\b/iu)
    expect(indexHtml).toContain('href="/theme-init.css"')

    const initCss = readFileSync(resolve(process.cwd(), 'public/theme-init.css'), 'utf8')
    expect(initCss).toContain(':root[data-theme="dark"]')

    window.localStorage.setItem('tkup.appearance.theme', 'dark')
    window.localStorage.setItem('tkup.appearance.density', 'compact')
    document.documentElement.removeAttribute('data-theme')
    document.documentElement.removeAttribute('data-density')
    document.documentElement.classList.remove('dark')

    new Function(script)()

    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.dataset.density).toBe('compact')
    expect(document.documentElement.classList.contains('dark')).toBe(true)
    expect(document.documentElement.style.colorScheme).toBe('dark')
    expect(document.documentElement.style.backgroundColor).toBe('')
    expect(document.documentElement.style.color).toBe('')

    setThemePreference('light')
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.style.colorScheme).toBe('light')
    expect(document.documentElement.style.backgroundColor).toBe('')
    expect(document.documentElement.style.color).toBe('')
  })

  it('synchronously initializes resolvedTheme at module load from stored preference and system media query', async () => {
    window.localStorage.setItem('tkup.appearance.theme', 'dark')
    vi.resetModules()
    const darkMod = await import('./appearance')
    expect(darkMod.resolvedTheme.value).toBe('dark')

    const media = createMatchMediaMock(true)
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: vi.fn(() => media.mql),
    })
    window.localStorage.setItem('tkup.appearance.theme', 'system')
    vi.resetModules()
    const systemDarkMod = await import('./appearance')
    expect(systemDarkMod.resolvedTheme.value).toBe('dark')
  })

  it('skips window.matchMedia in public/theme-init.js for explicit dark/light preferences and degrades safely under system mode', () => {
    const script = readFileSync(resolve(process.cwd(), 'public/theme-init.js'), 'utf8')
    const throwingMatchMedia = vi.fn(() => {
      throw new Error('matchMedia unavailable')
    })
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: throwingMatchMedia,
    })

    // 显式 dark 偏好：不调用 matchMedia，冷启动属性完整写入
    window.localStorage.setItem('tkup.appearance.theme', 'dark')
    window.localStorage.setItem('tkup.appearance.density', 'compact')
    document.documentElement.removeAttribute('data-theme')
    document.documentElement.removeAttribute('data-density')
    document.documentElement.classList.remove('dark')
    document.documentElement.style.colorScheme = ''

    new Function(script)()

    expect(throwingMatchMedia).not.toHaveBeenCalled()
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.dataset.density).toBe('compact')
    expect(document.documentElement.classList.contains('dark')).toBe(true)
    expect(document.documentElement.style.colorScheme).toBe('dark')

    // 显式 light 偏好：同样不调用 matchMedia
    window.localStorage.setItem('tkup.appearance.theme', 'light')
    window.localStorage.setItem('tkup.appearance.density', 'comfortable')
    new Function(script)()

    expect(throwingMatchMedia).not.toHaveBeenCalled()
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.dataset.density).toBe('comfortable')
    expect(document.documentElement.classList.contains('dark')).toBe(false)
    expect(document.documentElement.style.colorScheme).toBe('light')

    // system 偏好下 matchMedia 抛错时安全降级为 light，不跳过密度与根属性设置
    window.localStorage.setItem('tkup.appearance.theme', 'system')
    window.localStorage.setItem('tkup.appearance.density', 'compact')
    document.documentElement.removeAttribute('data-theme')
    document.documentElement.removeAttribute('data-density')
    new Function(script)()

    expect(throwingMatchMedia).toHaveBeenCalledTimes(1)
    expect(document.documentElement.dataset.theme).toBe('light')
    expect(document.documentElement.dataset.density).toBe('compact')
    expect(document.documentElement.classList.contains('dark')).toBe(false)

    // system 偏好下 matchMedia 返回 null 时同样安全降级为 light
    const nullMatchMedia = vi.fn(() => null)
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: nullMatchMedia,
    })
    new Function(script)()
    expect(nullMatchMedia).toHaveBeenCalledTimes(1)
    expect(document.documentElement.dataset.theme).toBe('light')

    // system 偏好下 matchMedia 返回 matches=true 时正确应用 dark
    const darkMatchMedia = vi.fn(() => createMatchMediaMock(true).mql)
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: darkMatchMedia,
    })
    new Function(script)()
    expect(document.documentElement.dataset.theme).toBe('dark')
    expect(document.documentElement.classList.contains('dark')).toBe(true)
  })

  it('scopes dark .el-badge__content danger override and defines high-contrast .el-badge__content--info rules', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/styles/element-theme.css'), 'utf8')
    expect(css).toContain(':root[data-theme="dark"] .el-badge__content:not([class*="el-badge__content--"])')
    expect(css).toContain('html.dark .el-badge__content:not([class*="el-badge__content--"])')
    expect(css).toContain(':root[data-theme="dark"] .el-badge__content--info')
    expect(css).toContain('html.dark .el-badge__content--info')
    expect(css).toContain('#475569')
  })
})

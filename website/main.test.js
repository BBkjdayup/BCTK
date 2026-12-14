import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import html from './index.html?raw'

const { document, history, DOMParser } = globalThis
const get = selector => document.querySelector(selector)
const url = version => `https://api.tktiku.cn/updates/files/tktiku-desktop_${version}_windows_x86_64-setup.exe`

beforeEach(() => {
  vi.resetModules()
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ ok: false }))
  const page = new DOMParser().parseFromString(html.replaceAll('__DESKTOP_VERSION__', '0.1.0'), 'text/html')
  document.body.replaceChildren(...page.body.children)
})
afterEach(() => {
  vi.unstubAllGlobals()
  document.body.replaceChildren()
  history.replaceState(null, '', '/')
})

it('keeps a static first scene and switches the enlarged view with the selected scene', async () => {
  expect(get('.demo-controls').hidden).toBe(true)
  expect(get('.screens img:not([hidden])').id).toBe('library')
  await import('./main.js')
  expect(get('.demo-controls').hidden).toBe(false)
  for (const id of ['answer', 'selection', 'library']) {
    const button = get(`button[aria-controls="${id}"]`)
    button.click()
    expect(get('.demo-controls [aria-pressed=true]')).toBe(button)
    expect(document.querySelectorAll('.screens img:not([hidden])')).toHaveLength(1)
    expect(get('.screens img:not([hidden])').id).toBe(id)
    expect(get('.demo .original').href).toBe(get('#' + id).src)
  }
})

it('preserves the static installer on an unavailable feed and opens the old FAQ link', async () => {
  history.replaceState(null, '', '/#trial-faq')
  await import('./main.js')
  expect(get('#free-faq').open).toBe(true)
  expect(get('[data-download]').href).toBe(url('0.1.0'))
})

it('refreshes the installer, version and Shanghai date only with a matching official URL', async () => {
  const manifest = { version: '1.2.3', pub_date: '2026-12-13T20:00:00Z',
    platforms: { 'windows-x86_64': { url: url('1.2.3') } } }
  globalThis.fetch.mockResolvedValue({ ok: true, json: async () => manifest })
  const { readRelease } = await import('./main.js')
  expect(get('[data-download]').href).toBe(url('1.2.3'))
  expect(get('.release-version').textContent).toBe('v1.2.3')
  expect(get('.release-date').textContent).toContain('2026-12-14')
  expect(readRelease({ ...manifest, version: '1.2.4' })).toBeNull()
  expect(readRelease({ ...manifest, platforms: { 'windows-x86_64': { url: 'https://example.org/foo.exe' } } })).toBeNull()
})

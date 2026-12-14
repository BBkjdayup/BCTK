// The already published installer remains usable if the release service is unavailable.
const releasePattern = /^\d+\.\d+\.\d+$/

export function readRelease(manifest) {
  if (!manifest || !releasePattern.test(manifest.version ?? '')) return null
  const platform = manifest.platforms?.['windows-x86_64']
  if (!platform || typeof platform.url !== 'string') return null
  const expectedUrl = `https://api.tktiku.cn/updates/files/tktiku-desktop_${manifest.version}_windows_x86_64-setup.exe`
  if (platform.url !== expectedUrl) return null
  const rawDate = typeof manifest.pub_date === 'string' ? manifest.pub_date.trim() : ''
  const published = rawDate ? new Date(rawDate) : null
  return {
    version: manifest.version,
    url: expectedUrl,
    date: published && !Number.isNaN(published.getTime())
      ? published.toLocaleDateString('sv-SE', { timeZone: 'Asia/Shanghai' })
      : null,
  }
}

async function refreshDownload() {
  try {
    const response = await fetch('/updates/latest.json', {
      cache: 'no-store',
      credentials: 'omit',
      signal: AbortSignal.timeout(6000),
    })
    if (!response.ok) return
    const release = readRelease(await response.json())
    if (!release) return
    document.querySelectorAll('[data-download]').forEach((link) => {
      link.href = release.url
    })
    document.querySelectorAll('.release-version').forEach((label) => {
      label.textContent = `v${release.version}`
    })
    document.querySelectorAll('.release-date').forEach((label) => {
      label.textContent = release.date ? `${release.date} 发布` : ''
      label.hidden = !release.date
    })
  } catch {
    // Keep the verified fallback link. Never block a download on a metadata request.
  }
}

// The first screenshot remains visible when JavaScript is disabled.
function initDemo() {
  const controls = document.querySelector('.demo-controls')
  const original = document.querySelector('.demo .original')
  if (!controls || !original) return
  const buttons = controls.querySelectorAll('button[aria-controls]')
  if (!buttons.length) return
  const select = (button) => {
    const image = document.getElementById(button.getAttribute('aria-controls'))
    if (!image) return
    for (const item of buttons) item.setAttribute('aria-pressed', String(item === button))
    for (const scene of document.querySelectorAll('.screens img')) scene.hidden = scene !== image
    original.href = image.src
    original.setAttribute('aria-label', `查看大图：${button.textContent}（在新标签页打开）`)
  }
  for (const button of buttons) button.addEventListener('click', () => select(button))
  select(buttons[0])
  controls.hidden = false
  original.hidden = false
}

if (typeof document !== 'undefined') {
  initDemo()
  const year = document.getElementById('copyright-year')
  if (year) year.textContent = String(new Date().getFullYear())
  document.querySelectorAll('a[href="#free-faq"]').forEach((link) => {
    link.addEventListener('click', () => {
      const details = document.getElementById('free-faq')
      if (details) details.open = true
    })
  })
  if (['#free-faq', '#trial-faq'].includes(window.location.hash)) {
    const details = document.getElementById('free-faq')
    if (details) details.open = true
  }
  void refreshDownload()
}

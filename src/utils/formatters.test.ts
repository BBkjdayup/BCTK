import { describe, expect, it } from 'vitest'
import { escapeHtml, formatByteSize, formatDate, formatDateTime } from './formatters'

describe('formatters', () => {
  it('escapes HTML special characters and supports preserving single quotes', () => {
    expect(escapeHtml(`<a title="x" data-k='y'>a & b</a>`)).toBe(
      '&lt;a title=&quot;x&quot; data-k=&#39;y&#39;&gt;a &amp; b&lt;/a&gt;',
    )
    expect(escapeHtml(`len('a < b & c > "d"')`, { escapeSingleQuote: false })).toBe(
      `len('a &lt; b &amp; c &gt; &quot;d&quot;')`,
    )
  })

  it('formats byte sizes consistently across KB, MB, GB and invalid inputs', () => {
    expect(formatByteSize(null)).toBe('未知大小')
    expect(formatByteSize(undefined, '—')).toBe('—')
    expect(formatByteSize(Number.NaN)).toBe('未知大小')
    expect(formatByteSize(512)).toBe('0.5 KB')
    expect(formatByteSize(2048)).toBe('2.0 KB')
    expect(formatByteSize(4 * 1024 * 1024)).toBe('4.0 MB')
    expect(formatByteSize(2.5 * 1024 * 1024 * 1024)).toBe('2.50 GB')
  })

  it('formats zh-CN dates and 24-hour date-times consistently with Intl.DateTimeFormat', () => {
    const timestamp = new Date(2026, 10, 26, 18, 5, 0).getTime()
    expect(formatDate(timestamp)).toBe(
      new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit' }).format(timestamp),
    )
    expect(formatDateTime(timestamp)).toBe(
      new Intl.DateTimeFormat('zh-CN', {
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        hour12: false,
      }).format(timestamp),
    )
    expect(formatDate(null, '从未使用')).toBe('从未使用')
    expect(formatDateTime(undefined, '—')).toBe('—')
  })
})

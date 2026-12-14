const DATE_FORMATTER = new Intl.DateTimeFormat('zh-CN', {
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
})

const DATE_TIME_FORMATTER = new Intl.DateTimeFormat('zh-CN', {
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit',
  hour12: false,
})

const HTML_ESCAPE_MAP: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
}

export interface EscapeHtmlOptions {
  /** 是否将单引号转义为 `&#39;`，默认 `true`；小程序代码文本等场景可关闭以保留原始撇号 */
  escapeSingleQuote?: boolean
}

/** 转义 HTML 特殊字符，防止模板拼接与属性注入 */
export function escapeHtml(value: string, options: EscapeHtmlOptions = {}): string {
  const pattern = options.escapeSingleQuote === false ? /[&<>"]/g : /[&<>"']/g
  return value.replace(pattern, (character) => HTML_ESCAPE_MAP[character] ?? character)
}

/** 将字节数格式化为 KB / MB / GB 字符串；空值或非有限数返回默认兜底文案 */
export function formatByteSize(bytes: number | null | undefined, emptyText = '未知大小'): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) return emptyText
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`
}

/** 将时间戳格式化为 `YYYY/MM/DD`（zh-CN）；空值或非有限数返回兜底文案 */
export function formatDate(value: number | null | undefined, emptyText = ''): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return emptyText
  return DATE_FORMATTER.format(value)
}

/** 将时间戳格式化为 `YYYY/MM/DD HH:mm`（zh-CN 24 小时制）；空值或非有限数返回兜底文案 */
export function formatDateTime(value: number | null | undefined, emptyText = ''): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return emptyText
  return DATE_TIME_FORMATTER.format(value)
}

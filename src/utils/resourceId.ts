const UUID_HYPHENATED_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u
const UUID_SIMPLE_PATTERN = /^[0-9a-f]{32}$/u

/**
 * 规范化受管图片资源 ID，对齐 Rust 后端 `canonical_uuid` / `uuid::Uuid::parse_str`：
 * 支持标准 36 位带连字符、32 位纯十六进制及可选 `{...}` 花括号包裹形式，
 * 统一转为小写 `8-4-4-4-12` 标准 UUID；非 UUID 非空串保留 `.trim().toLowerCase()`。
 */
export function normalizeManagedResourceId(value: string | null | undefined): string {
  const trimmed = value?.trim() ?? ''
  if (!trimmed) return ''
  const unwrapped = trimmed.startsWith('{') && trimmed.endsWith('}')
    ? trimmed.slice(1, -1)
    : trimmed
  const lower = unwrapped.toLowerCase()
  if (UUID_HYPHENATED_PATTERN.test(lower)) return lower
  if (UUID_SIMPLE_PATTERN.test(lower)) {
    return `${lower.slice(0, 8)}-${lower.slice(8, 12)}-${lower.slice(12, 16)}-${lower.slice(16, 20)}-${lower.slice(20)}`
  }
  return trimmed.toLowerCase()
}

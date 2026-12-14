import { describe, expect, it } from 'vitest'
import { normalizeManagedResourceId } from './resourceId'

describe('normalizeManagedResourceId', () => {
  const canonical = '018f4b00-0000-7000-8000-000000000099'
  const hex32 = '018F4B00000070008000000000000099'

  it('normalizes hyphenated, 32-hex and braced UUIDs into canonical lowercase 8-4-4-4-12', () => {
    expect(normalizeManagedResourceId(canonical)).toBe(canonical)
    expect(normalizeManagedResourceId(`  ${canonical.toUpperCase()}  `)).toBe(canonical)
    expect(normalizeManagedResourceId(hex32)).toBe(canonical)
    expect(normalizeManagedResourceId(`{${canonical.toUpperCase()}}`)).toBe(canonical)
    expect(normalizeManagedResourceId(`  {${hex32}}  `)).toBe(canonical)
  })

  it('keeps non-UUID non-empty strings trimmed and lowercased, and returns empty string for blank input', () => {
    expect(normalizeManagedResourceId('  RES-Image_01  ')).toBe('res-image_01')
    expect(normalizeManagedResourceId('{not-a-uuid}')).toBe('{not-a-uuid}')
    expect(normalizeManagedResourceId('')).toBe('')
    expect(normalizeManagedResourceId('   \t\n ')).toBe('')
    expect(normalizeManagedResourceId(null)).toBe('')
    expect(normalizeManagedResourceId(undefined)).toBe('')
  })
})

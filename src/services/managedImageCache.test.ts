import { afterEach, describe, expect, it, vi } from 'vitest'
import { backend } from './backend'
import {
  clearManagedImageCache,
  getCachedManagedImage,
  loadManagedImage,
  primeManagedImageCache,
} from './managedImageCache'
import type { ManagedImagePayload } from '../types/domain'

function samplePayload(resourceId: string, dataBase64 = 'AA=='): ManagedImagePayload {
  return {
    resourceId,
    mimeType: 'image/png',
    dataBase64,
    widthPx: 120,
    heightPx: 80,
  }
}

afterEach(() => {
  clearManagedImageCache()
  vi.restoreAllMocks()
})

describe('managedImageCache', () => {
  it('normalizes resource IDs, deduplicates concurrent reads and serves subsequent reads from cache', async () => {
    const canonical = '018f4b00-0000-7000-8000-000000000099'
    const hex32 = '018F4B00000070008000000000000099'
    const braced = `{${canonical.toUpperCase()}}`

    let resolveLoad!: (payload: ManagedImagePayload) => void
    const spy = vi.spyOn(backend, 'getManagedImage').mockImplementation(
      () => new Promise<ManagedImagePayload>((resolve) => { resolveLoad = resolve }),
    )

    const p1 = loadManagedImage(canonical)
    const p2 = loadManagedImage(hex32)
    const p3 = loadManagedImage(braced)
    expect(spy).toHaveBeenCalledTimes(1)
    expect(spy).toHaveBeenCalledWith(canonical)

    resolveLoad(samplePayload(canonical, 'AQID'))
    const [r1, r2, r3] = await Promise.all([p1, p2, p3])
    expect(r1).toEqual(r2)
    expect(r2).toEqual(r3)
    expect(r1.src).toBe('data:image/png;base64,AQID')
    expect(getCachedManagedImage(braced)?.src).toBe('data:image/png;base64,AQID')

    // 命中缓存不再触发后端调用
    const r4 = await loadManagedImage(hex32)
    expect(r4.src).toBe('data:image/png;base64,AQID')
    expect(spy).toHaveBeenCalledTimes(1)
  })

  it('does not cache failed reads and allows subsequent retries', async () => {
    const spy = vi.spyOn(backend, 'getManagedImage')
      .mockRejectedValueOnce(new Error('disk error'))
      .mockResolvedValueOnce(samplePayload('img-retry', 'QkM='))

    await expect(loadManagedImage('img-retry')).rejects.toThrow('disk error')
    expect(getCachedManagedImage('img-retry')).toBeUndefined()

    const retried = await loadManagedImage('img-retry')
    expect(retried.src).toBe('data:image/png;base64,QkM=')
    expect(spy).toHaveBeenCalledTimes(2)

    // retry=true 显式跳过已有缓存重新拉取
    spy.mockResolvedValueOnce(samplePayload('img-retry', 'REU='))
    const forced = await loadManagedImage('img-retry', { retry: true })
    expect(forced.src).toBe('data:image/png;base64,REU=')
    expect(spy).toHaveBeenCalledTimes(3)
  })

  it('evicts the least recently used entry when capacity is exceeded', async () => {
    const loader = vi.fn(async (id: string) => samplePayload(id, id))

    await loadManagedImage('id-1', { loader, maxEntries: 2 })
    await loadManagedImage('id-2', { loader, maxEntries: 2 })
    // 刷新 id-1 的 LRU 顺序，使 id-2 成为最久未用
    expect(getCachedManagedImage('id-1', loader)?.src).toBe('data:image/png;base64,id-1')

    await loadManagedImage('id-3', { loader, maxEntries: 2 })
    expect(getCachedManagedImage('id-1', loader)).toBeDefined()
    expect(getCachedManagedImage('id-2', loader)).toBeUndefined()
    expect(getCachedManagedImage('id-3', loader)).toBeDefined()
  })

  it('isolates cache buckets per backend.getManagedImage mock function reference and supports priming', async () => {
    const firstSpy = vi.spyOn(backend, 'getManagedImage').mockResolvedValue(samplePayload('same-id', 'RkVSU1Q='))
    const first = await loadManagedImage('same-id')
    expect(first.src).toBe('data:image/png;base64,RkVSU1Q=')
    firstSpy.mockRestore()

    // 新的 spy 实例自动获得独立缓存桶，不会串读旧用例缓存
    const secondSpy = vi.spyOn(backend, 'getManagedImage').mockResolvedValue(samplePayload('same-id', 'U0VDT05E'))
    const second = await loadManagedImage('same-id')
    expect(second.src).toBe('data:image/png;base64,U0VDT05E')
    expect(secondSpy).toHaveBeenCalledTimes(1)

    primeManagedImageCache(samplePayload('primed-id', 'UFJJTUVE'))
    expect(getCachedManagedImage('PRIMED-ID')?.src).toBe('data:image/png;base64,UFJJTUVE')
    clearManagedImageCache()
    expect(getCachedManagedImage('primed-id')).toBeUndefined()
  })

  it('decouples local clear generation from global generation so late in-flight loads never pollute post-clear cache (R-12)', async () => {
    let resolveStale!: (payload: ManagedImagePayload) => void
    let callCount = 0
    const loader = vi.fn((id: string) => {
      callCount += 1
      if (callCount === 1) {
        return new Promise<ManagedImagePayload>((resolve) => { resolveStale = resolve })
      }
      return Promise.resolve(samplePayload(id, 'TkVX'))
    })
    const otherLoader = vi.fn(async (id: string) => samplePayload(id, 'T1RIRVI='))

    // 预热另一个加载器桶，验证局部清空不会影响其他桶
    await loadManagedImage('img-other', { loader: otherLoader })
    expect(getCachedManagedImage('img-other', otherLoader)?.src).toBe('data:image/png;base64,T1RIRVI=')

    // 1. 发起旧在途请求
    const stalePromise = loadManagedImage('img-race', { loader })
    expect(loader).toHaveBeenCalledTimes(1)

    // 2. 仅局部清空当前 loader 桶
    clearManagedImageCache(loader)
    expect(getCachedManagedImage('img-other', otherLoader)?.src).toBe('data:image/png;base64,T1RIRVI=')

    // 3. 局部清空后立即读取：写入新结果并可被同步命中，不会被误清
    const fresh = await loadManagedImage('img-race', { loader })
    expect(fresh.src).toBe('data:image/png;base64,TkVX')
    expect(getCachedManagedImage('img-race', loader)?.src).toBe('data:image/png;base64,TkVX')
    expect(loader).toHaveBeenCalledTimes(2)

    // 4. 旧在途请求晚归：返回值仍兑现给原调用方，但绝不覆写缓存中的新值
    resolveStale(samplePayload('img-race', 'U1RBTEU='))
    const stale = await stalePromise
    expect(stale.src).toBe('data:image/png;base64,U1RBTEU=')
    expect(getCachedManagedImage('img-race', loader)?.src).toBe('data:image/png;base64,TkVX')
  })
})

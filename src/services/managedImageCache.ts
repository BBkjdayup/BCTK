import { backend } from './backend'
import type { ManagedImagePayload } from '../types/domain'
import { normalizeManagedResourceId } from '../utils/resourceId'

export const DEFAULT_MANAGED_IMAGE_CACHE_CAPACITY = 256

export type ManagedImageLoader = (resourceId: string) => Promise<ManagedImagePayload>

export interface CachedManagedImage {
  resourceId: string
  src: string
  widthPx: number | null
  heightPx: number | null
}

export interface LoadManagedImageOptions {
  /** 是否跳过已有缓存强制重新向后端读取 */
  retry?: boolean
  /** 自定义加载器（默认使用 `backend.getManagedImage`） */
  loader?: ManagedImageLoader
  /** LRU 容量上限，默认 256 项 */
  maxEntries?: number
}

interface ManagedImageCacheBucket {
  entries: Map<string, CachedManagedImage>
  inFlight: Map<string, Promise<CachedManagedImage>>
  /** 最近一次与全局清空代数同步的快照值 */
  syncedGlobalGeneration: number
  /** 仅针对当前加载器桶的局部清空代数，与全局代数解耦 */
  localGeneration: number
}

// 按加载器函数引用绑定缓存桶：生产环境 `backend.getManagedImage` 恒定可跨组件共享 LRU，
// 单测中每次 `vi.spyOn(backend, 'getManagedImage')` 获得独立函数引用，天然隔离避免串味。
const cacheBuckets = new WeakMap<ManagedImageLoader, ManagedImageCacheBucket>()
let globalClearGeneration = 0

function resolveLoader(loader?: ManagedImageLoader): ManagedImageLoader {
  return loader ?? backend.getManagedImage
}

function getBucket(loader: ManagedImageLoader): ManagedImageCacheBucket {
  let bucket = cacheBuckets.get(loader)
  if (!bucket) {
    bucket = {
      entries: new Map(),
      inFlight: new Map(),
      syncedGlobalGeneration: globalClearGeneration,
      localGeneration: 0,
    }
    cacheBuckets.set(loader, bucket)
  } else if (bucket.syncedGlobalGeneration !== globalClearGeneration) {
    bucket.entries.clear()
    bucket.inFlight.clear()
    bucket.syncedGlobalGeneration = globalClearGeneration
  }
  return bucket
}

function toCachedManagedImage(payload: ManagedImagePayload, fallbackId: string): CachedManagedImage {
  const normalizedId = normalizeManagedResourceId(payload.resourceId) || fallbackId
  return {
    resourceId: normalizedId,
    src: `data:${payload.mimeType};base64,${payload.dataBase64}`,
    widthPx: payload.widthPx ?? null,
    heightPx: payload.heightPx ?? null,
  }
}

function writeLruEntry(
  bucket: ManagedImageCacheBucket,
  key: string,
  entry: CachedManagedImage,
  maxEntries: number,
) {
  const capacity = Math.max(1, Math.floor(maxEntries))
  bucket.entries.delete(key)
  bucket.entries.set(key, entry)
  while (bucket.entries.size > capacity) {
    const oldestKey = bucket.entries.keys().next().value
    if (oldestKey === undefined) break
    bucket.entries.delete(oldestKey)
  }
}

/** 同步读取已缓存的受管图片（命中时刷新 LRU 访问顺序） */
export function getCachedManagedImage(
  resourceId: string,
  loader?: ManagedImageLoader,
): CachedManagedImage | undefined {
  const key = normalizeManagedResourceId(resourceId)
  if (!key) return undefined
  const bucket = getBucket(resolveLoader(loader))
  const hit = bucket.entries.get(key)
  if (!hit) return undefined
  bucket.entries.delete(key)
  bucket.entries.set(key, hit)
  return hit
}

/** 将已获取或刚入库的受管图片预写入 LRU 缓存，避免随后渲染再次触发后端读取 */
export function primeManagedImageCache(
  payload: ManagedImagePayload,
  loader?: ManagedImageLoader,
  maxEntries = DEFAULT_MANAGED_IMAGE_CACHE_CAPACITY,
): CachedManagedImage {
  const key = normalizeManagedResourceId(payload.resourceId)
  const entry = toCachedManagedImage(payload, key)
  if (key) {
    writeLruEntry(getBucket(resolveLoader(loader)), key, entry, maxEntries)
  }
  return entry
}

/**
 * 加载受管图片（带 256 项 LRU 缓存与同 ID 并发单飞去重）：
 * - 统一经 `normalizeManagedResourceId` 归一化缓存键；
 * - 仅缓存成功结果，读取失败不写入缓存以允许后续重试。
 */
export function loadManagedImage(
  resourceId: string,
  options: LoadManagedImageOptions = {},
): Promise<CachedManagedImage> {
  const key = normalizeManagedResourceId(resourceId)
  if (!key) return Promise.reject(new Error('受管图片资源编号为空'))

  const loader = resolveLoader(options.loader)
  const maxEntries = options.maxEntries ?? DEFAULT_MANAGED_IMAGE_CACHE_CAPACITY
  const bucket = getBucket(loader)

  if (options.retry) {
    bucket.entries.delete(key)
  } else {
    const cached = bucket.entries.get(key)
    if (cached) {
      bucket.entries.delete(key)
      bucket.entries.set(key, cached)
      return Promise.resolve(cached)
    }
  }

  const pending = bucket.inFlight.get(key)
  if (pending) return pending

  const capturedGlobal = globalClearGeneration
  const capturedLocal = bucket.localGeneration
  const request = (
    loader === backend.getManagedImage
      ? backend.getManagedImage(key)
      : loader(key)
  )
    .then((payload) => {
      const entry = toCachedManagedImage(payload, key)
      if (globalClearGeneration === capturedGlobal && bucket.localGeneration === capturedLocal) {
        writeLruEntry(bucket, key, entry, maxEntries)
      }
      return entry
    })
    .finally(() => {
      if (bucket.inFlight.get(key) === request) {
        bucket.inFlight.delete(key)
      }
    })

  bucket.inFlight.set(key, request)
  return request
}

/** 清空受管图片缓存；传入 `loader` 时仅清空该加载器桶，不传时清空全部缓存桶 */
export function clearManagedImageCache(loader?: ManagedImageLoader): void {
  if (loader) {
    const bucket = cacheBuckets.get(loader)
    if (bucket) {
      bucket.entries.clear()
      bucket.inFlight.clear()
      bucket.localGeneration += 1
    }
    return
  }
  globalClearGeneration += 1
}

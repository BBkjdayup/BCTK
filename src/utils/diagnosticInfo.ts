export const UNCONFIRMED_DATA_ROOT_LABEL = '未确认（原数据目录配置待核实）'

export interface ResolveDisplayDataRootOptions {
  desktopAvailable: boolean
  dataRoot: string
  databaseHealthy: boolean
  databaseErrorCode?: string | null
  canOpenDataDir?: boolean
  loadingFallback?: string
  browserFallback?: string
}

/** 统一格式化数据目录展示文本：异常态（如 LOCATION_UNCONFIRMED）且目录为空时明确标记为未确认 */
export function resolveDisplayDataRoot(options: ResolveDisplayDataRootOptions): string {
  if (!options.desktopAvailable) {
    return options.browserFallback ?? '浏览器演示模式未绑定本地数据目录'
  }
  if (options.dataRoot) {
    return options.dataRoot
  }
  if (
    !options.databaseHealthy
    || options.databaseErrorCode === 'LOCATION_UNCONFIRMED'
    || options.canOpenDataDir === false
  ) {
    return UNCONFIRMED_DATA_ROOT_LABEL
  }
  return options.loadingFallback ?? '正在读取…'
}

export interface DiagnosticSnapshot {
  appVersion: string
  desktopAvailable: boolean
  databaseHealthy: boolean
  dataRoot: string
  databaseErrorCode?: string | null
  databaseErrorSummary?: string | null
  error?: string | null
  startupLogPath?: string | null
  canOpenDataDir?: boolean
}

/** 构造可供用户一键复制的软件运行与异常诊断摘要 */
export function buildDiagnosticInfoText(snapshot: DiagnosticSnapshot): string {
  const dataRootText = resolveDisplayDataRoot({
    desktopAvailable: snapshot.desktopAvailable,
    dataRoot: snapshot.dataRoot,
    databaseHealthy: snapshot.databaseHealthy,
    databaseErrorCode: snapshot.databaseErrorCode,
    canOpenDataDir: snapshot.canOpenDataDir,
  })
  const lines = [
    '软件名称：TK试题题库',
    `软件版本：v${snapshot.appVersion}`,
    `运行模式：${snapshot.desktopAvailable ? 'Windows · 离线桌面版' : '浏览器演示'}`,
    `数据状态：${snapshot.desktopAvailable ? (snapshot.databaseHealthy ? '数据库正常' : '数据库异常') : '演示数据'}`,
    `数据目录：${dataRootText}`,
  ]
  if (!snapshot.databaseHealthy) {
    if (snapshot.databaseErrorCode) lines.push(`错误代码：${snapshot.databaseErrorCode}`)
    if (snapshot.databaseErrorSummary) lines.push(`错误摘要：${snapshot.databaseErrorSummary}`)
    if (snapshot.error) lines.push(`错误详情：${snapshot.error}`)
    if (snapshot.startupLogPath) lines.push(`启动日志：${snapshot.startupLogPath}`)
  }
  return lines.join('\n')
}

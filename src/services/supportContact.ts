import qrCode from '../assets/support-contact.jpg'

export interface SupportContact {
  display_name: string
  wechat_id: string
  service_hours: string
  qr_code: string
  version: number
}

/** 与云端 `cloud/src/web_admin/support.rs` 及 `cloud/src/support_contact.rs` 对齐的客服联系方式权威校验规则 */
export const SUPPORT_DISPLAY_NAME_MAX_CHARS = 40
export const SUPPORT_SERVICE_HOURS_MAX_CHARS = 80
export const SUPPORT_WECHAT_ID_PATTERN = /^[A-Za-z][A-Za-z0-9_-]{5,19}$/
export const SUPPORT_QR_MAX_LENGTH = 1_398_128
export const SUPPORT_QR_DATA_URL_PATTERN = /^data:image\/(?:jpeg|png);base64,[A-Za-z0-9+/]+={0,2}$/

export const defaultSupportContact: SupportContact = {
  display_name: 'TK试题题库',
  wechat_id: 'Ai_chatgpt_01',
  service_hours: '',
  qr_code: qrCode,
  version: 0,
}

/** 按 Unicode 码点计数，对齐 Rust `str::chars().count()` */
function codePointLength(value: string): number {
  return Array.from(value).length
}

/** 检测是否包含 Unicode 控制字符（U+0000–U+001F、U+007F–U+009F），对齐 Rust `char::is_control` */
function hasControlChar(value: string): boolean {
  for (const ch of value) {
    const code = ch.codePointAt(0)!
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

export function parseSupportContact(value: unknown): SupportContact {
  const data = value as Partial<SupportContact> | null
  if (
    !data
    || typeof data.display_name !== 'string'
    || data.display_name.length > SUPPORT_DISPLAY_NAME_MAX_CHARS * 2
    || !data.display_name.trim()
    || codePointLength(data.display_name.trim()) > SUPPORT_DISPLAY_NAME_MAX_CHARS
    || hasControlChar(data.display_name)
    || typeof data.wechat_id !== 'string'
    || !SUPPORT_WECHAT_ID_PATTERN.test(data.wechat_id)
    || typeof data.service_hours !== 'string'
    || data.service_hours.length > SUPPORT_SERVICE_HOURS_MAX_CHARS * 2
    || codePointLength(data.service_hours.trim()) > SUPPORT_SERVICE_HOURS_MAX_CHARS
    || hasControlChar(data.service_hours)
    || typeof data.qr_code !== 'string'
    || data.qr_code.length > SUPPORT_QR_MAX_LENGTH
    || (data.qr_code !== '' && !SUPPORT_QR_DATA_URL_PATTERN.test(data.qr_code))
    || !Number.isInteger(data.version)
    || Number(data.version) < 1
  ) {
    throw new Error('客服信息格式无效')
  }
  return data as SupportContact
}

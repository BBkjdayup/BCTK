export function canPersistWordImportReview(
  desktopAvailable: boolean,
  documentEntryReview: boolean,
) {
  return desktopAvailable || documentEntryReview
}

export function expectedWordImportReviewParserVersion(
  documentEntryDraft: boolean,
  wordImportParserVersion: string,
  documentEntryParserVersion: string,
) {
  return documentEntryDraft ? documentEntryParserVersion : wordImportParserVersion
}

export function isDocumentEntryReviewDraft(
  sourceFileName: string,
  documentEntrySourceFileName: string,
  parserVersion: string,
  importSessionId?: string | null,
) {
  return !importSessionId && /^w1-ooxml-images-\d+$/u.test(parserVersion)
    && sourceFileName.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')
    === documentEntrySourceFileName.normalize('NFKC').trim().toLocaleLowerCase('zh-CN')
}

param(
  [string]$DocxPath = $env:ZHITIKU_TEST_DOCX
)

$ErrorActionPreference = "Stop"
$projectRoot = Split-Path -Parent $PSScriptRoot

if ([string]::IsNullOrWhiteSpace($DocxPath)) {
  Write-Host "请提供用于真实 Word 解析验证的 .docx 文件路径："
  Write-Host "  方式 1（命令行参数）：pnpm test:word:real -- -DocxPath 'C:\path\to\exam.docx'"
  Write-Host "  方式 2（环境变量）：  `$env:ZHITIKU_TEST_DOCX = 'C:\path\to\exam.docx'; pnpm test:word:real"
  exit 1
}

if (-not (Test-Path -LiteralPath $DocxPath -PathType Leaf)) {
  Write-Error "未找到指定的 DOCX 文件：$DocxPath"
  exit 1
}

$preparedJson = Join-Path ([IO.Path]::GetTempPath()) ("zhitiku-real-word-" + [Guid]::NewGuid().ToString("N") + ".json")
$resolvedDoc = (Resolve-Path -LiteralPath $DocxPath).Path
$previousDoc = $env:ZHITIKU_MATHTYPE_DOCX
$previousOutput = $env:ZHITIKU_MATHTYPE_PREPARED_OUTPUT
$previousJson = $env:ZHITIKU_MATHTYPE_PREPARED_JSON
Push-Location $projectRoot
try {
  $env:ZHITIKU_MATHTYPE_DOCX = $resolvedDoc
  $env:ZHITIKU_MATHTYPE_PREPARED_OUTPUT = $preparedJson
  cargo test --manifest-path src-tauri/Cargo.toml prepares_supplied_mathtype_exam_as_editable_formulas -- --ignored --nocapture
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

  $env:ZHITIKU_MATHTYPE_PREPARED_JSON = $preparedJson
  pnpm exec vitest run src/utils/wordImportExternal.test.ts --reporter=verbose
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
  $env:ZHITIKU_MATHTYPE_DOCX = $previousDoc
  $env:ZHITIKU_MATHTYPE_PREPARED_OUTPUT = $previousOutput
  $env:ZHITIKU_MATHTYPE_PREPARED_JSON = $previousJson
  Pop-Location
  for ($attempt = 0; ; $attempt++) {
    try {
      [IO.File]::Delete($preparedJson)
      break
    } catch [IO.IOException] {
      if ($attempt -ge 8) { throw "无法清理 Word 测试临时文件 $preparedJson ：$($_.Exception.Message)" }
      Start-Sleep -Milliseconds 75
    }
  }
}

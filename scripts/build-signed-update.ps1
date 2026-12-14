param(
    [string]$NotesFile = "",
    [string]$QualityReceipt = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$repoRoot = Split-Path -Parent $PSScriptRoot
$packageJsonPath = Join-Path $repoRoot "package.json"
$package = Get-Content -LiteralPath $packageJsonPath -Raw | ConvertFrom-Json
$version = [string]$package.version
if ($version -notmatch '^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$') {
    throw "package.json 中的软件版本不是有效的 SemVer：$version"
}

$workspaceRoot = Split-Path -Parent $repoRoot
$isTKupWorkspace = Test-Path -LiteralPath (Join-Path $workspaceRoot "TKup.code-workspace") -PathType Leaf
$destinationDirectory = if ($isTKupWorkspace) {
    Join-Path $workspaceRoot "releases\desktop\v$version\update"
} else {
    Join-Path $repoRoot ".codex-tmp\desktop-updates\$version"
}
if (Test-Path -LiteralPath $destinationDirectory) {
    throw "这个版本已有本地签名更新包，不能覆盖。请使用新的版本号。"
}

$qualityScript = Join-Path $workspaceRoot 'tools/release/quality_gate.py'
if (-not $isTKupWorkspace -or -not (Test-Path -LiteralPath $qualityScript -PathType Leaf)) {
    throw '请在完整 TKup 工作区运行签名构建；缺少统一发布检查入口。'
}
$ownsQualityReceipt = [string]::IsNullOrWhiteSpace($QualityReceipt)
if ($ownsQualityReceipt) {
    $QualityReceipt = Join-Path ([IO.Path]::GetTempPath()) ("tk-signing-checks-" + [Guid]::NewGuid().ToString('N') + '.json')
}
try {
if ($ownsQualityReceipt) {
    & python $qualityScript run --scope desktop --receipt $QualityReceipt
} else {
    & python $qualityScript verify --scope desktop --receipt $QualityReceipt
}
if ($LASTEXITCODE -ne 0) { throw '发布检查未通过，已停止签名构建。' }

$keyDirectory = if ($isTKupWorkspace) {
    Join-Path $workspaceRoot "private\updater"
} else {
    Join-Path $env:USERPROFILE ".tauri"
}
$privateKeyPath = Join-Path $keyDirectory "tktiku-updater.key"
$publicKeyPath = "$privateKeyPath.pub"
$passwordPath = Join-Path $keyDirectory "tktiku-updater.password.dpapi"
if (-not (Test-Path -LiteralPath $privateKeyPath -PathType Leaf)) {
    throw "缺少更新签名私钥：$privateKeyPath"
}
if (-not (Test-Path -LiteralPath $passwordPath -PathType Leaf)) {
    throw "缺少由 Windows 当前用户保护的更新签名口令：$passwordPath"
}
if (-not (Test-Path -LiteralPath $publicKeyPath -PathType Leaf)) {
    throw "缺少更新签名公钥：$publicKeyPath"
}

$tauriConfig = Get-Content -LiteralPath (Join-Path $repoRoot "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
$configuredPublicKey = [string]$tauriConfig.plugins.updater.pubkey
$releasePublicKey = (Get-Content -LiteralPath $publicKeyPath -Raw).Trim()
if ($configuredPublicKey.Trim() -ne $releasePublicKey) {
    throw "tauri.conf.json 中的更新公钥与当前发布密钥不一致，已拒绝构建。"
}

$protectedPassword = (Get-Content -LiteralPath $passwordPath -Raw).Trim()
$securePassword = $protectedPassword | ConvertTo-SecureString
$credential = [PSCredential]::new("tktiku-updater", $securePassword)
$plainPassword = $credential.GetNetworkCredential().Password

Push-Location $repoRoot
try {
    $env:TAURI_SIGNING_PRIVATE_KEY = $privateKeyPath
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = $plainPassword
    if (Get-Command pnpm -ErrorAction SilentlyContinue) {
        & pnpm tauri build
    } else {
        & npx --no-install tauri build
    }
    if ($LASTEXITCODE -ne 0) {
        throw "Tauri 发布构建失败，退出码：$LASTEXITCODE"
    }
}
finally {
    Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY -ErrorAction SilentlyContinue
    Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
    $plainPassword = $null
    Pop-Location
}

$bundleDirectory = Join-Path $repoRoot "src-tauri\target\release\bundle\nsis"
$installerName = "TK试题题库_${version}_x64-setup.exe"
$installerPath = Join-Path $bundleDirectory $installerName
$signaturePath = "$installerPath.sig"
if (-not (Test-Path -LiteralPath $installerPath -PathType Leaf)) {
    throw "构建完成但没有找到安装包：$installerPath"
}
if (-not (Test-Path -LiteralPath $signaturePath -PathType Leaf)) {
    throw "构建完成但没有找到更新签名：$signaturePath"
}

& cargo run --quiet --locked --manifest-path (Join-Path $repoRoot "src-tauri\Cargo.toml") --example verify_updater_signature -- $publicKeyPath $installerPath $signaturePath
if ($LASTEXITCODE -ne 0) {
    throw "构建产物的更新签名验证失败，退出码：$LASTEXITCODE"
}

$notes = "TK试题题库 $version 更新"
if ($NotesFile) {
    $resolvedNotes = [IO.Path]::GetFullPath((Join-Path $repoRoot $NotesFile))
    if (-not (Test-Path -LiteralPath $resolvedNotes -PathType Leaf)) {
        throw "更新说明文件不存在：$resolvedNotes"
    }
    $notes = (Get-Content -LiteralPath $resolvedNotes -Raw).Trim()
}

$stagingDirectory = Join-Path ([IO.Path]::GetDirectoryName($destinationDirectory)) (".update-" + [Guid]::NewGuid().ToString('N'))
& python $qualityScript verify --scope desktop --receipt $QualityReceipt
if ($LASTEXITCODE -ne 0) { throw '构建期间源码或检查凭证已改变，已拒绝归档。' }
$filesDirectory = Join-Path $stagingDirectory "files"
New-Item -ItemType Directory -Path $filesDirectory -Force | Out-Null
Copy-Item -LiteralPath $QualityReceipt -Destination (Join-Path $stagingDirectory 'quality-checks.json')
$publicInstallerName = "tktiku-desktop_${version}_windows_x86_64-setup.exe"
$publicInstallerPath = Join-Path $filesDirectory $publicInstallerName
$publicSignaturePath = "$publicInstallerPath.sig"
Copy-Item -LiteralPath $installerPath -Destination $publicInstallerPath -Force
Copy-Item -LiteralPath $signaturePath -Destination $publicSignaturePath -Force

$signature = (Get-Content -LiteralPath $signaturePath -Raw).Trim()
$manifest = [ordered]@{
    version = $version
    notes = $notes
    pub_date = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    platforms = [ordered]@{
        "windows-x86_64" = [ordered]@{
            signature = $signature
            url = "https://api.tktiku.cn/updates/files/$publicInstallerName"
        }
    }
}
$manifestPath = Join-Path $stagingDirectory "latest.json"
$manifestJson = $manifest | ConvertTo-Json -Depth 6
[IO.File]::WriteAllText($manifestPath, $manifestJson, [Text.UTF8Encoding]::new($false))

# Directory.Move refuses an existing destination, including a concurrent build.
[IO.Directory]::Move($stagingDirectory, $destinationDirectory)
$publicInstallerPath = Join-Path $destinationDirectory "files\$publicInstallerName"
$publicSignaturePath = "$publicInstallerPath.sig"
$manifestPath = Join-Path $destinationDirectory "latest.json"
$hash = Get-FileHash -LiteralPath $publicInstallerPath -Algorithm SHA256
[pscustomobject]@{
    Version = $version
    Installer = $publicInstallerPath
    Signature = $publicSignaturePath
    Manifest = $manifestPath
    SizeBytes = (Get-Item -LiteralPath $publicInstallerPath).Length
    SHA256 = $hash.Hash
}
} finally {
    if ($ownsQualityReceipt) { Remove-Item -LiteralPath $QualityReceipt -ErrorAction SilentlyContinue }
}

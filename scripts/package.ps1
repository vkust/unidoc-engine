#requires -Version 5.1
<#
.SYNOPSIS
Builds the release executable and packages it with its OCR models and runtime
DLLs into dist/unidoc-engine-<Version>-windows-x64.zip.

.DESCRIPTION
The zip contains:
  unidoc-engine.exe                     release CLI binary
  onnxruntime.dll                       ONNX Runtime 1.31 (loaded lazily on OCR use)
  onnxruntime_providers_shared.dll      ONNX Runtime provider shim
  pdfium.dll                            PDFium (loaded from next to the exe)
  LICENSE, THIRD_PARTY_LICENSES.txt, README.md
  docs/licenses.md, docs/benchmark.md
  models/manifest.json, models/README.md and every file listed in the manifest

The script verifies the manifest files (size + SHA-256), prints the zip size
and SHA-256, checks that all required entries are present, and fails when the
archive exceeds 104857600 bytes (100 MiB).

.PARAMETER Version
Package version written into the archive name; must match
`unidoc-engine --version` (default 0.1.0).

.PARAMETER OrtLibPath
Directory containing the ONNX Runtime DLLs. Defaults to $env:ORT_LIB_PATH.

.PARAMETER PdfiumDll
Path to pdfium.dll. Defaults to the pdfium-bundled cache copy; when it is
missing, the built executable is run once to materialize it.

.PARAMETER DistDir
Output directory for the zip (default <repo>/dist).

.EXAMPLE
$env:ORT_LIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
powershell -File scripts\package.ps1 -Version 0.1.0
#>
[CmdletBinding()]
param(
    [string]$Version = "0.1.0",
    [string]$OrtLibPath = $env:ORT_LIB_PATH,
    [string]$PdfiumDll = "",
    [string]$DistDir = ""
)

$ErrorActionPreference = "Stop"
$MaxZipBytes = 104857600

$repo = Split-Path -Parent $PSScriptRoot
$cargo = if ($env:CARGO) { $env:CARGO } else { Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe" }
if (-not (Test-Path -LiteralPath $cargo)) { $cargo = "cargo" }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo "target" }
if (-not $DistDir) { $DistDir = Join-Path $repo "dist" }

$staging = $null
Push-Location $repo
try {
    Write-Host "building release binary..."
    & $cargo build --release -p unidoc-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed with exit code $LASTEXITCODE" }

    $exe = Join-Path $targetDir "release\unidoc-engine.exe"
    if (-not (Test-Path -LiteralPath $exe)) { throw "release binary not found: $exe" }

    $versionOutput = (& $exe --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $versionOutput -notmatch [regex]::Escape($Version)) {
        throw "version mismatch: '$versionOutput' does not contain '$Version'"
    }
    Write-Host "binary: $versionOutput"

    $manifestPath = Join-Path $repo "models\manifest.json"
    if (-not (Test-Path -LiteralPath $manifestPath)) { throw "missing models\manifest.json" }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $modelFiles = @()
    foreach ($model in $manifest.models) {
        $file = [string]$model.file
        $path = Join-Path $repo ("models\" + $file)
        if (-not (Test-Path -LiteralPath $path)) {
            throw "missing model file models\$file (run scripts/fetch_models.py --out models)"
        }
        $length = (Get-Item -LiteralPath $path).Length
        if ($model.bytes -and $length -ne [int64]$model.bytes) {
            throw "size mismatch for models\$file`: expected $($model.bytes), got $length"
        }
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($model.sha256 -and $hash -ne ([string]$model.sha256).ToLowerInvariant()) {
            throw "SHA-256 mismatch for models\$file"
        }
        $modelFiles += $file
    }
    if ($modelFiles.Count -eq 0) { throw "models\manifest.json lists no files" }

    if (-not $OrtLibPath) {
        throw "ORT_LIB_PATH is not set; pass -OrtLibPath or set ORT_LIB_PATH to the ONNX Runtime lib directory"
    }
    $runtimeDlls = @("onnxruntime.dll", "onnxruntime_providers_shared.dll")
    foreach ($dll in $runtimeDlls) {
        if (-not (Test-Path -LiteralPath (Join-Path $OrtLibPath $dll))) {
            throw "missing $dll in $OrtLibPath"
        }
    }

    if (-not $PdfiumDll) {
        $PdfiumDll = Join-Path $env:USERPROFILE ".cache\pdfium-bundled\pdfium-8066\pdfium.dll"
    }
    if (-not (Test-Path -LiteralPath $PdfiumDll)) {
        # Let the embedded fallback materialize its cache copy, then retry.
        $probe = Join-Path ([System.IO.Path]::GetTempPath()) ("unidoc-pdfium-probe-" + [guid]::NewGuid().ToString("N") + ".json")
        & $exe parse (Join-Path $repo "tests\fixtures\corpus\01_digital_report.pdf") --json -o $probe | Out-Null
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
        if (-not (Test-Path -LiteralPath $PdfiumDll)) {
            throw "pdfium.dll not found at $PdfiumDll; pass -PdfiumDll"
        }
    }

    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $staging = Join-Path ([System.IO.Path]::GetTempPath()) ("unidoc-package-" + [guid]::NewGuid().ToString("N"))
    $stageModels = Join-Path $staging "models"
    New-Item -ItemType Directory -Force -Path $stageModels | Out-Null

    Copy-Item -LiteralPath $exe -Destination (Join-Path $staging "unidoc-engine.exe")
    Copy-Item -LiteralPath (Join-Path $repo "LICENSE") -Destination $staging
    Copy-Item -LiteralPath (Join-Path $repo "THIRD_PARTY_LICENSES.txt") -Destination $staging
    Copy-Item -LiteralPath (Join-Path $repo "README.md") -Destination $staging
    $stageDocs = Join-Path $staging "docs"
    New-Item -ItemType Directory -Force -Path $stageDocs | Out-Null
    Copy-Item -LiteralPath (Join-Path $repo "docs\licenses.md") -Destination $stageDocs
    Copy-Item -LiteralPath (Join-Path $repo "docs\benchmark.md") -Destination $stageDocs
    foreach ($dll in $runtimeDlls) {
        Copy-Item -LiteralPath (Join-Path $OrtLibPath $dll) -Destination $staging
    }
    Copy-Item -LiteralPath $PdfiumDll -Destination (Join-Path $staging "pdfium.dll")
    Copy-Item -LiteralPath $manifestPath -Destination $stageModels
    Copy-Item -LiteralPath (Join-Path $repo "models\README.md") -Destination $stageModels
    foreach ($file in $modelFiles) {
        Copy-Item -LiteralPath (Join-Path $repo ("models\" + $file)) -Destination $stageModels
    }

    $zipName = "unidoc-engine-$Version-windows-x64.zip"
    $zipPath = Join-Path $DistDir $zipName
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $staging,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )

    $required = @(
        "unidoc-engine.exe", "LICENSE", "THIRD_PARTY_LICENSES.txt", "README.md",
        "docs/licenses.md", "docs/benchmark.md",
        "onnxruntime.dll", "onnxruntime_providers_shared.dll", "pdfium.dll",
        "models/manifest.json", "models/README.md"
    )
    foreach ($file in $modelFiles) { $required += "models/$file" }
    $entryCount = 0
    $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $names = @($zip.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        $entryCount = $names.Count
        $missing = @($required | Where-Object { $names -notcontains $_ })
        if ($missing.Count -gt 0) {
            throw "zip is missing required entries: $($missing -join ', ')"
        }
    } finally {
        $zip.Dispose()
    }

    $size = (Get-Item -LiteralPath $zipPath).Length
    $sha256 = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("archive: {0}" -f $zipPath)
    Write-Host ("entries: {0}" -f $entryCount)
    Write-Host ("size: {0} bytes ({1:N2} MiB)" -f $size, ($size / 1MB))
    Write-Host ("sha256: {0}" -f $sha256)
    if ($size -gt $MaxZipBytes) {
        throw ("archive is {0} bytes, above the {1}-byte (100 MiB) limit" -f $size, $MaxZipBytes)
    }
    Write-Host "package OK"
} finally {
    if ($staging -and (Test-Path -LiteralPath $staging)) {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}

#requires -Version 5.1
<#
.SYNOPSIS
Builds the release executable and packages it with its OCR models and runtime
DLLs into dist/unidoc-engine-<Version>-windows-x64.zip.

.DESCRIPTION
The zip contains 18 entries with forward-slash paths:
  unidoc-engine.exe                     release CLI binary
  onnxruntime.dll                       ONNX Runtime 1.31 (loaded lazily on OCR use)
  onnxruntime_providers_shared.dll      ONNX Runtime provider shim
  pdfium.dll                            PDFium (loaded from next to the exe)
  LICENSE, THIRD_PARTY_LICENSES.txt, README.md
  docs/licenses.md
  models/manifest.json, models/README.md and every file listed in the manifest

docs/benchmark.md is intentionally not shipped: it records the archive size and
SHA-256, so shipping it would make the archive self-referential. It stays in the
repository and README links to it on GitHub.

The script validates the version (strict SemVer, exact `unidoc-engine <Version>`
output), verifies every manifest entry (required fields, size, SHA-256), checks
that THIRD_PARTY_LICENSES.txt lists every model and that relative links in the
shipped docs resolve, resolves PDFium (explicit -PdfiumDll, PDFIUM_PATH,
PDFIUM_LIB_PATH, pdfium-bundled cache, or extracts the embedded copy by probing
the exe) and verifies its pinned SHA-256. It builds the zip with explicit '/'
entry names, verifies the archive entries/hashes/size, writes
dist/<archive>.sha256 and prints the size and SHA-256. The script fails when the
archive exceeds 104857600 bytes (100 MiB).

.PARAMETER Version
Strict SemVer release version (default: version of crates/unidoc-cli/Cargo.toml).
Must equal the `unidoc-engine --version` output.

.PARAMETER OrtLibPath
Directory containing the ONNX Runtime DLLs. Defaults to $env:ORT_LIB_PATH.

.PARAMETER PdfiumDll
Path to pdfium.dll. Defaults to $env:PDFIUM_PATH, $env:PDFIUM_LIB_PATH, the
pdfium-bundled cache (PDFIUM_BUNDLED_CACHE_DIR, XDG_CACHE_HOME or ~/.cache), or
extracts the embedded PDFium copy by running the built exe once.

.PARAMETER DistDir
Output directory for the zip (default <repo>/dist).

.EXAMPLE
$env:ORT_LIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
powershell -File scripts\package.ps1 -Version 0.2.0

.EXAMPLE
powershell -File scripts\package.ps1 -Version 0.2.0 -OrtLibPath $env:ORT_LIB_PATH -PdfiumDll C:\path\pdfium.dll
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$OrtLibPath = $env:ORT_LIB_PATH,
    [string]$PdfiumDll = "",
    [string]$DistDir = ""
)

$ErrorActionPreference = "Stop"
$MaxZipBytes = 104857600
$PdfiumApiVersion = "8066"
# Pinned in pdfium-bundled 0.2.0+pdfium-8066 for windows/x86_64 (see docs/licenses.md).
$PdfiumExpectedSha256 = "d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b"
$SemVerPattern = '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$'

function Get-FileSha256Hex {
    param([Parameter(Mandatory = $true)][string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-StreamSha256Hex {
    param([Parameter(Mandatory = $true)][System.IO.Stream]$Stream)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash($Stream)
        return ([System.BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Find-PdfiumDll {
    param(
        [Parameter(Mandatory = $true)][string]$Repo,
        [Parameter(Mandatory = $true)][string]$Exe,
        [string]$Explicit = ""
    )
    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit -PathType Leaf)) {
            throw "pdfium.dll not found at -PdfiumDll path: $Explicit"
        }
        return (Resolve-Path -LiteralPath $Explicit).Path
    }
    foreach ($envName in @("PDFIUM_PATH", "PDFIUM_LIB_PATH")) {
        $envValue = [Environment]::GetEnvironmentVariable($envName)
        if ($envValue) {
            if (-not (Test-Path -LiteralPath $envValue -PathType Leaf)) {
                throw "$envName points to a missing file: $envValue"
            }
            return (Resolve-Path -LiteralPath $envValue).Path
        }
    }

    $cacheRoots = New-Object System.Collections.Generic.List[string]
    if ($env:PDFIUM_BUNDLED_CACHE_DIR) { $cacheRoots.Add($env:PDFIUM_BUNDLED_CACHE_DIR) }
    if ($env:XDG_CACHE_HOME) { $cacheRoots.Add((Join-Path $env:XDG_CACHE_HOME "pdfium-bundled")) }
    if ($env:USERPROFILE) { $cacheRoots.Add((Join-Path $env:USERPROFILE ".cache\pdfium-bundled")) }
    if ($env:LOCALAPPDATA) {
        $cacheRoots.Add((Join-Path $env:LOCALAPPDATA "pdfium-bundled"))
        $cacheRoots.Add((Join-Path $env:LOCALAPPDATA "cache\pdfium-bundled"))
    }
    $candidates = New-Object System.Collections.Generic.List[string]
    foreach ($root in $cacheRoots) {
        $candidates.Add((Join-Path (Join-Path $root ("pdfium-" + $PdfiumApiVersion)) "pdfium.dll"))
    }
    $candidates.Add((Join-Path (Split-Path -Parent $Exe) "pdfium.dll"))
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }

    Write-Host "pdfium.dll not found in cache; probing the built exe to extract the embedded copy..."
    $fixture = Join-Path $Repo "tests\fixtures\corpus\01_digital_report.pdf"
    if (-not (Test-Path -LiteralPath $fixture -PathType Leaf)) {
        throw "missing fixture for the PDFium probe: $fixture"
    }
    $probe = Join-Path ([System.IO.Path]::GetTempPath()) ("unidoc-pdfium-probe-" + [guid]::NewGuid().ToString("N") + ".json")
    try {
        & $Exe parse $fixture --json -o $probe | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "PDFium probe failed with exit code $LASTEXITCODE"
        }
    } finally {
        Remove-Item -LiteralPath $probe -Force -ErrorAction SilentlyContinue
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    throw "pdfium.dll not found after the probe; pass -PdfiumDll or set PDFIUM_PATH/PDFIUM_BUNDLED_CACHE_DIR"
}

function Assert-RelativeLinksResolve {
    param(
        [Parameter(Mandatory = $true)][string]$StagingDir,
        [Parameter(Mandatory = $true)][string]$Document
    )
    $docPath = Join-Path $StagingDir $Document
    $text = Get-Content -LiteralPath $docPath -Raw -Encoding UTF8
    $baseDir = Split-Path -Parent $Document
    $stagingFull = [System.IO.Path]::GetFullPath($StagingDir).TrimEnd("\") + "\"
    foreach ($match in [regex]::Matches($text, '\]\(([^)\s]+)(?:\s+"[^"]*")?\)')) {
        $target = $match.Groups[1].Value
        if ($target.StartsWith("#") -or $target -match '^[A-Za-z][A-Za-z0-9+.-]*:') {
            continue
        }
        $relative = ($target -split "#")[0]
        if (-not $relative) { continue }
        $combined = if ($baseDir) { Join-Path $baseDir $relative } else { $relative }
        $full = [System.IO.Path]::GetFullPath((Join-Path $StagingDir $combined))
        if (-not $full.StartsWith($stagingFull, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "$Document links outside the archive: $target"
        }
        if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
            throw "$Document links to a file missing from the archive: $target"
        }
    }
}

$repo = Split-Path -Parent $PSScriptRoot
$cargo = if ($env:CARGO) { $env:CARGO } else { Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe" }
if (-not (Test-Path -LiteralPath $cargo)) { $cargo = "cargo" }
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo "target" }
if (-not $DistDir) { $DistDir = Join-Path $repo "dist" }

$staging = $null
$zipPath = $null
$shaPath = $null
$succeeded = $false
Push-Location $repo
try {
    if (-not $Version) {
        $cliCargo = Join-Path $repo "crates\unidoc-cli\Cargo.toml"
        if (-not (Test-Path -LiteralPath $cliCargo -PathType Leaf)) {
            throw "missing $cliCargo; pass -Version explicitly"
        }
        $cliCargoText = Get-Content -LiteralPath $cliCargo -Raw -Encoding UTF8
        if ($cliCargoText -notmatch '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"') {
            throw "cannot read package version from $cliCargo; pass -Version explicitly"
        }
        $Version = $Matches[1]
    }
    if (-not ($Version -cmatch $SemVerPattern)) {
        throw "invalid version '$Version': expected strict SemVer such as 0.2.0"
    }

    Write-Host "building release binary..."
    & $cargo build --release --locked -p unidoc-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release --locked failed with exit code $LASTEXITCODE" }

    $exe = Join-Path $targetDir "release\unidoc-engine.exe"
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "release binary not found: $exe" }

    $versionOutput = (& $exe --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { throw "unidoc-engine --version failed with exit code $LASTEXITCODE" }
    $expectedVersionOutput = "unidoc-engine $Version"
    if ($versionOutput -cne $expectedVersionOutput) {
        throw "version mismatch: '$versionOutput' does not equal '$expectedVersionOutput'"
    }
    Write-Host "binary: $versionOutput"

    $manifestPath = Join-Path $repo "models\manifest.json"
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) { throw "missing models\manifest.json" }
    $manifest = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $modelEntries = @($manifest.models)
    if ($modelEntries.Count -eq 0) { throw "models\manifest.json lists no files" }
    $modelFiles = @()
    $modelSpecs = @{}
    foreach ($model in $modelEntries) {
        $label = "?"
        if ($model.PSObject.Properties["name"] -and $model.name) { $label = [string]$model.name }
        foreach ($field in @("file", "bytes", "sha256", "source", "license")) {
            $prop = $model.PSObject.Properties[$field]
            $value = if ($prop) { $prop.Value } else { $null }
            if ($null -eq $value -or [string]::IsNullOrWhiteSpace([string]$value)) {
                throw "models\manifest.json entry '$label' is missing required field '$field'"
            }
        }
        $file = [string]$model.file
        if (-not $file -or $file -match '[\\/]' -or $file -in @(".", "..")) {
            throw "unsafe model file name in manifest: '$file'"
        }
        if ($modelFiles -contains $file) { throw "duplicate model file in manifest: $file" }
        if (-not ([string]$model.sha256 -cmatch '^[0-9a-fA-F]{64}$')) {
            throw "invalid sha256 for models\$file"
        }
        $expectedBytes = [int64]0
        try {
            $expectedBytes = [int64]$model.bytes
        } catch {
            throw "invalid bytes for models\$file"
        }
        if ($expectedBytes -le 0) { throw "invalid bytes for models\$file" }
        if ($model.PSObject.Properties["role"] -and $model.role -and ([string]$model.role) -notin @("primary", "fallback")) {
            throw "unsupported role '$($model.role)' for models\$file"
        }
        $path = Join-Path (Join-Path $repo "models") $file
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "missing model file models\$file (run scripts/fetch_models.py --out models)"
        }
        $length = (Get-Item -LiteralPath $path).Length
        if ($length -ne $expectedBytes) {
            throw "size mismatch for models\$file`: expected $expectedBytes, got $length"
        }
        $hash = Get-FileSha256Hex $path
        if ($hash -ne ([string]$model.sha256).ToLowerInvariant()) {
            throw "SHA-256 mismatch for models\$file"
        }
        $modelFiles += $file
        $modelSpecs[$file] = @{ Bytes = $expectedBytes; Sha256 = ([string]$model.sha256).ToLowerInvariant() }
    }

    if (-not $OrtLibPath) {
        throw "ORT_LIB_PATH is not set; pass -OrtLibPath or set ORT_LIB_PATH to the ONNX Runtime lib directory"
    }
    $runtimeDlls = @("onnxruntime.dll", "onnxruntime_providers_shared.dll")
    foreach ($dll in $runtimeDlls) {
        $dllPath = Join-Path $OrtLibPath $dll
        if (-not (Test-Path -LiteralPath $dllPath -PathType Leaf)) {
            throw "missing $dll in $OrtLibPath"
        }
        if ((Get-Item -LiteralPath $dllPath).Length -le 0) {
            throw "empty runtime DLL: $dllPath"
        }
    }

    $PdfiumDll = Find-PdfiumDll -Repo $repo -Exe $exe -Explicit $PdfiumDll
    $pdfiumHash = Get-FileSha256Hex $PdfiumDll
    if ($pdfiumHash -ne $PdfiumExpectedSha256) {
        throw "pdfium.dll SHA-256 mismatch at $PdfiumDll`: expected $PdfiumExpectedSha256, got $pdfiumHash"
    }
    Write-Host "pdfium: $PdfiumDll (sha256 $pdfiumHash)"

    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $staging = Join-Path ([System.IO.Path]::GetTempPath()) ("unidoc-package-" + [guid]::NewGuid().ToString("N"))
    $stageModels = Join-Path $staging "models"
    $stageDocs = Join-Path $staging "docs"
    New-Item -ItemType Directory -Force -Path $stageModels | Out-Null
    New-Item -ItemType Directory -Force -Path $stageDocs | Out-Null

    Copy-Item -LiteralPath $exe -Destination (Join-Path $staging "unidoc-engine.exe")
    Copy-Item -LiteralPath (Join-Path $repo "LICENSE") -Destination $staging
    Copy-Item -LiteralPath (Join-Path $repo "THIRD_PARTY_LICENSES.txt") -Destination $staging
    Copy-Item -LiteralPath (Join-Path $repo "README.md") -Destination $staging
    Copy-Item -LiteralPath (Join-Path $repo "docs\licenses.md") -Destination $stageDocs
    foreach ($dll in $runtimeDlls) {
        Copy-Item -LiteralPath (Join-Path $OrtLibPath $dll) -Destination $staging
    }
    Copy-Item -LiteralPath $PdfiumDll -Destination (Join-Path $staging "pdfium.dll")
    Copy-Item -LiteralPath $manifestPath -Destination $stageModels
    Copy-Item -LiteralPath (Join-Path $repo "models\README.md") -Destination $stageModels
    foreach ($file in $modelFiles) {
        Copy-Item -LiteralPath (Join-Path (Join-Path $repo "models") $file) -Destination $stageModels
    }

    $licenseText = Get-Content -LiteralPath (Join-Path $staging "THIRD_PARTY_LICENSES.txt") -Raw -Encoding UTF8
    foreach ($file in $modelFiles) {
        if ($licenseText -notmatch [regex]::Escape("models/$file")) {
            throw "THIRD_PARTY_LICENSES.txt does not list models/$file"
        }
    }
    Assert-RelativeLinksResolve -StagingDir $staging -Document "README.md"
    Assert-RelativeLinksResolve -StagingDir $staging -Document "docs/licenses.md"

    $zipName = "unidoc-engine-$Version-windows-x64.zip"
    $zipPath = Join-Path $DistDir $zipName
    $shaPath = "$zipPath.sha256"
    foreach ($old in @($zipPath, $shaPath)) {
        if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Force }
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $stagingFull = [System.IO.Path]::GetFullPath($staging)
    $stageFiles = @(Get-ChildItem -LiteralPath $staging -Recurse -File | Sort-Object FullName)
    $fileStream = [System.IO.File]::Open($zipPath, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::ReadWrite)
    try {
        $archive = New-Object System.IO.Compression.ZipArchive($fileStream, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($file in $stageFiles) {
                $relative = $file.FullName.Substring($stagingFull.Length).TrimStart("\", "/") -replace "\\", "/"
                $entry = $archive.CreateEntry($relative, [System.IO.Compression.CompressionLevel]::Optimal)
                # Fixed timestamp keeps the archive bytes reproducible for identical inputs.
                $entry.LastWriteTime = [System.DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [System.TimeSpan]::Zero)
                $input = [System.IO.File]::OpenRead($file.FullName)
                try {
                    $output = $entry.Open()
                    try { $input.CopyTo($output) } finally { $output.Dispose() }
                } finally {
                    $input.Dispose()
                }
            }
        } finally {
            $archive.Dispose()
        }
    } finally {
        $fileStream.Dispose()
    }

    $required = @(
        "unidoc-engine.exe", "LICENSE", "THIRD_PARTY_LICENSES.txt", "README.md",
        "docs/licenses.md",
        "onnxruntime.dll", "onnxruntime_providers_shared.dll", "pdfium.dll",
        "models/manifest.json", "models/README.md"
    )
    foreach ($file in $modelFiles) { $required += "models/$file" }
    $expectedSet = @($required | Sort-Object -Unique)
    if ($expectedSet.Count -ne $required.Count) { throw "duplicate expected archive entries" }

    $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $names = New-Object System.Collections.Generic.List[string]
        foreach ($entry in $zip.Entries) {
            $raw = $entry.FullName
            if ($raw -match "\\") { throw "zip entry uses backslash: $raw" }
            if ($raw.StartsWith("/") -or $raw -match "(^|/)\.\.(/|$)" -or $raw -match "//") {
                throw "unsafe zip entry name: $raw"
            }
            $names.Add($raw)
        }
        $dupes = @($names | Group-Object | Where-Object { $_.Count -gt 1 } | ForEach-Object { $_.Name })
        if ($dupes.Count -gt 0) { throw "duplicate zip entries: $($dupes -join ', ')" }
        $missing = @($expectedSet | Where-Object { $names -notcontains $_ })
        if ($missing.Count -gt 0) { throw "zip is missing required entries: $($missing -join ', ')" }
        $unexpected = @($names | Where-Object { $expectedSet -notcontains $_ })
        if ($unexpected.Count -gt 0) { throw "zip has unexpected entries: $($unexpected -join ', ')" }
        foreach ($file in $modelFiles) {
            $entryName = "models/$file"
            $entry = $zip.GetEntry($entryName)
            if (-not $entry) { throw "missing model entry: $entryName" }
            $spec = $modelSpecs[$file]
            if ($entry.Length -ne [int64]$spec.Bytes) {
                throw "zip size mismatch for $entryName`: expected $($spec.Bytes), got $($entry.Length)"
            }
            $entryStream = $entry.Open()
            try { $entryHash = Get-StreamSha256Hex $entryStream } finally { $entryStream.Dispose() }
            if ($entryHash -ne $spec.Sha256) {
                throw "zip SHA-256 mismatch for $entryName"
            }
        }
        $entryCount = $names.Count
    } finally {
        $zip.Dispose()
    }

    $size = (Get-Item -LiteralPath $zipPath).Length
    $sha256 = Get-FileSha256Hex $zipPath
    if ($size -gt $MaxZipBytes) {
        throw ("archive is {0} bytes, above the {1}-byte (100 MiB) limit" -f $size, $MaxZipBytes)
    }
    [System.IO.File]::WriteAllText($shaPath, "$sha256  $zipName`n", [System.Text.UTF8Encoding]::new($false))

    Write-Host ("archive: {0}" -f $zipPath)
    Write-Host ("entries: {0}" -f $entryCount)
    Write-Host ("size: {0} bytes ({1:N2} MiB)" -f $size, ($size / 1MB))
    Write-Host ("sha256: {0}" -f $sha256)
    Write-Host ("sha256 file: {0}" -f $shaPath)
    $succeeded = $true
    Write-Host "package OK"
} finally {
    if (-not $succeeded) {
        foreach ($partial in @($zipPath, $shaPath)) {
            if ($partial -and (Test-Path -LiteralPath $partial)) {
                Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
            }
        }
    }
    if ($staging -and (Test-Path -LiteralPath $staging)) {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}

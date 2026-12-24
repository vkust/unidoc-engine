# Verifies that unidoc-layout's normal dependency tree stays free of PDFium
# and ONNX Runtime so layout analysis can be reused without native engines.
$ErrorActionPreference = "Stop"

$tree = & cargo tree --locked -p unidoc-layout --edges normal --prefix none
if ($LASTEXITCODE -ne 0) {
    Write-Error "cargo tree failed for unidoc-layout (exit $LASTEXITCODE)"
    exit 1
}

$forbidden = '^(unidoc-pdf|pdfium|ort)(\s|-|$)'
$hits = @($tree | Where-Object { $_ -match $forbidden })
if ($hits.Count -gt 0) {
    Write-Host "unidoc-layout normal dependencies must not include PDF/OCR crates:"
    $hits | ForEach-Object { Write-Host "  $_" }
    exit 1
}

Write-Host "ok: unidoc-layout normal tree has no unidoc-pdf, pdfium or ort crates"

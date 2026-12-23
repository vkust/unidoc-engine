# Бенчмарки, гейты и упаковка UniDoc Engine (Phase 1)

Дата прогона: 2026-12-23. Машина: Windows 11, 20 логических CPU, 16 ГБ RAM,
CPU-only (ONNX Runtime 1.31.0), Rust 1.100.1. Бинарник: release-сборка
`unidoc-engine 0.1.0` из этого репозитория; OCR-модели — PP-OCRv5 из
`models/manifest.json`. PdfToAll 0.1.31 вызывал движок через адаптер
`engine=unidoc` (`unidoc-engine parse <файл> --json`).

## Сводка проверок

| Проверка | Команда | Результат |
| --- | --- | --- |
| Форматирование | `cargo fmt --all -- --check` | OK |
| Линтер | `cargo clippy --workspace --all-targets -- -D warnings` | OK, 0 предупреждений |
| Тесты движка | `cargo test --workspace` (с `ORT_DYLIB_PATH` на `onnxruntime.dll`) | 172 passed, 0 failed |
| Лицензии/баны | `cargo deny check licenses bans advisories` | `advisories ok, bans ok, licenses ok` |
| Синтетический корпус | `run_benchmark.py --engines native,unidoc` | 7/7 документов, см. ниже |
| OCR-корпус UDHR | `run_public_benchmark.py --manifest benchmarks/ocr_corpus.json ... --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc` | exit 0, avg OCR F1 0.9927 / order 0.9875 |
| Публичный корпус | `run_public_benchmark.py --engines native,unidoc --max-pages 4 --no-warmup` | 7/7 unidoc, 0 ошибок |
| Гейты `unidoc_gate.py` | `unidoc_gate.py --bin <exe>` | exit 0 |
| Упаковка | `scripts/package.ps1 -Version 0.1.0 -OrtLibPath <ort lib>` | zip 35 840 704 Б, 14 файлов |
| Тесты PdfToAll | `pytest -q` с `UNIDOC_ENGINE_BIN`/`UNIDOC_MODELS_DIR` | 175 passed, 1 skipped (LibreOffice) |

## 1. Синтетический корпус (`benchmarks/corpus`, 7 PDF)

Команда (PdfToAll, venv проекта):

```powershell
$env:UNIDOC_ENGINE_BIN = "$env:TEMP\opencode\unidoc-target\release\unidoc-engine.exe"
$env:UNIDOC_MODELS_DIR = "C:\Users\vkust\Yandex.Disk\projects\unidoc-engine\models"
python benchmarks\run_benchmark.py --engines native,unidoc `
  --markdown docs\unidoc_synthetic_benchmark.md --json benchmarks\unidoc_synthetic_results.json
```

Сводка: `native` — text F1 0.7143, order 0.5762, table recall 0.6000,
cell accuracy 0.6000, 0.84 с; `unidoc` — text F1 **0.9940**, order **0.9940**,
table recall **1.0000**, cell accuracy **0.9875**, 6.66 с (avg 0.951 с).

| Документ | native, с | unidoc, с | Text F1 | Order | Table recall | Cell acc |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| digital_report | 0.076 | 0.051 | 1.000 | 1.000 | 1.000 | 1.000 |
| two_column | 0.057 | 0.042 | 1.000 | 1.000 | 1.000 | 1.000 |
| tables | 0.056 | 0.053 | 1.000 | 1.000 | 1.000 | 1.000 |
| three_column | 0.044 | 0.041 | 1.000 | 1.000 | 1.000 | 1.000 |
| cyrillic_digital | 0.065 | 0.042 | 1.000 | 1.000 | 1.000 | 1.000 |
| scan_cyrillic | 0.333 | 2.934 | 0.9787 | 0.9787 | 1.000 | 0.9375 |
| scan_english | 0.208 | 3.497 | 0.9792 | 0.9792 | 1.000 | 1.000 |

Все цифровые PDF (`digital_report`, `two_column`, `tables`,
`three_column`, `cyrillic_digital`) быстрее `native`, F1/order ≥ 0.99
(для колонок ≥ 0.98/0.95), таблицы совпадают по recall; сканы ≥ 0.95 F1.

## 2. OCR-корпус UDHR (en/ru/fr/es, 2 стр. на язык)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --manifest benchmarks\ocr_corpus.json `
  --engines unidoc --max-pages 2 --no-warmup --title "UniDoc OCR benchmark" `
  --markdown docs\unidoc_ocr_benchmark.md --json benchmarks\unidoc_ocr_results.json `
  --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc
```

Exit code 0, 8/8 документов без ошибок, всего 45.47 с (avg 5.68 с), 29 856
символов. Чистые производные сканы:

| Документ | OCR text F1 | OCR order | Время, с |
| --- | ---: | ---: | ---: |
| scan_udhr_en | 1.0000 | 1.0000 | 9.63 |
| scan_udhr_ru | 0.9805 | 0.9596 | 15.15 |
| scan_udhr_fr | 1.0000 | 1.0000 | 10.18 |
| scan_udhr_es | 0.9904 | 0.9904 | 10.22 |

Средние по 4 сканам: text F1 **0.9927**, order **0.9875** (порог ≥ 0.95).
Цифровые `un_udhr_*` обработаны за 0.07–0.09 с каждый.

## 3. Публичный корпус (7 реальных PDF, первые 4 стр.)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --engines native,unidoc `
  --max-pages 4 --no-warmup --title "UniDoc public benchmark" `
  --markdown docs\unidoc_public_benchmark.md --json benchmarks\unidoc_public_results.json
```

`unidoc` — 7/7 без ошибок, 16.75 с (avg 2.39 с), 89 582 символа, 2 таблицы,
8 изображений; `native` — 7/7, 12.46 с, 85 503 символа, 10 таблиц, 29
изображений. `auto` не изменялся и по-прежнему выбирает `native`/`docling`/
`marker`.

## 4. Гейты `benchmarks/unidoc_gate.py` (PdfToAll)

Команда:

```powershell
python benchmarks\unidoc_gate.py --bin "$env:TEMP\opencode\unidoc-target\release\unidoc-engine.exe" `
  --arctic "C:\Users\vkust\Downloads\Условия полетов в арктике 2022 год.pdf"
```

Exit code 0 (все 4 гейта PASS):

| Гейт | Эталон | Text F1 | Order | Страниц | Таблиц | Порог |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| samples/quarterly-review.pdf | native | 1.0000 | 1.0000 | 3 | 2 | F1 ≥ 0.99, order ≥ 0.99, 2 табл. |
| arXiv ResNet, первые 4 стр. | docling | 0.9932 | 0.9828 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| arXiv BERT, первые 4 стр. | docling | 0.9840 | 0.9744 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| «Условия полетов в арктике 2022», 76 стр. | native | 0.9944 | 0.9938 | 76 | 3 | F1 ≥ 0.99, order ≥ 0.99, 76 стр., 3 табл. |

## 5. Деградированные сканы, «камера» и рукопись (без гейтов, для отчёта)

Тем же `run_public_benchmark.py` с `--engines unidoc --no-warmup`:

| Корпус | Документов | Ср. OCR F1 | Ср. OCR order | Время, с |
| --- | ---: | ---: | ---: | ---: |
| dirty (наклон/шум/JPEG, UDHR en/ru/fr/es) | 4/4 | 0.1290 | 0.0888 | 26.69 |
| camera (перспектива/тени, UDHR en/ru/fr/es) | 4/4 | 0.1135 | 0.0992 | 28.38 |
| handwriting (Gettysburg Address Bliss) | 1/1 | 0.4685 | 0.4336 | 9.55 |

Гейты на эти корпуса в Phase 1 не ставятся: компактные PP-OCRv5-модели
предназначены для чистых сканов и на сильной деградации/рукописи пока
уступают `marker`; числа зафиксированы как исходная точка для развития OCR.
Отчёты: `docs/unidoc_dirty_benchmark.md`, `docs/unidoc_camera_benchmark.md`,
`docs/unidoc_handwriting_benchmark.md` (в PdfToAll).

## 6. Упаковка, холодный старт и память

Команда:

```powershell
$env:ORT_LIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
powershell -File scripts\package.ps1 -Version 0.1.0 -OrtLibPath $env:ORT_LIB_PATH
```

- Архив: `dist/unidoc-engine-0.1.0-windows-x64.zip` (не коммитится, `dist/` в
  `.gitignore`).
- Размер: **35 840 704 Б** (34.18 MiB), лимит 104 857 600 Б выполнен.
- SHA-256: `7fbb9b7be7e05613c942fb9b2dcc4a9c626a6efec283551dffe0476f79e048d3`.
- 14 записей: `unidoc-engine.exe` (12 187 648 Б), `onnxruntime.dll`
  (17 253 176 Б), `onnxruntime_providers_shared.dll` (21 816 Б), `pdfium.dll`
  (7 380 992 Б), `LICENSE`, `README.md`, `models/manifest.json`,
  `models/README.md`, `models/cls.onnx`, `models/det.onnx`,
  `models/rec_cyrillic.onnx`, `models/rec_latin.onnx`,
  `models/cyrillic_dict.txt`, `models/latin_dict.txt`.
  Скрипт сверяет размер и SHA-256 каждого файла из manifest, проверяет
  наличие всех обязательных записей и падает при размере > 100 MiB.

Проверка распакованного архива в чистом каталоге, без переменных
`UNIDOC_MODELS_DIR`/`ORT_DYLIB_PATH`/`PDFIUM_PATH` (модели и DLL ищутся рядом
с exe; `onnxruntime.dll` подгружается лениво только при OCR, `pdfium.dll` —
из каталога exe):

- `unidoc-engine.exe --version` → `unidoc-engine 0.1.0`, exit 0.
- Цифровой `tests/fixtures/corpus/01_digital_report.pdf --json`: холодный
  первый запуск 130.6 мс (распаковка/инициализация), далее 42.0–51.8 мс
  (медиана 48.2 мс), 0 ошибок; пик рабочего множества 20.9 MiB.
- Скан `tests/fixtures/corpus/05_scan_cyrillic.pdf --json` (200 dpi, A4):
  3.13 с, пик рабочего множества **272.2 MiB** (лимит 500 MiB выполнен),
  `scanned=true`, текст содержит «Отчёт», извлечена таблица с 4 колонками.

## 7. Воспроизведение проверок движка

```powershell
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\unidoc-target"
$env:ORT_DYLIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib\onnxruntime.dll"
$env:PATH = "$(Split-Path $env:ORT_DYLIB_PATH);$env:PATH"
cd C:\Users\vkust\Yandex.Disk\projects\unidoc-engine
& $cargo fmt --all -- --check
& $cargo clippy --workspace --all-targets -- -D warnings
& $cargo test --workspace
& $cargo deny check licenses bans advisories
& $cargo build --release
```

`ORT_DYLIB_PATH` нужен тестам и рантайму OCR: `ort` собран с `load-dynamic`,
поэтому DLL можно положить рядом с exe (в архиве) или указать переменной
(в CI workflow `.github/workflows/ci.yml` скачивает ONNX Runtime 1.31.0 и
выставляет `ORT_DYLIB_PATH`/`PATH`).

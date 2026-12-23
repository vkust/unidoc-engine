# uniDoc Engine

Лёгкий локальный движок разбора документов на Rust: цифровые PDF, сканы и
отдельные изображения → JSON `pdftoall-document/1` (текст, строки/раны со
стилями, таблицы, изображения, порядок чтения, ONNX OCR).

Проект — отдельный MIT-движок, подключаемый к
[PdfToAll](https://github.com/vkust/PdfToAll) как экспериментальный движок
`unidoc`. PdfToAll вызывает `unidoc-engine parse <файл> --json` и переводит
JSON в свою модель `Document`; дальше работают штатные рендереры DOCX / XLSX /
PPTX / Markdown.

Дизайн и спецификация:
[docs/superpowers/specs/2026-12-23-rust-universal-engine-design.md](https://github.com/vkust/PdfToAll/blob/4d38724/docs/superpowers/specs/2026-12-23-rust-universal-engine-design.md).
Результаты бенчмарков, гейтов, упаковки и замеров холодного старта/RAM:
[docs/benchmark.md](docs/benchmark.md).

## Структура

- `crates/unidoc-model` — serde-контракт `pdftoall-document/1`;
- `crates/unidoc-pdf` — обёртка PDFium (`pdfium-render` + `pdfium-bundled`):
  текст, глифы/боксы, изображения, векторная графика (включая Form XObject),
  рендер страницы/региона, кэширование `pdfium.dll` рядом с exe;
- `crates/unidoc-ocr` — детектор/распознаватель PP-OCRv5 на ONNX Runtime (`ort`
  с `load-dynamic`), выбор кириллической/латинской модели по боксу;
- `crates/unidoc-layout` — строки/раны, абзацы/заголовки/списки, колонки
  (поиск межколоночных «долин» и порядок чтения), векторные таблицы с
  объединениями/заливками, OCR-раскладка;
- `crates/unidoc-engine` — пайплайн страницы (цифровая/скан), OCR, фоновый
  векторный слой, отдельные изображения (EXIF, TIFF/GIF, прозрачность);
- `crates/unidoc-cli` — бинарник `unidoc-engine` (`parse`, `--version`);
- `scripts/fetch_models.py` — загрузка и SHA-256-проверка OCR-моделей;
- `scripts/package.ps1` — сборка release-бинарника и zip-пакета с моделями и DLL;
- `models/manifest.json`, `models/README.md` — метаданные моделей (сами
  `models/*.onnx` и словари в git не входят).

## Сборка и проверки

Нужен Rust (проверено на 1.100.1) и Python 3.12 для скриптов моделей/упаковки.
`cargo`/`rustc` обычно лежат в `%USERPROFILE%\.cargo\bin`.

```powershell
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\unidoc-target"
cd C:\Users\vkust\Yandex.Disk\projects\unidoc-engine

& $cargo fmt --all -- --check
& $cargo clippy --workspace --all-targets -- -D warnings
& $cargo test --workspace
& $cargo deny check licenses bans advisories
& $cargo build --release -p unidoc-cli
```

Для тестов и OCR-рантайма нужен ONNX Runtime 1.31.0. Крейт `ort` собран с
`load-dynamic`, поэтому DLL подгружается лениво: либо положите
`onnxruntime.dll` и `onnxruntime_providers_shared.dll` рядом с exe, либо
задайте перед запуском:

```powershell
$ort = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
$env:ORT_DYLIB_PATH = "$ort\onnxruntime.dll"
$env:PATH = "$ort;$env:PATH"
```

В CI (`.github/workflows/ci.yml`) ONNX Runtime 1.31.0 скачивается и
распаковывается, после чего `ORT_DYLIB_PATH` и `PATH` выставляются для
`cargo test`. `pdfium.dll` для exe, собранного не через упаковку, берётся из
кэша `pdfium-bundled` или из каталога рядом с exe.

## Модели OCR

Модели не коммитятся: в репозитории только `models/manifest.json` (размеры,
SHA-256, лицензии) и `models/README.md`. Скачать и проверить:

```powershell
python scripts\fetch_models.py --out models
```

Повторный запуск идемпотентен, файлы сверяются по SHA-256. Движок ищет
`manifest.json` и модели в порядке: `--models-dir`, переменная
`UNIDOC_MODELS_DIR`, `<каталог exe>\models`, `<каталог exe>\..\models`,
`.\models`. Если моделей нет, сканированные страницы/изображения возвращают
понятную ошибку (`run scripts/fetch_models.py or set UNIDOC_MODELS_DIR`) с
кодом выхода 3, а не пустой результат. Цифровые PDF работают без моделей.

## Упаковка

```powershell
$env:ORT_LIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
powershell -File scripts\package.ps1 -Version 0.1.0 -OrtLibPath $env:ORT_LIB_PATH
```

Скрипт собирает release-бинарник, проверяет `--version` и каждый файл
`models/manifest.json` по размеру и SHA-256, кладёт в архив:

- `unidoc-engine.exe`, `onnxruntime.dll`, `onnxruntime_providers_shared.dll`,
  `pdfium.dll`;
- `LICENSE`, `README.md`, `models/manifest.json`, `models/README.md` и все
  файлы моделей из manifest.

Результат — `dist/unidoc-engine-<version>-windows-x64.zip` (каталог `dist/`
в `.gitignore`). Скрипт печатает число записей, размер и SHA-256, проверяет
наличие обязательных файлов и завершается ошибкой, если архив больше
104 857 600 Б (100 MiB). Готовый архив самодостаточен: после распаковки в
любой каталог `unidoc-engine.exe` работает без репозитория и без переменных
окружения (модели и DLL лежат рядом).

## Использование

```powershell
# версия
unidoc-engine --version

# разобрать PDF/изображение в JSON-контракт pdftoall-document/1
unidoc-engine parse samples\quarterly-review.pdf --json -o quarterly.json

# явный каталог моделей (для сканов/изображений)
unidoc-engine parse scan.pdf --json -o scan.json --models-dir C:\path\to\models
```

Коды выхода: `0` — успех; `2` — ошибка входного файла (битый/зашифрованный
PDF, неподдерживаемое изображение); `3` — ошибка OCR/моделей или внутренняя
ошибка пайплайна; `1` — ошибка аргументов/IO. Сообщение об ошибке печатается
в stderr строкой `error: ...` (без трейсбека).

Поддерживаемые входы: PDF (цифровые, сканы, смешанные), PNG, JPEG, WebP, BMP,
TIFF (многокадровый; 8/16-бит RGB/RGBA/Gray/GrayA, а также 1-битные
bilevel-сканы Group4/PackBits/LZW и упакованные Gray 2–7 бит), GIF;
для изображений учитываются EXIF-ориентация, прозрачность (компоновка на
белом) и многостраничность. Group3/Fax3-сжатие, palette-indexed
(индексированные по палитре) TIFF и экзотические CMYK/YCbCr-варианты
`tiff`-крейтом не поддерживаются — конвертируйте их в Group4, RGB или
grayscale.

## Интеграция с PdfToAll

PdfToAll ищет бинарник через `UNIDOC_ENGINE_BIN` (или `unidoc-engine` в
`PATH`/рядом с Python), каталог моделей — через `UNIDOC_MODELS_DIR`.
Включается явно: `-e unidoc` в CLI, `engine=unidoc` в API/заданиях или пункт
`UniDoc` в десктоп-оболочке. `auto` пока выбирает только
`native`/`docling`/`marker`; движок не входит в engine pack. Подробности,
переменные и ограничения Phase 1 — в
[PdfToAll docs/unidoc.md](https://github.com/vkust/PdfToAll/blob/main/docs/unidoc.md).

## Лицензии

Код проекта распространяется под MIT (см. [LICENSE](LICENSE)). Разрешённые
лицензии зависимостей, обоснование `Unicode-3.0`/`CDLA-Permissive-2.0` и
лицензии моделей OCR описаны в [docs/licenses.md](docs/licenses.md). В
упаковку входят ONNX Runtime (MIT), PDFium (BSD-3-Clause) и веса/словари
PP-OCR (Apache-2.0); полные тексты лицензий и уведомления собраны в
`THIRD_PARTY_LICENSES.txt`. Zip-архив также содержит `docs/licenses.md` и
`docs/benchmark.md`, поэтому ссылки из README внутри архива работают.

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
Результаты бенчмарков, гейтов, упаковки и замеров холодного старта/RAM — в
репозитории: [docs/benchmark.md](https://github.com/vkust/unidoc-engine/blob/main/docs/benchmark.md)
(в zip-пакет не входит, см. «Упаковка»). Текущая версия — `0.2.0`.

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
& $cargo clippy --locked --workspace --all-targets -- -D warnings
& $cargo test --workspace --locked
& $cargo deny check licenses bans advisories
& $cargo build --release --locked -p unidoc-cli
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

В CI (`.github/workflows/ci.yml`) официальный архив ONNX Runtime 1.31.0
(`onnxruntime-win-x64-1.31.0.zip`, SHA-256
`3958d8a44984160692c1b4ffd0de3cb48f8c39f9d34bb31e433db06e30b82195`)
скачивается, сверяется по SHA-256 до распаковки, после чего выставляются
`ORT_DYLIB_PATH`, `ORT_LIB_PATH` и `PATH` для сборки и `cargo test --locked`.
`pdfium.dll` для exe, собранного не через упаковку, берётся из кэша
`pdfium-bundled` или из каталога рядом с exe.

## CI и релиз

- `.github/workflows/ci.yml` (push/pull_request, права `contents: read`):
  Windows-job проверяет модели (`scripts/fetch_models.py --out models`),
  качает и сверяет ONNX Runtime 1.31.0 по SHA-256, валидирует версию
  (`scripts/check_version.py`), запускает `cargo fmt --all -- --check`,
  `scripts/check_layout_deps.ps1`, `cargo clippy --locked --workspace --all-targets -- -D warnings`
  и `cargo test --workspace --locked`; отдельный Linux-job —
  `cargo deny check licenses bans advisories`.
- `.github/workflows/release.yml` (теги `v*`, плюс ручной `workflow_dispatch`
  для сборки без публикации): версия тега (`v0.2.0` → `0.2.0`) сверяется с
  версией всех workspace-крейтов и `Cargo.lock` через
  `scripts/check_version.py`, затем на Windows x64 MSVC выполняются
  fmt/clippy/test/cargo-deny, release-сборка и
  `scripts/package.ps1 -Version <ver> -OrtLibPath <ort lib>`. Готовый архив
  проверяется `scripts/verify_package.py`, загружается как artifact
  (`unidoc-engine-<ver>-windows-x64.zip` и `.sha256`), а при push тега
  отдельный job с правом `contents: write` публикует GitHub Release с обоими
  файлами через `gh release create`.
- URL релизного ассета:
  `https://github.com/vkust/unidoc-engine/releases/download/v<ver>/unidoc-engine-<ver>-windows-x64.zip`
  и `.zip.sha256`. PdfToAll-установщик (Task 9/11) закрепляет этот URL и
  SHA-256 из `.sha256`; локальная GNU-сборка отличается по байтам и SHA-256 от
  CI MSVC-сборки, поэтому пиновать нужно только артефакт релиза.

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
powershell -File scripts\package.ps1 -Version 0.2.0 -OrtLibPath $env:ORT_LIB_PATH
python scripts\verify_package.py dist\unidoc-engine-0.2.0-windows-x64.zip --version 0.2.0
```

Скрипт проверяет, что `-Version` — строгий SemVer (по умолчанию берётся из
`crates/unidoc-cli/Cargo.toml`) и точно совпадает с выводом
`unidoc-engine --version` (`unidoc-engine 0.2.0`), собирает release-бинарник
(`cargo build --release --locked -p unidoc-cli`), требует у каждой записи
`models/manifest.json` поля `file`, `bytes`, `sha256`, `source`, `license` и
сверяет размер и SHA-256 каждого файла. Затем он кладёт в архив 18 файлов
(имена записей — только с `/`):

- `unidoc-engine.exe`, `onnxruntime.dll`, `onnxruntime_providers_shared.dll`,
  `pdfium.dll`;
- `LICENSE`, `THIRD_PARTY_LICENSES.txt`, `README.md`, `docs/licenses.md`;
- `models/manifest.json`, `models/README.md` и все 8 файлов моделей/словарей
  из manifest (включая fallback `rec_en.onnx` и `en_dict.txt`).

`docs/benchmark.md` намеренно не входит в архив: он фиксирует размер и
SHA-256 самого архива, поэтому остаётся в репозитории (ссылка из README —
на GitHub). Скрипт проверяет, что `THIRD_PARTY_LICENSES.txt` перечисляет все
файлы моделей, а относительные ссылки в `README.md` и `docs/licenses.md`
ведут на файлы внутри архива.

`pdfium.dll` ищется так: `-PdfiumDll`, затем `PDFIUM_PATH`/`PDFIUM_LIB_PATH`,
затем кэш `pdfium-bundled` (`PDFIUM_BUNDLED_CACHE_DIR`, `XDG_CACHE_HOME` или
`~/.cache/pdfium-bundled/pdfium-8066/pdfium.dll`); если файла нет, скрипт
запускает собранный exe на цифровом PDF, чтобы встроенная в бинарник копия
PDFium (`pdfium-bundled/bundled`) распаковалась в кэш. Найденный файл
сверяется с закреплённым SHA-256
`d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b`
(pdfium-8066, windows/x86_64). В CI отдельный `pdfium.dll` скачивать не нужно.

Результат — `dist/unidoc-engine-<version>-windows-x64.zip` и
`dist/unidoc-engine-<version>-windows-x64.zip.sha256` (каталог `dist/` в
`.gitignore`). Скрипт проверяет имена/полноту/хэши записей уже созданного
архива, печатает число записей, размер и SHA-256 и завершается ошибкой, если
архив больше 104 857 600 Б (100 MiB). `scripts/verify_package.py` независимо
проверяет архив через Python `zipfile` (forward-slash имена, точный набор
18 файлов, манифест и SHA-256 моделей, лицензии, ссылки, `.sha256`, лимит
размера). Готовый архив самодостаточен: после распаковки в любой каталог
`unidoc-engine.exe` работает без репозитория и без переменных окружения
(модели и DLL лежат рядом).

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
упаковку входят ONNX Runtime (MIT), PDFium (BSD-3-Clause) и 8 файлов
весов/словарей PP-OCR (Apache-2.0); полные тексты лицензий и уведомления
собраны в `THIRD_PARTY_LICENSES.txt`. Zip-архив также содержит
`docs/licenses.md`, поэтому ссылки из README внутри архива работают;
`docs/benchmark.md` остаётся в репозитории и доступен по ссылке на GitHub.

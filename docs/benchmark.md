# Бенчмарки, гейты и упаковка UniDoc Engine

Финальный отчёт Phase 2: 2026-12-24, версия `0.2.0`. Машина: Windows 11,
20 логических CPU, 16 ГБ RAM, CPU-only (ONNX Runtime 1.31.0), Rust 1.100.1.
Бинарник замеров: release-сборка `unidoc-engine 0.2.0` (локальный GNU-тулчейн;
опубликованный CI-ассет — MSVC-сборка, 43 442 649 Б, SHA-256 `b80dbd97…`).
OCR-модели — 8 файлов из `models/manifest.json` (29 694 871 Б,
включая компактный fallback `rec_en.onnx` + `en_dict.txt`). PdfToAll 0.1.31
вызывал движок через адаптер `engine=unidoc` (`unidoc-engine parse <файл> --json`).
Все гейты Phase 1 и Phase 2 зелёные; пороги не ослаблялись.

## Сводка финальных проверок

| Проверка | Команда | Результат |
| --- | --- | --- |
| Форматирование | `cargo fmt --all -- --check` | exit 0 |
| Линтер | `cargo clippy --locked --workspace --all-targets -- -D warnings` | exit 0, 0 предупреждений |
| Тесты движка | `cargo test --workspace --locked` (ORT + модели) | **256 passed, 0 failed** |
| Лицензии/баны | `cargo deny check licenses bans advisories` | `advisories ok, bans ok, licenses ok` (exit 0) |
| Зависимости layout | `scripts/check_layout_deps.ps1` | `ok: unidoc-layout normal tree has no unidoc-pdf, pdfium or ort crates` |
| Синтетический корпус | `run_benchmark.py --engines native,unidoc` | unidoc 7/7, avg F1/order **0.9947/0.9947**, table recall 1.000, cell acc 0.9875, 7.866 с |
| OCR-корпус UDHR | `run_public_benchmark.py --manifest benchmarks/ocr_corpus.json --engines unidoc --max-pages 2 --no-warmup --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc` | exit 0, 8/8, avg OCR F1 **0.9927** / order **0.9875**, 50.001 с |
| Phase 2 OCR/табличные гейты | `benchmarks/unidoc_phase2_gate.py --bin <exe> --json ... --markdown ...` | exit 0, **все PASS**: dirty 0.9698/0.8847, camera 0.9617/0.9147, handwriting 0.5848/0.5363, tables 8/10 recall 0.8000 FP 0 |
| Публичный корпус | `run_public_benchmark.py --engines native,unidoc --max-pages 4 --no-warmup` | unidoc 7/7 без ошибок, 18.119 с, 89 717 символов, 8 таблиц; auto 7/7 |
| Гейты Phase 1 | `benchmarks/unidoc_gate.py --bin <exe>` | exit 0, **4/4 PASS** (quarterly 1.0/1.0 3 стр./2 табл.; ResNet 0.9931/0.9816; BERT 0.9840/0.9744; arctic 0.9984/0.9981, 76 стр./3 табл.) |
| Упаковка | `scripts/package.ps1 -Version 0.2.0 -OrtLibPath <ort lib>` + `scripts/verify_package.py` | опубликованный CI-ассет v0.2.0: **43 442 649 Б** (41.43 MiB), **18 записей**, SHA-256 `b80dbd97…`; локальная GNU-сборка: 43 213 751 Б, `8f06c8db…`; лимит 100 MiB выполнен |
| Тесты PdfToAll | `pytest -q -o addopts=""` с `UNIDOC_ENGINE_BIN`/`UNIDOC_MODELS_DIR`/`ORT_DYLIB_PATH` | **240 passed, 1 skipped**; без бинарника 2 адаптерных теста пропускаются (238 passed, 3 skipped) |
| Качество PdfToAll | `ruff check src tests packaging benchmarks`; `node --check desktop/web/*.js` | чисто (exit 0) |

## 1. Гейты Phase 2 (release exe, 2026-12-24)

Команда (PdfToAll, venv):

```powershell
$env:UNIDOC_ENGINE_BIN = "$env:TEMP\opencode\unidoc-target\release\unidoc-engine.exe"
$env:UNIDOC_MODELS_DIR = "C:\Users\vkust\Yandex.Disk\projects\unidoc-engine\models"
$env:ORT_DYLIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib\onnxruntime.dll"
python benchmarks\unidoc_phase2_gate.py --bin $env:UNIDOC_ENGINE_BIN `
  --json benchmarks\unidoc_phase2_results.json --markdown docs\unidoc_phase2_gate.md
```

Exit 0, `ok: true`, `failed: []`:

| Гейт | До Phase 2 (baseline) | Финал Phase 2 | Порог / статус |
| --- | --- | --- | --- |
| dirty UDHR (en/ru/fr/es, 1 стр.) avg OCR F1 / order | 0.1290 / 0.0888 | **0.9698 / 0.8847** | ≥ 0.85 / 0.85 PASS |
| camera UDHR (en/ru/fr/es, 1 стр.) avg OCR F1 / order | 0.1135 / 0.0992 | **0.9617 / 0.9147** | ≥ 0.85 / 0.85 PASS |
| handwriting Gettysburg Address (3 стр., рукопись) F1 / order | 0.4685 / 0.4336 | **0.5848 / 0.5363** | ≥ 0.55 / 0.50 PASS |
| таблицы public (4-стр. срезы): unidoc / native, recall, FP | 2 / 10, 0.2000, 0 | **8 / 10, 0.8000, 0** | ≥ 0.80, 0 FP PASS |
| clean OCR UDHR avg F1 / order | 0.9927 / 0.9875 | **0.9927 / 0.9875** | ≥ 0.95 (держать ≥ 0.99) PASS |

Детали по документам:

- **dirty**: en 0.9911/0.8988 (1726 симв., 6.85 с), ru 0.9223/0.7290 (3580,
  10.89 с), fr 0.9728/0.9619 (2150, 7.24 с), es 0.9932/0.9490 (1760, 6.94 с).
- **camera**: en 0.9929/0.9681 (1726, 7.05 с), ru 0.8737/0.7221 (3575, 11.34 с),
  fr 0.9905/0.9823 (2154, 7.55 с), es 0.9898/0.9864 (1761, 7.53 с).
- **handwriting**: Gettysburg Address Bliss copy, 3 стр., 1571 символ,
  13.89 с, 0.5848/0.5363 (baseline 1535 символов / 0.4685/0.4336).
- **tables** (публичный корпус, первые 4 стр.):
  `arxiv_attention` 0/0 (native 0), `arxiv_resnet` 0/0 (0), `arxiv_bert` 0
  против 5 native, `irs_w9` **8** против 5 native, `un_udhr_ru` 0/0 (0),
  `un_udhr_en` 0/0 (0), `scan_udhr_ru` 0/0 (0). Ложных таблиц на документах
  с native=0 нет.

**Почему recall 0.8000 — структурный максимум.** На публичном гейте native
находит 10 «таблиц»: 5 в IRS W-9 и 5 в `arxiv_bert`, но таблицы BERT — это
прямоугольные панели внутри рисунка Figure 1 (архитектура трансформера), а не
таблицы документа; UniDoc сохраняет рисунок как image-блок и обязан выдавать
0 таблиц на arXiv/UDHR (запрет ложных таблиц). Поэтому максимум совпадающих
таблиц при этих ограничениях — 8/10 = 0.80 (все 8 таблиц IRS W-9 найдены).
Порог ≥ 0.80 достигнут ровно, без добавления ложных таблиц.

### Что изменено в Phase 2

- **OCR-предобработка** (`crates/unidoc-ocr/src/preprocess.rs`): оценка
  наклона, выравнивание фона/теней, шумоподавление, апскейл; обратимая карта
  координат возвращает bbox/quad в пиксели исходного изображения. Адаптивно:
  чистые сканы не деградируют.
- **Тайлинг детектора**: при провале/недоборе полного прохода — сетка 2×2 с
  перекрытием 60% и дедупликацией (IoU ≥ 0.45 / containment ≥ 0.70, лимит
  1200 боксов); на чистых страницах не включается.
- **Fallback-распознаватель** `rec_en` (`en_PP-OCRv5_rec_mobile`, Apache-2.0,
  `role: fallback`, высота 68): для не-кириллических строк с уверенностью
  основной модели < 0.88 кроп нормализуется по освещённости и распознаётся
  fallback-моделью; валидный результат заменяет основной. Кандидаты и
  отклонения (PP-OCRv6 small/tiny, en v4, eslav, medium/server) — в
  `models/README.md`.
- **Таблицы/формы**: связность правил 3 pt, секции форм с одной непрерывной
  внешней вертикалью, частичные/открытые границы, тонкие/белые заливки,
  безлинейные таблицы (консервативно), OCR-таблицы с тёмной шапкой/белым
  текстом, исключение текста таблиц из абзацев. Публичный API сохранён.
- **Инженерия**: `unidoc-types` (layout не зависит от `unidoc-pdf`/PDFium/ORT),
  `#![forbid(unsafe_code)]` во всех крейтах, потоковая JSON-сериализация CLI,
  CI с проверкой SHA-256 ONNX Runtime до распаковки и `--locked`,
  `scripts/package.ps1`/`verify_package.py`, release workflow.

## 2. Синтетический корпус (`benchmarks/corpus`, 7 PDF)

Команда (PdfToAll):

```powershell
python benchmarks\run_benchmark.py --engines native,unidoc `
  --markdown docs\unidoc_synthetic_benchmark.md --json benchmarks\unidoc_synthetic_results.json
```

Сводка (отчёт `docs/unidoc_synthetic_benchmark.md`): `native` — 7/7, text F1
0.7143, order 0.5762, table recall 0.6000, cell accuracy 0.6000, 0.892 с
(avg 0.127 с); `unidoc` — 7/7, text F1 **0.9947**, order **0.9947**, table
recall **1.0000**, cell accuracy **0.9875**, 7.866 с (avg 1.124 с). Прогрев:
native 0.083 с, unidoc 0.060 с. Все цифровые PDF (5 из 7) — F1/order 1.000,
recall 1.000; сканы `scan_cyrillic` 0.979/0.979, recall 1.000, cell 0.938,
3.57 с; `scan_english` 0.985/0.985, recall 1.000, cell 1.000, 4.03 с.

## 3. OCR-корпус UDHR (en/ru/fr/es, 2 стр. на язык)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --manifest benchmarks\ocr_corpus.json `
  --engines unidoc --max-pages 2 --no-warmup --title "UniDoc OCR benchmark" `
  --markdown docs\unidoc_ocr_benchmark.md --json benchmarks\unidoc_ocr_results.json `
  --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc
```

Exit 0 (отчёт `docs/unidoc_ocr_benchmark.md`): 8/8 без ошибок, 50.001 с
(avg 6.25 с), 29 856 символов. Чистые производные сканы:

| Документ | OCR text F1 | OCR order | Время, с |
| --- | ---: | ---: | ---: |
| scan_udhr_en | 1.0000 | 1.0000 | 10.94 |
| scan_udhr_ru | 0.9805 | 0.9596 | 16.42 |
| scan_udhr_fr | 1.0000 | 1.0000 | 10.85 |
| scan_udhr_es | 0.9904 | 0.9904 | 11.42 |

Средние по 4 сканам: text F1 **0.9927**, order **0.9875** (порог ≥ 0.95;
цель «держать ≥ 0.99» по F1 выполнена). Цифровые `un_udhr_*` — 0.08–0.12 с
при 100% точности текста.

## 4. Публичный корпус (7 реальных PDF, первые 4 стр.)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --engines native,unidoc `
  --max-pages 4 --no-warmup --title "UniDoc public benchmark" `
  --markdown docs\unidoc_public_benchmark.md --json benchmarks\unidoc_public_results.json
```

Отчёт `docs/unidoc_public_benchmark.md`: `unidoc` — 7/7 без ошибок, 18.119 с
(avg 2.588 с), 89 717 символов, **8 таблиц**, 7 изображений; `native` — 7/7,
12.969 с (avg 1.853 с), 85 503 символа, 10 таблиц, 29 изображений. На
цифровых PDF `unidoc` быстрее native в 4–13 раз (arXiv attention 0.40 с
против 1.72 с, BERT 0.29 против 3.67), на русском скане 16.56 с (OCR).
`auto_routing`: 7/7 совпадений с ожидаемым (`native`/`docling`/`marker`).
`auto` не изменялся.

## 5. Гейты Phase 1: `benchmarks/unidoc_gate.py`

Команда:

```powershell
python benchmarks\unidoc_gate.py --bin "$env:TEMP\opencode\unidoc-target\release\unidoc-engine.exe"
```

Exit 0, 4/4 PASS (пороги Phase 1 без ослабления):

| Гейт | Эталон | Text F1 | Order | Страниц | Таблиц | Порог |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| samples/quarterly-review.pdf | native | 1.0000 | 1.0000 | 3 | 2 | F1 ≥ 0.99, order ≥ 0.99, 2 табл. |
| arXiv ResNet, первые 4 стр. | docling | 0.9931 | 0.9816 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| arXiv BERT, первые 4 стр. | docling | 0.9840 | 0.9744 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| «Условия полетов в арктике 2022», 76 стр. | native | 0.9984 | 0.9981 | 76 | 3 | F1 ≥ 0.99, order ≥ 0.99, 76 стр., 3 табл. |

Если необязательный arctic PDF по умолчанию отсутствует, гейт помечает его
`skipped: true` и не падает; явно переданный несуществующий `--arctic` — FAIL.

## 6. Деградированные сканы, «камера» и рукопись (отчёты)

Тем же `run_public_benchmark.py` с `--engines unidoc --no-warmup` (отчёты и
JSON перегенерированы в Task 11):

| Корпус | Документов | Ср. OCR F1 | Ср. OCR order | Время, с | Отчёт |
| --- | ---: | ---: | ---: | ---: | --- |
| dirty (наклон/шум/JPEG, UDHR en/ru/fr/es) | 4/4 | 0.9698 | 0.8847 | 32.21 | `docs/unidoc_dirty_benchmark.md` |
| camera (перспектива/тени, UDHR en/ru/fr/es) | 4/4 | 0.9617 | 0.9147 | 33.96 | `docs/unidoc_camera_benchmark.md` |
| handwriting (Gettysburg Address Bliss) | 1/1 | 0.5848 | 0.5363 | 13.81 | `docs/unidoc_handwriting_benchmark.md` |

Для сравнения, Phase 1 baseline: dirty 0.1290/0.0888, camera 0.1135/0.0992,
handwriting 0.4685/0.4336. Теперь это гейты Phase 2 (см. раздел 1).

## 7. Упаковка, холодный старт и память

Команда:

```powershell
$env:ORT_LIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib"
powershell -File scripts\package.ps1 -Version 0.2.0 -OrtLibPath $env:ORT_LIB_PATH
python scripts\verify_package.py dist\unidoc-engine-0.2.0-windows-x64.zip --version 0.2.0
```

- **Опубликованный CI-ассет `v0.2.0` (MSVC, релиз 2026-12-24):**
  `unidoc-engine-0.2.0-windows-x64.zip` — **43 442 649 Б (41.43 MiB)**, **18
  записей**; SHA-256
  `b80dbd97281c1a5741b2115f26737400066068093d3883566e8008a1ea3c2e50`
  (`.zip.sha256`: `b80dbd97…  unidoc-engine-0.2.0-windows-x64.zip`). SHA
  закреплён в PdfToAll (`UNIDOC_PACK_SHA256`), установка пакета из UI/API на
  Windows x64 работает по умолчанию без env.
- **Локальная GNU-сборка `0.2.0` (не релизный ассет, для сравнения):**
  `dist/unidoc-engine-0.2.0-windows-x64.zip` (не коммитится, `dist/` в
  `.gitignore`; повторная сборка с теми же входами даёт тот же SHA-256 —
  фиксированный timestamp записей) — **43 213 751 Б (41.21 MiB)**, SHA-256
  `8f06c8dbd60df63a085df789b914a6930f8f6fc40927bf118932394ef848798a`.
  CI (`release.yml`) собирает MSVC-бинарник с другим SHA-256, поэтому для пина
  использован только SHA из опубликованного `.zip.sha256` релиза `v0.2.0`.
- Размер: 43 442 649 Б (CI) / 43 213 751 Б (GNU), лимит 104 857 600 Б (100 MiB)
  выполнен с запасом. 18 записей, только forward-slash имена.
- 18 записей архива (размер в байтах):

  - `unidoc-engine.exe` — 12 478 464;
  - `onnxruntime.dll` — 17 253 176, `onnxruntime_providers_shared.dll` — 21 816;
  - `pdfium.dll` — 7 380 992 (pinned SHA-256
    `d42c452a4cf8ca19a87e9c659d4e05035be742c21696ac13431cf73ac1bbf14b`,
    pdfium-8066 windows/x86_64);
  - `LICENSE` — 1 076, `THIRD_PARTY_LICENSES.txt` — 15 473, `README.md` —
    24 734, `docs/licenses.md` — 5 002;
  - `models/manifest.json` — 3 219, `models/README.md` — 11 927;
  - `models/det.onnx` — 4 819 576, `models/cls.onnx` — 1 018 508,
    `models/rec_cyrillic.onnx` — 8 074 092, `models/rec_latin.onnx` — 7 904 513,
    `models/rec_en.onnx` — 7 872 351, `models/cyrillic_dict.txt` — 2 781,
    `models/latin_dict.txt` — 1 634, `models/en_dict.txt` — 1 416.

  Модели (8 файлов): 29 694 871 Б (28.32 MiB). `docs/benchmark.md` в архив не
  входит (самореференсный размер/SHA), остаётся в репозитории. `package.ps1`
  проверяет манифест по размеру/SHA-256, лицензии/ссылки; `verify_package.py`
  независимо проверяет архив через Python `zipfile`. Лимит 100 MiB
  контролируется обоими скриптами и workflow.

Проверка распакованного финального архива в чистом каталоге (переменные
`UNIDOC_MODELS_DIR`, `ORT_DYLIB_PATH`, `ORT_LIB_PATH`, `PDFIUM_PATH`,
`PDFIUM_LIB_PATH`, `PDFIUM_BUNDLED_CACHE_DIR` очищены; модели и DLL ищутся
рядом с exe):

- `unidoc-engine.exe --version` → `unidoc-engine 0.2.0`, exit 0.
- Цифровой `tests/fixtures/corpus/01_digital_report.pdf --json -o ...`:
  exit 0, **136 мс** (холодный запуск + разбор + запись), 2 страницы, 12
  блоков, 576 символов, schema `pdftoall-document/1`; бюджет ≤300 мс выполнен.
- Скан `tests/fixtures/corpus/05_scan_cyrillic.pdf --json -o ...` (A4, 200 dpi):
  exit 0, **3.44 с**, 1 страница, 4 блока, 168 символов, ошибок нет.

Память (пик `PeakWorkingSet64` процесса release-exe, опрос каждые 5 мс,
`parse ... --json -o <file>`, 2026-12-24; Task 10 мерил 34.8/21.2/283.1 MB,
финальная перепроверка с шумом ±1 MB):

| Документ | Стр. | Пик, MB | Время, с | Бюджет |
| --- | ---: | ---: | ---: | --- |
| «Условия полетов в арктике 2022 год.pdf» (76 стр., цифровой) | 76 | **35.44** | 1.76 | без регрессии |
| `samples/quarterly-review.pdf` (цифровой) | 3 | **21.32** | 0.07 | — |
| `tests/fixtures/corpus/05_scan_cyrillic.pdf` (A4, 200 dpi) | 1 | **283.40** | 3.46 | ≤ 500 МБ PASS |

Основная доля памяти скана — ONNX-модели детектора/распознавателя и рендер
страницы; 76-страничный цифровой PDF укладывается в ~35 МБ. Потоковый вывод
JSON в CLI (`serde_json::to_writer` + `BufWriter`, Task 10) убрал вторую полную
JSON-строку в памяти; JSON-выводы побайтно совпадают с прежними.

## 8. Воспроизведение проверок движка

```powershell
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
$env:CARGO_TARGET_DIR = "$env:TEMP\opencode\unidoc-target"
$env:ORT_DYLIB_PATH = "$env:TEMP\opencode\ort-win-x64-1.31.0\onnxruntime-win-x64-1.31.0\lib\onnxruntime.dll"
$env:ORT_LIB_PATH = Split-Path $env:ORT_DYLIB_PATH
$env:UNIDOC_MODELS_DIR = "C:\Users\vkust\Yandex.Disk\projects\unidoc-engine\models"
$env:PATH = "$(Split-Path $env:ORT_DYLIB_PATH);$env:PATH"
cd C:\Users\vkust\Yandex.Disk\projects\unidoc-engine
& $cargo fmt --all -- --check
& $cargo clippy --locked --workspace --all-targets -- -D warnings
& $cargo test --workspace --locked
& $cargo deny check licenses bans advisories
& $cargo build --release --locked -p unidoc-cli
powershell -File scripts\package.ps1 -Version 0.2.0 -OrtLibPath $env:ORT_LIB_PATH
python scripts\verify_package.py dist\unidoc-engine-0.2.0-windows-x64.zip --version 0.2.0
```

`ORT_DYLIB_PATH` нужен тестам и рантайму OCR: `ort` собран с `load-dynamic`,
поэтому DLL можно положить рядом с exe (в архиве) или указать переменной
(в CI workflow `.github/workflows/ci.yml` скачивает ONNX Runtime 1.31.0,
сверяет SHA-256 zip до распаковки и выставляет `ORT_DYLIB_PATH`/`ORT_LIB_PATH`/`PATH`).

## 9. Известные ограничения

- Рукописный текст остаётся самым слабым местом (F1 0.5848/order 0.5363,
  порог 0.55/0.50 пройден с небольшим запасом); на сильной деградации/камере
  F1 0.87–0.99 по языкам (русские сканы — самые сложные: dirty 0.9223/0.7290,
  camera 0.8737/0.7221).
- Таблицы public: 0.80 — структурный максимум при запрете ложных таблиц
  (см. раздел 1); безлинейные таблицы ищутся консервативно, сложные
  нестандартные формы могут не распознаваться/дробиться; таблицы BERT в
  arXiv остаются частью image-блока (0 таблиц), как и требует гейт.
- Модели: кириллица + латиница; fallback `rec_en` включается только для
  не-кириллических строк с уверенностью <0.88 (после нормализации кропа) и
  заменяет результат только валидным текстом; другие письменности не
  поддерживаются.
- Изображения: TIFF Group3/Fax3 и palette-indexed TIFF, экзотические
  CMYK/YCbCr-варианты `tiff`-крейтом не поддерживаются; base64 в JSON даёт
  крупный вывод на больших сканах.
- Только CPU/офлайн; GPU не используется. Релиз `v0.2.0` опубликован
  2026-12-24 (CI-ассет 43 442 649 Б, SHA-256 `b80dbd97…`), SHA закреплён в
  PdfToAll (`UNIDOC_PACK_SHA256`), установка из UI/API на Windows x64 работает
  по умолчанию. `auto` PdfToAll с 2026-12-24 использует установленный `unidoc`
  (Этапы A+B1+C), сам ничего не скачивает и не ставит.

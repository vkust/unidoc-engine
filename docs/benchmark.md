# Бенчмарки, гейты и упаковка UniDoc Engine

Дата первого прогона: 2026-12-24 (Phase 1). Обновлено 2026-12-24 после
Phase 2 Task 3 (тайлинг детектора, компактный fallback-распознаватель
`rec_en`, повторная проверка гейтов и упаковки). Машина: Windows 11,
20 логических CPU, 16 ГБ RAM, CPU-only (ONNX Runtime 1.31.0), Rust 1.100.1.
Бинарник: release-сборка `unidoc-engine 0.1.0` из этого репозитория;
OCR-модели — PP-OCRv5 из `models/manifest.json` (+ опциональный fallback
`rec_en`). PdfToAll 0.1.31 вызывал движок через адаптер `engine=unidoc`
(`unidoc-engine parse <файл> --json`).

## Сводка проверок

| Проверка | Команда | Результат |
| --- | --- | --- |
| Форматирование | `cargo fmt --all -- --check` | OK |
| Линтер | `cargo clippy --workspace --all-targets -- -D warnings` | OK, 0 предупреждений |
| Тесты движка | `cargo test --workspace` (с `ORT_DYLIB_PATH` на `onnxruntime.dll`) | 213 passed, 0 failed |
| Лицензии/баны | `cargo deny check licenses bans advisories` | `advisories ok, bans ok, licenses ok` |
| Синтетический корпус | `run_benchmark.py --engines native,unidoc` | 7/7, avg F1/order 0.994/0.994, recall 1.000 |
| OCR-корпус UDHR | `run_public_benchmark.py --manifest benchmarks/ocr_corpus.json ... --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc` | exit 0, avg OCR F1 0.9927 / order 0.9875 (46.51 с) |
| Phase 2 OCR-гейты | `unidoc_phase2_gate.py --bin <exe>` | dirty PASS 0.9698/0.8847, camera PASS 0.9617/0.9147, handwriting PASS 0.5848/0.5363; tables 2/10 (FAIL, Task 5/6) |
| Публичный корпус | `run_public_benchmark.py --engines native,unidoc --max-pages 4 --no-warmup` | 7/7 unidoc, 0 ошибок |
| Гейты `unidoc_gate.py` | `unidoc_gate.py --bin <exe>` | exit 0, 4/4 PASS (quarterly 1.0/1.0, ResNet 0.9931/0.9816, BERT 0.9840/0.9744, arctic 0.9984/0.9981, 76 стр./3 табл.) |
| Упаковка | `scripts/package.ps1 -Version 0.1.0 -OrtLibPath <ort lib>` | zip **43 133 817 Б** (41.14 MiB), 19 файлов, лимит 100 MiB выполнен |
| Тесты PdfToAll | `pytest -q` с `UNIDOC_ENGINE_BIN`/`UNIDOC_MODELS_DIR` | не перепроверялись в Task 3 (PdfToAll не изменялся; Phase 1 — 178 passed, 1 skipped) |

## Обновление Phase 2 Task 3 (2026-12-24): тайлинг детектора и компактный fallback

Изменения: в `unidoc-ocr` добавлены детекция по перекрывающейся сетке
2×2 (overlap 60%, upscale плиток до 960 px) с дедупликацией IoU ≥ 0.45 /
containment ≥ 0.70, отбрасыванием обрезанных на внутренней границе плитки
боксов и лимитом 1200 боксов; тайлинг включается только если полный проход
не нашёл боксов на странице с тёмными чернилами или нашёл меньше половины
оценённых текстовых полос на плотной странице (≥ 8 полос). На публичном
корпусе (чистые сканы 29/24 бокса при 34/28 полосах, dirty 53/7, camera
53/2, рукопись 18–19/24–25, IRS W-9 105–140/63–68) условие не сработало —
чистые страницы не платят за плитки. Добавлены опциональные `role` и
`height` в манифесте и компактный fallback `rec_en` (`en_PP-OCRv5_rec_mobile`,
7 872 351 Б + словарь 1 416 Б, Apache-2.0): для не-кириллических строк с
уверенностью основного распознавания < 0.88 кроп нормализуется по
освещённости (деление на фон + растяжка контраста), масштабируется до высоты
68 px и распознаётся fallback-моделью; валидный результат заменяет основной.
`scripts/fetch_models.py` скачивает и проверяет 8 файлов (идемпотентно).

Гейты Phase 2 (`unidoc_phase2_gate.py`, release exe, 2026-12-24):

| Гейт | До (Phase 1/2 baseline) | После Task 3 | Порог / статус |
| --- | --- | --- | --- |
| dirty avg OCR F1 / order | 0.9696 / 0.8849 | **0.9698 / 0.8847** | ≥ 0.85/0.85 PASS |
| camera avg OCR F1 / order | 0.9617 / 0.9147 | **0.9617 / 0.9147** | ≥ 0.85/0.85 PASS |
| handwriting F1 / order | 0.4685 / 0.4336 | **0.5848 / 0.5363** | ≥ 0.55/0.50 PASS |
| tables unidoc / native, recall, FP | 2 / 10, 0.2000, [] | 2 / 10, 0.2000, [] | ≥ 0.80 FAIL (Task 5/6) |
| clean OCR UDHR avg F1 / order | 0.9927 / 0.9875 | **0.9927 / 0.9875** | ≥ 0.95 (держать ≥ 0.99) PASS |

Детали по документам после Task 3: dirty en 0.9911/0.8988, ru 0.9223/0.7290,
fr 0.9728/0.9619, es 0.9932/0.9490; camera en 0.9929/0.9681, ru
0.8737/0.7221, fr 0.9905/0.9823, es 0.9898/0.9864; handwriting 1571 символ,
13.21 с (было 9.63 с); clean scan_udhr_en 1.000/1.000, ru 0.9805/0.9596, fr
1.000/1.000, es 0.9904/0.9904 (46.51 с против 48.56 с до, без изменений
символов 29 856). Синтетический корпус: 7/7, avg F1/order 0.994/0.994,
table recall 1.000, cell accuracy 0.988, 7.50 с. `unidoc_gate.py`: 4/4 PASS
(quarterly 1.0/1.0 3 стр./2 табл.; arXiv ResNet 0.9931/0.9816; arXiv BERT
0.9840/0.9744; arctic 0.9984/0.9981, 76 стр./3 табл.).

Кандидаты моделей (подробности, URL, лицензии, SHA-256 и отказы — в
`models/README.md`): принят `en_PP-OCRv5_rec_mobile` как fallback (дал
+0.1163 F1 / +0.1027 order к рукописи, не затронув clean/dirty/camera);
отклонены как замена основных моделей `PP-OCRv6_rec_small` (handwriting
0.5052/0.4843, clean 0.9903/0.9851, dirty 0.9597/0.8736), `PP-OCRv6_rec_tiny`
(0.3542/0.3090), `en_PP-OCRv4_rec_mobile` (0.1550/0.1096),
`eslav_PP-OCRv5_rec_mobile` (clean_ru 0.9756/0.9546, dirty_ru 0.9190/0.7277,
camera_ru 0.8800/0.7179 — смешанно, без выигрыша). Серверные/medium веса
(84.6/76.6/16.6 МБ и др.) не загружались: не проходят бюджет 100 MiB и/или
не содержат кириллицу. Итог: 8 файлов моделей общим размером **29 694 871 Б**
(28.32 MiB), zip **43 133 817 Б** (41.14 MiB) — в пределах 104 857 600 Б.

## 1. Синтетический корпус (`benchmarks/corpus`, 7 PDF)

Команда (PdfToAll, venv проекта):

```powershell
$env:UNIDOC_ENGINE_BIN = "$env:TEMP\opencode\unidoc-target\release\unidoc-engine.exe"
$env:UNIDOC_MODELS_DIR = "C:\Users\vkust\Yandex.Disk\projects\unidoc-engine\models"
python benchmarks\run_benchmark.py --engines native,unidoc `
  --markdown docs\unidoc_synthetic_benchmark.md --json benchmarks\unidoc_synthetic_results.json
```

Сводка: `native` — text F1 0.7143, order 0.5762, table recall 0.6000,
cell accuracy 0.6000, 0.88 с; `unidoc` — text F1 **0.9940**, order **0.9940**,
table recall **1.0000**, cell accuracy **0.9875**, 7.72 с (avg 1.103 с).

| Документ | Стр. | native, с | native, мс/стр | unidoc, с | unidoc, мс/стр | Text F1 | Order | Table recall | Cell acc |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| digital_report | 2 | 0.071 | 35.5 | 0.055 | 27.5 | 1.000 | 1.000 | 1.000 | 1.000 |
| two_column | 1 | 0.055 | 55.0 | 0.048 | 48.0 | 1.000 | 1.000 | 1.000 | 1.000 |
| tables | 1 | 0.058 | 58.0 | 0.056 | 56.0 | 1.000 | 1.000 | 1.000 | 1.000 |
| three_column | 1 | 0.045 | 45.0 | 0.043 | 43.0 | 1.000 | 1.000 | 1.000 | 1.000 |
| cyrillic_digital | 1 | 0.069 | 69.0 | 0.048 | 48.0 | 1.000 | 1.000 | 1.000 | 1.000 |
| scan_cyrillic | 1 | 0.391 | 391.0 | 3.531 | 3531.0 | 0.9787 | 0.9787 | 1.000 | 0.9375 |
| scan_english | 1 | 0.186 | 186.0 | 3.943 | 3943.0 | 0.9792 | 0.9792 | 1.000 | 1.000 |

Мс/стр = `seconds * 1000 / число страниц` PDF. Все цифровые PDF
(`digital_report`, `two_column`, `tables`, `three_column`, `cyrillic_digital`)
быстрее `native` по секундам и мс/стр, F1/order ≥ 0.99 (для колонок
≥ 0.98/0.95), таблицы совпадают по recall; сканы ≥ 0.95 F1.

## 2. OCR-корпус UDHR (en/ru/fr/es, 2 стр. на язык)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --manifest benchmarks\ocr_corpus.json `
  --engines unidoc --max-pages 2 --no-warmup --title "UniDoc OCR benchmark" `
  --markdown docs\unidoc_ocr_benchmark.md --json benchmarks\unidoc_ocr_results.json `
  --check --min-f1 0.95 --min-order 0.95 --check-engines unidoc
```

Exit code 0, 8/8 документов без ошибок, всего 47.97 с (avg 6.00 с), 29 856
символов. Чистые производные сканы:

| Документ | OCR text F1 | OCR order | Время, с |
| --- | ---: | ---: | ---: |
| scan_udhr_en | 1.0000 | 1.0000 | 12.56 |
| scan_udhr_ru | 0.9805 | 0.9596 | 15.06 |
| scan_udhr_fr | 1.0000 | 1.0000 | 8.88 |
| scan_udhr_es | 0.9904 | 0.9904 | 10.64 |

Средние по 4 сканам: text F1 **0.9927**, order **0.9875** (порог ≥ 0.95).
Цифровые `un_udhr_*` обработаны за 0.18–0.25 с каждый.

## 3. Публичный корпус (7 реальных PDF, первые 4 стр.)

Команда:

```powershell
python benchmarks\run_public_benchmark.py --engines native,unidoc `
  --max-pages 4 --no-warmup --title "UniDoc public benchmark" `
  --markdown docs\unidoc_public_benchmark.md --json benchmarks\unidoc_public_results.json
```

`unidoc` — 7/7 без ошибок, 17.37 с (avg 2.48 с), 89 591 символ, 2 таблицы,
8 изображений; `native` — 7/7, 12.63 с (avg 1.80 с), 85 503 символа, 10
таблиц, 29 изображений. `auto` не изменялся и по-прежнему выбирает
`native`/`docling`/`marker`.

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
| arXiv ResNet, первые 4 стр. | docling | 0.9931 | 0.9816 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| arXiv BERT, первые 4 стр. | docling | 0.9840 | 0.9744 | 4 | 0 | F1 ≥ 0.98, order ≥ 0.95 |
| «Условия полетов в арктике 2022», 76 стр. | native | 0.9984 | 0.9981 | 76 | 3 | F1 ≥ 0.99, order ≥ 0.99, 76 стр., 3 табл. |

Если необязательный arctic PDF по пути по умолчанию отсутствует, гейт
помечает его `skipped: true` в JSON и не завершается ошибкой. Явно переданный
`--arctic <несуществующий путь>` — ошибка гейта (FAIL, exit 1) наряду с
реальными нарушениями порогов.

## 5. Деградированные сканы, «камера» и рукопись (без гейтов, для отчёта)

Тем же `run_public_benchmark.py` с `--engines unidoc --no-warmup`:

| Корпус | Документов | Ср. OCR F1 | Ср. OCR order | Время, с |
| --- | ---: | ---: | ---: | ---: |
| dirty (наклон/шум/JPEG, UDHR en/ru/fr/es) | 4/4 | 0.1290 | 0.0888 | 26.80 |
| camera (перспектива/тени, UDHR en/ru/fr/es) | 4/4 | 0.1135 | 0.0992 | 29.36 |
| handwriting (Gettysburg Address Bliss) | 1/1 | 0.4685 | 0.4336 | 10.17 |

Гейты на эти корпуса в Phase 1 не ставятся: компактные PP-OCRv5-модели
предназначены для чистых сканов и на сильной деградации/рукописи пока
уступают `marker`; числа зафиксированы как исходная точка для развития OCR.
Актуальные значения Phase 2 Task 3 (dirty 0.9698/0.8847, camera
0.9617/0.9147, handwriting 0.5848/0.5363) — в разделе обновления выше.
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
- Размер: **43 133 817 Б** (41.14 MiB), лимит 104 857 600 Б выполнен (в
  Phase 1 без fallback-модели было 35 857 646 Б). Значение и SHA-256 ниже
  измерены при упаковке до добавления этого раздела в документацию; Task 11
  пересчитает финальный архив после всех правок docs.
- SHA-256: `da2a2e5bde65933aaf608273455be31ad663421cdfd90d47cb87f01ed995d3ed`.
- 19 записей: `unidoc-engine.exe` (12 200 448 Б), `onnxruntime.dll`
  (17 253 176 Б), `onnxruntime_providers_shared.dll` (21 816 Б), `pdfium.dll`
  (7 380 992 Б), `LICENSE`, `THIRD_PARTY_LICENSES.txt` (MIT ONNX Runtime,
  BSD-3-Clause PDFium, Apache-2.0 PP-OCR weights + full license texts),
  `README.md`, `docs/licenses.md`, `docs/benchmark.md`, `models/manifest.json`,
  `models/README.md` и файлы моделей:
  - `models/det.onnx` — 4 819 576 Б;
  - `models/cls.onnx` — 1 018 508 Б;
  - `models/rec_cyrillic.onnx` — 8 074 092 Б;
  - `models/rec_latin.onnx` — 7 904 513 Б;
  - `models/cyrillic_dict.txt` — 2 781 Б;
  - `models/latin_dict.txt` — 1 634 Б;
  - `models/rec_en.onnx` — 7 872 351 Б (fallback, Phase 2 Task 3);
  - `models/en_dict.txt` — 1 416 Б.
  Итого модели: 29 694 871 Б (28.32 MiB). Скрипт сверяет размер и SHA-256
  каждого файла из manifest, проверяет наличие всех обязательных записей и
  падает при размере > 100 MiB.

Проверка распакованного архива в чистом каталоге, без переменных
`UNIDOC_MODELS_DIR`/`ORT_DYLIB_PATH`/`PDFIUM_PATH` (модели и DLL ищутся рядом
с exe; `onnxruntime.dll` подгружается лениво только при OCR, `pdfium.dll` —
из каталога exe):

- `unidoc-engine.exe --version` → `unidoc-engine 0.1.0`, exit 0.
- Цифровой `tests/fixtures/corpus/01_digital_report.pdf --json`: холодный
  первый запуск 162.2 мс (распаковка/инициализация), далее 48.9–56.6 мс
  (медиана 51.5 мс), 0 ошибок; пик рабочего множества 20.9 MiB.
- Скан `tests/fixtures/corpus/05_scan_cyrillic.pdf --json` (200 dpi, A4):
  3.27 с, пик рабочего множества **271.3 MiB** (лимит 500 MiB выполнен),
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

## 8. Векторные таблицы и формы (Phase 2 Task 5)

Диагностика публичного табличного гейта (`unidoc_phase2_gate.py`, первые
4 стр. каждого PDF, `benchmarks/public_corpus/`):

- `arxiv_bert`: 5 «таблиц» native — это не академические таблицы, а
  прямоугольные боксы внутри Figure 1 (синие/жёлтые/зелёные панели
  архитектуры BERT); `arxiv_attention` и `arxiv_resnet` — 0. UniDoc
  сохраняет рисунок как image-блок и не превращает его в таблицы (0).
- `irs_w9` (W-9): native находит 5 таблиц (частичная сетка полей, SSN, вложенная
  SSN-подсетка, EIN, таблица IF/THEN на стр. 3). UniDoc теперь находит **8**:
  на стр. 1 три секции формы (поля 1–2; 3a/3b + правая колонка 4; поля 5–7 +
  Requester), сетка SSN (строка-подпись + 7/9 боксов через зазор 2 pt), сетка
  EIN, строка подписи; на стр. 3 таблица IF/THEN; на стр. 4 двухколоночная
  таблица «IF the payment is for… / THEN the payment is exempt for…» с
  открытыми боковыми границами (native её пропускает).
- `un_udhr_ru`, `un_udhr_en`, `scan_udhr_ru`: 0 у обоих движков.

Что изменено в `crates/unidoc-layout/src/tables.rs`:

- `JOIN_TOLERANCE = 3 pt` для связности правил (зазор между подписью и
  боксами цифр), при этом кластеризация координат остаётся 1 pt — диаграммы
  ResNet не сшиваются в ложные сетки; тонкие пустые полосы ≤3 pt без правил и
  текста схлопываются.
- Секции формы разделяются только у компонента с **одной** непрерывной
  внешней вертикальной границей и при смене ширины опорных горизонтальных
  правил между полосами строк (у W-9 это секции полей 1–2 / 3a–3b+4 / 5–7).
  Закрытые таблицы и таблицы с частичными внешними границами (0 внешних
  вертикалей, booktabs-стиль) остаются одной таблицей, даже если внутренние
  разделители пропадают в merged-строках: ResNet Table 1 на стр. 5 — одна
  таблица 9×7 (было 3 фрагмента), Table 6 на стр. 7 — одна 5×4; на стр. 5–7
  ResNet было 13 таблиц (включая 3 plot-axis), стало 7; Plot/диаграммы
  отсекаются белыми штрихами, минимальной длиной правила 2 pt и проверкой
  диагональных/кривых примитивов внутри bbox (≥4 → рисунок, не таблица).
- Частичные границы: при отсутствии внешних вертикалей (или только одном
  внутреннем разделителе) крайние колонки восстанавливаются по повторяющимся
  концам горизонтальных правил (≥2 уровня строк и ≥60% граничных правил
  группы); одиночные подчёркивания/letterhead не проходят порог.
- Borderless-эвристика: ≥4 выровненных строк и ≥2 колонок, короткие ячейки
  ≤5 слов, зазор ≥10 pt, выравнивание левого/правого края и обязательная
  правая колонка с сильным числовым признаком (дробные/валюта/процент/суффикс;
  ≥60% ячеек). Проза, две колонки и короткие 3-колоночные раскладки
  (авторы/чеклисты) отбрасываются. Bbox ячейки прижат к её контенту, а не
  начинается в gutter предыдущей колонки; при отсутствии векторных таблиц
  символы не клонируются. Текст таблиц исключается из абзацев.
- Фикстуры и генератор: `scripts/make_form_fixtures.py` →
  `tests/fixtures/form_grid.pdf` (несколько сеток, merged cells, белые
  заливки, частичная рамка, зазор 2 pt, вертикальный заголовок, чекбоксы и
  одиночная рамка-не-таблица), `borderless_table.pdf`,
  `prose_no_tables.pdf` (letterhead/подчёркивание/две колонки/рамка),
  `short_cells_layout.pdf` (негатив: 3 колонки коротких слов без чисел),
  `partial_outer_table.pdf` (регрессия: таблица без внешних вертикалей с
  merged-строками остаётся одной).

Проверка (release exe, `unidoc_phase2_gate.py --bin …`): exit 0, все гейты
PASS — dirty 0.9698/0.8847, camera 0.9617/0.9147, handwriting
0.5848/0.5363, tables **unidoc 8 / native 10, recall 0.8000, ложных таблиц
0** (на native=0 документах: attention, resnet, BERT, UDHR ru/en, scan — 0).
`unidoc_gate.py`: 4/4 PASS (quarterly 1.0/1.0, 2 табл.; ResNet 0.9931/0.9816;
BERT 0.9840/0.9744; arctic 0.9984/0.9981, 76 стр., 3 табл.). Синтетика
`run_benchmark.py --engines unidoc`: 7/7, avg F1/order 0.9947/0.9947, table
recall 1.000, cell accuracy 0.9875. `unidoc` на полном `arxiv_resnet.pdf`:
15 таблиц (было 24), на срезе стр. 5–7 — 7 (было 13; plot-axis и split
header/body устранены); первые 4 стр. ResNet по-прежнему 0 таблиц (гейт).
`cargo test --workspace`: 237 passed, 0 failed; `cargo fmt --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check
licenses bans advisories` — чисто.

## 9. Память и сериализация (Phase 2 Task 10)

Замер пика рабочего множества (PeakWorkingSet64) процесса release-сборки
`unidoc-engine 0.2.0` на Windows 11 (20 логических CPU, 16 ГБ RAM), вывод
`parse ... --json -o <file>`, опрос `WorkingSet64`/`PeakWorkingSet64` каждые
5 мс; модели OCR — `models/manifest.json`, `UNIDOC_MODELS_DIR`/`ORT_DYLIB_PATH`
заданы. Значения — MB (1 MB = 1 048 576 Б).

| Документ | Стр. | До Task 10 | После Task 10 | Время до → после | Бюджет |
| --- | ---: | ---: | ---: | ---: | --- |
| `Условия полетов в арктике 2022 год.pdf` (76 стр., цифровой) | 76 | 35.9 MB | **34.8 MB** | 1.71 → 1.67 с | зафиксировано, без регрессии |
| `samples/quarterly-review.pdf` (цифровой) | 3 | 21.2 MB | **21.2 MB** | 0.07 → 0.08 с | — |
| `tests/fixtures/corpus/05_scan_cyrillic.pdf` (A4, 200 dpi) | 1 | 283.1 MB | **283.1 MB** | 3.58 → 3.45 с | ≤ 500 MB PASS |

Пик на 76-страничном arctic — около 35 MB (запас >10× до 500 MB), на A4-скане
200 dpi — 283.1 MB (270.0 MiB; основная доля — загруженные ONNX-модели
детектора/распознавателя и рендер страницы), бюджет 500 MB выполнен.
JSON-выводы до/после побайтно совпадают (`arctic` 3 116 701 символов,
`quarterly` 146 756, `scan` 7 939), т.е. оптимизация не изменила контракт.

Изменения Task 10:

- `crates/unidoc-cli/src/main.rs`: `serde_json::to_writer` + `BufWriter`
  вместо `serde_json::to_string` (не строится вторая полная JSON-строка в
  памяти; для stdout сохранён завершающий перевод строки, для `-o` — те же
  байты; ошибки записи/сериализации остаются `EngineError::Io`/`Json`);
- `crates/unidoc-engine/src/pdf_pipeline.rs`: удалено мёртвое условие
  `text_chars >= OCR_MIN_CHARS` в `page_looks_like_scan` (порог
  `SPARSE_DIGITAL_MIN_TEXT_CHARS` = 16 строго меньше `OCR_MIN_CHARS` = 40;
  страницы с ≥40 символами отсекаются раньше в маршрутизации);
- `crates/unidoc-layout/src/ocr_layout.rs`: удалён избыточный алиас
  `is_colored_light_ink` (используется `is_light_ink`);
- тесты (`pdf_pipeline.rs`, `cli.rs`, `ocr.rs`, `image_pipeline.rs`) убирают
  созданные временные каталоги/файлы после проверок;
- финальные размеры/SHA-256 zip-пакета и документации пересчитываются в
  Task 11 (раздел 6 выше показывает снимок Task 3).

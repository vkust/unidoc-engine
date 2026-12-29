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
(в zip-пакет не входит, см. «Упаковка»). Текущая версия — `0.2.8`.

## Обновление 0.2.8 (строки и колонки: origin baseline, разреженные колонки, верхние индексы)

Проверено на случайных PDF из интернета (`somatosensory.pdf`, `irs_f1040.pdf`, `drylab.pdf`, arXiv и др.):

- **Строки (`unidoc-layout/src/lines.rs`)**: кластеризация строк переведена с нижней границы loose-bbox на origin baseline глифа (`ch.baseline` с fallback на bottom), поэтому плотно набранные строки с перекрывающимися loose-боксами (14pt при 13.2pt интерлиньяжа) больше не сливаются и не перемешивают символы; `merge_floating_rows` ограничивает дистанцию по меньшему кеглю, чтобы крупная строка (24pt «1040») не проглатывала мелкую текстовую строку (6pt «Department of the Treasury…»); новый `merge_script_rows` возвращает верхние/нижние индексы (сноска `¹`, математические экспоненты) к базовой строке по кеглю, baseline и горизонтальной близости; `ROW_SCRIPT_TOLERANCE` 0.55→0.75.
- **Колонки**: при отсутствии центроидных впадин (разреженные страницы с короткими колонками) gutter ищется по занятости строк: для каждого ряда объединяются интервалы глифов и считается число рядов, пересекающих бин; fallback включается только когда обычный поиск не нашёл ни одного gutter (двухколоночные `drylab`-подобные страницы разделяются, обычные страницы и регрессия `02_two_column` не затронуты).
- **Тесты**: +4 регрессии в `unidoc-layout/tests/lines.rs` (перекрывающиеся loose-боксы/сайдбар, крупная строка против мелкой, верхний индекс, разреженный двухколоночный gutter); `cargo test --workspace --locked` — **317 passed**; `cargo fmt --all -- --check` и `cargo clippy --locked --workspace --all-targets -- -D warnings` чистые. В PdfToAll 0.1.43 обновлён пин UniDoc 0.2.8.

## Обновление 0.2.7 (декорации сканов: печать, подписи, линейки)

Проверено на `plan.pdf` (flow- и layout-DOCX, рендер Microsoft Word):

- **Фон OCR-страниц (`ocr_support.rs`, `pdf_pipeline.rs`)**: `ocr_decoration_background` собирает из растра скана нетекстовые декорации — цветные чернила (синяя печать, синие рукописные подписи), длинные тёмные горизонтальные линейки (включая пересекающие текст — линии для подписей, жирная линейка под шапкой) — в прозрачный RGBA-слой `Page.background`. Тёмные глифы внутри OCR-боксов в слой не попадают (текст остаётся редактируемым), цветные пиксели сохраняются даже поверх боксов, области таблиц исключаются (сетку рисует таблица). Слой растягивается на страницу при рендере DOCX/PPTX: на `plan.pdf` стр. 1 восстановились печать, рукописные подписи, линии для подписей и жирная линейка под шапкой; стр. 2–6 (таблицы) слой не получают.
- **Тесты**: `ocr_support::tests::decoration_background_keeps_stamp_and_rule_but_not_text`; `cargo test --workspace --locked` — **313 passed**; `cargo fmt --all -- --check` и `cargo clippy --locked --workspace --all-targets -- -D warnings` чистые. В `PdfToAll` 0.1.41 OCR-фон flow/layout-DOCX ставится page-anchored картинкой `behindDoc`.

## Обновление 0.2.6 (формулы и OCR-списки/таблицы)

Проверено на `aerodynamics04.pdf` и `plan.pdf` (flow- и layout-DOCX, рендер Microsoft Word):

- **Формулы (`pdf_pipeline.rs`)**: кластеризация связных компонент вместо обхода от seed-символов; обычные прямые буквы прозы больше не втягиваются в формулу; межстрочные связи ограничены (math-стиль, скрипты, выравнивание, пунктуация на зазоре); начертание формулы обязательно math-стилем; `FORMULA_HGAP` 12pt включает `V =` в область формулы; стопочные inline-дроби и радикалы (stacked) распознаются как image-блоки, простые inline-надстрочные остаются текстом; удалены ложные области из знаков препинания и случайных `α`/subscript-фрагментов; проза над формулой не отбрасывается фильтром подписей рисунков (`label_boxes` исключает области формул).
- **OCR-списки (`ocr_layout.rs`, `blocks.rs`, `ocr_text.rs`)**: маркеры `•` восстанавливаются по компактным тёмным blob-объектам слева от строки (PP-OCR терял их), проставляются `•`, `marker_body_x` (по первой колонке текста) и левая граница bbox уточняется по чернилам; каждый пункт становится отдельным bullet-блоком, продолжения строки не отрываются, строка у левого поля закрывает список; короткие жирные нумерованные строки (`2. Цели и задачи`) классифицируются как заголовки; короткая строка без точки перед абзацем с красной строкой разделяет блоки; перекрывающиеся OCR-боксы не дублируют граничный символ (`эффективности у` + `управления,` → `эффективности управления,`); нормализуются `отдельныхг`, `МАОУ СОш`, `осуществляетдиректор`, `ШКОЛЫ`, пропущенный пробел после запятой/точки с запятой.
- **OCR-таблицы (`ocr_tables.rs`)**: `line_pitch` вычисляется как медианный шаг центров строк; размер шрифта выравнивается внутри ячейки и подтягивается к взвешенной медиане таблицы (±25%); текст ячейки после склейки строк нормализуется.
- **Тесты**: `cargo test --workspace --locked` — **312 passed**; `cargo fmt --all -- --check` и `cargo clippy --locked --workspace --all-targets -- -D warnings` чистые. В `PdfToAll` 0.1.40 добавлены anchor-inline формулы в flow-DOCX, OCR-таблицы с новой разметкой ячеек и обновлённые quality checks.

## Обновление 0.2.5 (длинные цифровые книги: поворот страниц, таблицы, рисунки)

Проверено на 370-страничном сборнике `Mir_Arktici_V-2.pdf` (цифровой текстовый слой, A5 + 5 страниц `/Rotate 270`):

- **Поворот страниц `/Rotate`** (`unidoc-pdf/src/space.rs`): символы, векторная графика, картинки, размеры страницы и растровые слои приводятся к единому каноническому пространству. Для цифровой страницы выбирается ориентация, в которой текст читается горизонтально (raw для Mir), для страниц без текста — отображение PDF; `render`/`render_region` учитывают поворот. Исправлены обрезанные и сдвинутые таблицы на стр. 100, 165–166, 322–323.
- **Таблицы**: склейка фрагментов одной таблицы через полноширинные строки-разделы (`Профиль I`, `Амурская область`, `География, логистика`), восстановление внешних границ по концам горизонтальных линий, слияние двойных линий колонок (стр. 322), отклонение разреженных сеток графиков (стр. 81), учёт фона ячейки из нескольких прямоугольников (стр. 207, 225), сортировка вертикальных заголовков по геометрии и определение поворота по матрице текста, а не по форме ячейки (стр. 165, 322).
- **Рисунки**: прозрачные изображения с `/SMask` композитируются через PDFium на белом фоне (чёрные фоны графиков на стр. 83, 101); изображения вне страницы и микро-фрагменты 1×4 px отбрасываются до декодирования (стр. 170, ускорение парсинга); вложенные растровые картинки внутри векторного рисунка не дублируются (стр. 84), подписи графиков поглощаются в область рисунка (стр. 81, 251).
- **Тесты**: добавлены фикстуры `rotated_landscape.pdf`, `rotated_display.pdf`, `transparent_smask.pdf` и регрессии на поворот, таблицы, заголовки, фон и прозрачность. `cargo test --workspace --locked` — **303 passed**; `cargo fmt --all -- --check` и `cargo clippy --locked --workspace --all-targets -- -D warnings` чистые.

## Обновление 0.2.4 (качество OCR сканов и таблиц)

Исправления по проверке реального `plan.pdf` в Word/приложении:

- **Печати и подписи не попадают в текст** (`unidoc-ocr/src/preprocess.rs`):
  синие чернила (круглая печать, рукописная подпись) и бледные голубые
  остатки печати заменяются бумагой до детекции/распознавания; чёрный текст
  под печатью сохраняется. Раньше OCR выдавал `Председа W ель`, `Co`,
  `ЕНИЕ*М` и склеивал две строки в одну с кеглем 41pt.
- **Оправданные строки и шум** (`unidoc-ocr/src/ocr.rs`,
  `unidoc-layout/src/ocr_layout.rs`): на одноколоночных страницах фрагменты
  одной выровненной по ширине строки (большие пробелы) склеиваются в строку
  (порог 2.5 высоты против 0.8; на многоколоночных остаётся строгий);
  крошечные одно-/трёхсимвольные шумовые боксы (`c`, `cYl`, перечёркнутый
  слэш) отбрасываются. Общий нормализатор текста строк в
  `unidoc-model/src/ocr_text.rs` исправляет латинские гомоглифы в русских
  словах (`Дiректор`→`Директор`, `МАOУ`→`МАОУ`), `Ф3`→`ФЗ`, `0 OT`→`от`,
  `No`→`№`, `«06`→`«Об`, регистр одиночных букв, дубли слов и пробел перед
  кавычкой; нормализация повторяется после склейки фрагментов.
- **Кегль OCR ближе к оригиналу** (`ocr_layout.rs`): коэффициент высоты
  бокса DBNet снижен с `/0.9` до `0.65` и допуск привязки к основному кеглю
  увеличен до 40%. Это убирает пересечения букв и лишние переносы в flow-DOCX
  (`aerodynamics04.pdf` flow снова 10 страниц, `plan.pdf` — 6, заголовок
  помещается в строку), а короткие строки вроде `актов»;` больше не
  проваливаются в мелкий кегль.
- **Таблицы сканов** (`ocr_tables.rs`): очистка ячеек от артефактов границ
  (`|`, `[`, `a| `), смешанных латинских гомоглифов и `No`→`№`;
  выравнивание столбцов определяется голосованием по краям строк внутри
  ячеек (лево/центр/право), а не только по зазорам bbox — широкие
  лево-выровненные строки больше не становятся `right`. OCR-рекогнайзер
  допускает ширину до 1600px на высоте 48px.

Проверено: `cargo fmt --all -- --check`, `cargo clippy --locked --workspace
--all-targets -- -D warnings`, `cargo test --workspace --locked` — все тесты
зелёные; `plan.pdf`: 6 страниц, чистые ячейки 4-колоночных таблиц,
`Председатель профкома МАОУ СОШ № 1`, `Четвертак О.В.`, `273-ФЗ`,
`№ 96 «Об антикоррупционной…` (остатки: `отдельныхг`, `осуществляетдиректор`
и лишнее `у` в одной строке); `aerodynamics04.pdf` flow — 10 страниц;
`Protokol_BD.pdf` — DOCX получен за ~41 с на debug-бинарнике;
`Mir_Arktici_V-2.pdf` — 370 стр.

Опубликованный CI-ассет `v0.2.4` (2026-12-28): `unidoc-engine-0.2.4-windows-x64.zip`
— **43 498 939 Б**, SHA-256
`c93723b68efa133a0cbf201d797172268749d866ce6c1ab083bf79eef4d54ffc`
(workflow `release.yml` run `52164293364`); SHA закреплён в PdfToAll 0.1.38.

## Обновление 0.2.3 (качество формул, OCR и таблиц)

Исправления по реальным проблемным документам (`aerodynamics04.pdf`, `plan.pdf`)
и итоговому обзору качества:

- **Фоновый слой** (`unidoc-pdf/src/graphics.rs`, `background.rs`): линии и
  кривые рисуются точной полилинией (без заливки bbox), `stroke_width`
  масштабируется матрицей пути (убирает чёрные кляксы формул), а не-прямоугольные
  заполненные фигуры выводятся отдельным `GraphicKind::Polygon` с заливкой по
  even-odd правилу.
- **Формулы** (`pdf_pipeline.rs`): дисплейные формулы собираются в кластеры и
  рендерятся точным image-блоком 200 dpi, их символы исключаются из линейного
  потока и фона; inline-формулы в прозе защищены порогом prose-heavy;
  `SymbolMT` с наклонной матрицей (`[12,0,4,12]`) больше не считается
  повёрнутым; номер уравнения `(4.x)` прикрепляется к формуле даже на широком
  зазоре; `Cambria` без `Math` не принимается за математический шрифт.
- **OCR-ориентация** (`unidoc-ocr/src/ocr.rs`): ориентация страницы выбирается
  сравнением качества распознавания upright/180° на нескольких боксах;
  переворот требует ≥3 проверенных строк и ≥2/3 голосов, а `choose_line_candidate`
  не принимает уверенный мусор без правдоподобного кандидата.
- **Таблицы сканов** (`unidoc-layout/src/ocr_tables.rs`): поиск вертикальных и
  горизонтальных правил адаптируется к общему наклону высокой таблицы, не
  схлопывая верхние строки в одну ячейку.

Проверено: `cargo fmt --all -- --check`, `cargo clippy --locked --workspace
--all-targets -- -D warnings`, `cargo test --workspace --locked` — **286 passed**;
реальные файлы: `aerodynamics04.pdf` — формулы и фон без клякс, `plan.pdf` —
таблицы 4 колонки и правильные шапки, `Mir_Arktici_V-2.pdf` — 370 стр., выборка
Word-COM без missing/extra слов.

Опубликованный CI-ассет `v0.2.3` (2026-12-27): `unidoc-engine-0.2.3-windows-x64.zip`
— **43 479 793 Б**, SHA-256
`002635ec073becf294a531a9f760e78a3f2fb003bc421e5801105220853e0230`
(workflow `release.yml` run `52128353068`); SHA закреплён в PdfToAll (auto-install).

## Обновление 0.2.2 (форматирование и таблицы)

Доработка по сверке flow/layout-DOCX с оригиналами на реальных файлах
(`Условия полетов в арктике 2022 год.pdf`, `document_1.pdf`):

- **Loose glyph bounds и baseline** (`unidoc-pdf/src/chars.rs`,
  `unidoc-model`, `unidoc-layout`): символы получают полные метрические
  боксы шрифта (`loose_bounds` с fallback на `tight_bounds`), а строки —
  `baseline` из `FPDFText_GetCharOrigin`; `hyphen_like` распознаёт перенос
  и в loose-боксах (`U+FFFE`/`U+FFFD`). Это выравнивает строки/абзацы и
  интерлиньяж по исходной PDF-геометрии.
- **Маркеры списков** (`lines.rs`): `TextLine.marker_body_x` хранит x первой
  буквы после маркера, чтобы рендерер ставил точный табулятор вместо
  угадывания пробелов.
- **Повёрнутые заголовки таблиц** (`tables.rs`): `rotated_cell_lines`
  группирует глифы по x-кластерам в несколько визуальных строк, сохраняет
  позиционные пробелы (в т.ч. множественные) и возвращает каждую строку
  отдельно; многострочные вертикальные заголовки больше не склеиваются в
  одно слово.
- **Ячейки таблиц**: `TableCell.valign` и `line_pitch` передают вертикальное
  выравнивание и шаг строк; выравнивание повёрнутых ячеек трактуется как
  направление чтения (`left`/`center`/`right`) при `valign` поперёк
  ширины; многострочные flush-left ячейки с разными правыми краями остаются
  `left`, а не ошибочно `center`.

Проверено: `cargo fmt --all -- --check`, `cargo clippy --locked --workspace
--all-targets -- -D warnings`, `cargo test --workspace --locked` (все тесты
зелёные); реальные файлы: таблицы стр. 28/29/51, повёрнутые шапки, TOC и
`document_1` совпадают с оригиналом по геометрии в flow- и layout-DOCX
(арктическое пособие — 76 страниц, `document_1` — 2 страницы).

Опубликованный CI-ассет `v0.2.2` (2026-12-25): `unidoc-engine-0.2.2-windows-x64.zip`
— **43 460 329 Б**, SHA-256
`5c3eb80e0662237b62158d02fdb491a2ffea43b4e16a5022db4c9e09b508fa91`
(workflow `release.yml` run `51702969303`); SHA закреплён в PdfToAll 0.1.35.

## Обновление 0.2.1 (форматирование)

Исправления по проверке на реальных файлах (`Условия полетов в арктике 2022 год.pdf`,
`document_1.pdf`):

- **Широкие разрывы строк** (`lines.rs`): разрыв формы/колонки шире 6em
  разделяет сегменты даже на плотной одноколоночной странице (поля
  «Фамилия … КУСТОВСКИЙ», «ISBN … заведений, 2022»), не затрагивая
  выключенные пробелы обычного текста.
- **Склейка абзацев** (`blocks.rs`): порог вертикального промежутка учитывает
  плотные ink-bbox PDFium (1.25em) и ограничение шага строк 2em, поэтому
  абзацы больше не рассыпаются на одно-двухстрочные фрагменты.
- **Оглавление** (`blocks.rs`): фрагменты одной строки TOC (выключенные слова
  и номер страницы) объединяются обратно в строку; записи TOC снова
  занимают исходные 2 страницы, номера стоят в своих строках.
- **Повёрнутые заголовки таблиц** (`tables.rs`): `cell_rotation` распознаёт
  многострочные вертикальные заголовки (несколько узких x-колонок) и не
  путает их с многострочным горизонтальным текстом («№ / п/п»).
- **Выравнивание ячеек** (`tables.rs`): многострочные выключенные ячейки
  получают `justify`, а не `center`; центрированные шапки с равными полями
  остаются `center`.

Проверено: `cargo test --workspace --locked` — 262 passed, `cargo clippy
--locked --workspace --all-targets -- -D warnings` и `cargo fmt --check`
чистые. Рендеры Word (flow/layout) на двух реальных файлах сверены с
оригиналом: TOC, таблицы (стр. 28/29/51), поля формы, подписи, сноски и
колонтитулы соответствуют исходнику; flow- и layout-DOCX арктического
пособия — 76 страниц, `document_1` — 2 страницы.

Опубликованный CI-ассет `v0.2.1` (2026-12-24): `unidoc-engine-0.2.1-windows-x64.zip`
— **43 454 071 Б**, SHA-256
`676b370e185fba0e4ad03e1964e37abf6264c1f5868bfcc218611536c0003241`
(workflow `release.yml` run `51645965781`); SHA закреплён в PdfToAll 0.1.34.

## Phase 2 (v0.2.0)

Итог Phase 2 (2026-12-24): качество OCR на сложных сканах и таблицах/формах
доведено до целевых гейтов PdfToAll без ослабления гейтов Phase 1.

- **OCR-предобработка** (`unidoc-ocr/preprocess.rs`): оценка наклона,
  выравнивание фона/теней, шумоподавление и апскейл с обратимой картой
  координат (bbox/quad возвращаются в пикселях исходного изображения);
  предобработка адаптивная — чистые сканы не деградируют (clean UDHR
  0.9927/0.9875).
- **Тайлинг детектора** и **компактный fallback-распознаватель** `rec_en`
  (`en_PP-OCRv5_rec_mobile`, Apache-2.0, `role: fallback`, input height 68):
  включаются только на проблемных страницах/строках с низкой уверенностью;
  рукописный Gettysburg Address поднят с 0.4685/0.4336 до **0.5848/0.5363**.
- **Таблицы и формы**: секции бланков с несколькими сетками, вложенные/смежные
  рамки, частичные/открытые границы, тонкие/белые заливки, безлинейные
  таблицы, тёмные шапки с белым текстом и OCR-таблицы. На публичном корпусе
  `unidoc` находит **8 таблиц против 10 у native** (recall 0.80; ложных
  таблиц на UDHR/arXiv нет) — 0.80 является структурным максимумом при
  запрете ложных таблиц (5 из 10 «таблиц» native — панели рисунка BERT).
- **Инженерный долг**: общие типы вынесены в `unidoc-types` (layout больше не
  зависит от PDFium/ORT), `#![forbid(unsafe_code)]` во всех крейтах, CI
  проверяет SHA-256 ONNX Runtime до распаковки, `cargo test --locked`,
  потоковая JSON-сериализация CLI, `scripts/verify_package.py` и
  release-workflow.

Итоговые гейты (release exe, Windows 11 CPU-only, ONNX Runtime 1.31.0):

| Гейт | Результат | Порог |
| --- | --- | --- |
| dirty UDHR (en/ru/fr/es) avg OCR F1 / order | **0.9698 / 0.8847** PASS | ≥ 0.85 / 0.85 |
| camera UDHR avg OCR F1 / order | **0.9617 / 0.9147** PASS | ≥ 0.85 / 0.85 |
| handwriting Gettysburg F1 / order | **0.5848 / 0.5363** PASS | ≥ 0.55 / 0.50 |
| таблицы public (4 стр.) unidoc/native, recall, FP | **8/10, 0.8000, 0** PASS | ≥ 0.80, 0 FP |
| clean OCR UDHR avg F1 / order | **0.9927 / 0.9875** PASS | ≥ 0.95 (держать ≥ 0.99) |
| synthetic 7/7 avg text F1 / order, table recall, cell acc | **0.9947 / 0.9947, 1.000, 0.9875** | ≥ 0.994, recall 1.0, cell ≥ 0.98 |
| `unidoc_gate.py` (quarterly, arXiv ResNet/BERT, arctic 76 стр.) | **4/4 PASS** (1.0/1.0; 0.9931/0.9816; 0.9840/0.9744; 0.9984/0.9981, 3 табл.) | без ослабления Phase 1 |
| zip-пакет (опубликованный CI-ассет v0.2.0) | **18 файлов, 43 442 649 Б (41.43 MiB)**, SHA-256 `b80dbd97…` ≤ 100 MiB | ≤ 100 MiB |
| RAM: arctic 76 стр. / A4 200 dpi скан | **~35 МБ / 283 МБ** пик | arctic без регрессии, скан ≤ 500 МБ |
| холодный старт цифрового PDF | **136 мс** (на распакованном пакете) | ≤ 300 мс |

Точные цифры, методика и известные ограничения — в [docs/benchmark.md](https://github.com/vkust/unidoc-engine/blob/main/docs/benchmark.md).

## Структура

- `crates/unidoc-model` — serde-контракт `pdftoall-document/1`;
- `crates/unidoc-types` — общие типы извлечения (`PdfChar`, `GraphicPrimitive`,
  `GraphicKind`, `ExtractedImage`), выделенные из `unidoc-pdf` в Phase 2 Task 7;
  `unidoc-layout` не зависит от PDFium/ORT;
- `crates/unidoc-pdf` — обёртка PDFium (`pdfium-render` + `pdfium-bundled`):
  текст, глифы/боксы, изображения, векторная графика (включая Form XObject),
  рендер страницы/региона, кэширование `pdfium.dll` рядом с exe;
- `crates/unidoc-ocr` — детектор/распознаватель PP-OCRv5 на ONNX Runtime (`ort`
  с `load-dynamic`), выбор кириллической/латинской модели по боксу,
  адаптивная предобработка (наклон/тени/шум/апскейл) с обратимой картой
  координат, тайлинг детектора и компактный fallback `rec_en` для
  низкоуверенных не-кириллических строк;
- `crates/unidoc-layout` — строки/раны, абзацы/заголовки/списки, колонки
  (поиск межколоночных «долин» и порядок чтения), векторные таблицы с
  объединениями/заливками/частичными границами и секциями форм, безлинейные
  таблицы, OCR-раскладка с тёмными шапками/белым текстом;
- `crates/unidoc-engine` — пайплайн страницы (цифровая/скан), OCR, фоновый
  векторный слой, отдельные изображения (EXIF, TIFF/GIF, прозрачность);
- `crates/unidoc-cli` — бинарник `unidoc-engine` (`parse`, `--version`), потоковый
  вывод JSON (`serde_json::to_writer` + `BufWriter`);
- `scripts/fetch_models.py` — загрузка и SHA-256-проверка OCR-моделей;
- `scripts/package.ps1` — сборка release-бинарника и zip-пакета с моделями и DLL
  (строгая SemVer-версия, проверка манифеста/PDFium/лицензий/ссылок, лимит
  100 MiB);
- `scripts/verify_package.py` — независимая проверка архива через Python
  `zipfile` (18 записей, модели, лицензии, ссылки, `.sha256`);
- `.github/workflows/ci.yml`, `.github/workflows/release.yml` — CI (fmt, clippy
  `--locked`, тесты `--locked`, cargo-deny, проверка SHA-256 ONNX Runtime) и
  release-сборка/публикация по тегу `v*`;
- `models/manifest.json`, `models/README.md` — метаданные моделей (сами
  `models/*.onnx` и словари в git не входят: 8 файлов, 29 694 871 Б).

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
python scripts\check_version.py
powershell -File scripts\check_layout_deps.ps1
```

Финальная проверка Phase 2 (2026-12-24): `cargo fmt`/`clippy` — чисто,
`cargo test --workspace --locked` — **256 passed, 0 failed**, `cargo deny` —
`advisories ok, bans ok, licenses ok`, `check_layout_deps.ps1` — `ok`.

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
  `https://github.com/vkust/unidoc-engine/releases/download/v0.2.0/unidoc-engine-0.2.0-windows-x64.zip`
  и `.zip.sha256`. Релиз `v0.2.0` опубликован 2026-12-24: `release.yml` прошёл
  end-to-end на Windows x64 MSVC, CI-ассет — **43 442 649 Б (41.43 MiB)**, SHA-256
  `b80dbd97281c1a5741b2115f26737400066068093d3883566e8008a1ea3c2e50` (из
  `.zip.sha256`). PdfToAll-установщик (`src/pdftoall/unidoc_pack.py`)
  закрепляет этот URL и SHA-256 в `UNIDOC_PACK_SHA256`, поэтому установка из
  UI/API на Windows x64 работает по умолчанию без env. Локальная GNU-сборка
  (43 213 751 Б, SHA-256 `8f06c8db…`) отличается по байтам и SHA-256 от CI
  MSVC-сборки и для пина не используется.

## Модели OCR

Модели не коммитятся: в репозитории только `models/manifest.json` (размеры,
SHA-256, лицензии) и `models/README.md`. Сейчас в манифесте 8 файлов
(29 694 871 Б): `det`, `cls`, `rec_cyrillic`, `rec_latin`, `rec_en`
(fallback, `height: 68`), словари `cyrillic_dict`/`latin_dict`/`en_dict`.
Скачать и проверить:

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

Опубликованный CI-ассет `v0.2.0` (2026-12-24): **18 записей**, **43 442 649 Б
(41.43 MiB)**, SHA-256
`b80dbd97281c1a5741b2115f26737400066068093d3883566e8008a1ea3c2e50` (MSVC;
закреплён в PdfToAll). Локальная GNU-сборка `0.2.0` (не релизный ассет, для
сравнения/разработки): **18 записей**, **43 213 751 Б (41.21 MiB)** (≈43,2 МБ),
SHA-256 `8f06c8dbd60df63a085df789b914a6930f8f6fc40927bf118932394ef848798a`;
модели 29 694 871 Б (28.32 MiB). Точный размер, SHA-256 архива и таблица
содержимого — в
[docs/benchmark.md](https://github.com/vkust/unidoc-engine/blob/main/docs/benchmark.md)
(в сам README точный размер/SHA не вшиваются: README входит в архив и менял
бы его байты и хеш).

## Ограничения

- Гейты Phase 2 пройдены: dirty 0.9698/0.8847, camera 0.9617/0.9147,
  handwriting 0.5848/0.5363, таблицы 8/10 (recall 0.80) без ложных таблиц,
  clean OCR 0.9927/0.9875, synthetic 0.9947/0.9947. Рукописный текст остаётся
  самым слабым местом (F1 0.585): улучшение качества — только новыми
  компактными весами в бюджете ≤100 MiB.
- Таблицы: 0.80 — структурный максимум на публичном гейте (native находит 10
  «таблиц», из них 5 — панели рисунка BERT, которые UniDoc не должен
  превращать в таблицы; все 8 таблиц IRS W-9 найдены). Безлинейные таблицы
  ищутся консервативно (явные колонки/строки, правый числовой столбец), проза
  и две колонки не считаются таблицами; сложные/нестандартные формы могут не
  распознаваться или дробиться.
- OCR-модели: 4 первичных PP-OCRv5 (`det`, `cls`, `rec_cyrillic`, `rec_latin`)
  + компактный fallback `rec_en` (68 px). Fallback включается только для
  не-кириллических строк с уверенностью < 0.88 на нормализованном кропе и
  заменяет результат, только если валиден; на чистовых сканах он не
  срабатывает. Языки — кириллица/латиница; другие письменности не
  поддерживаются.
- Входные изображения: TIFF Group3/Fax3 и palette-indexed TIFF, экзотические
  CMYK/YCbCr `tiff`-крейтом не поддерживаются (конвертируйте в Group4/RGB/
  grayscale); изображения в JSON — base64 (`data_b64`), большие сканы дают
  крупный JSON.
- Только CPU (ONNX Runtime 1.31), офлайн после установки моделей; RAM: пик
  ~35 МБ на 76-стр. цифровом arctic, ~283 МБ на A4 200 dpi скане (бюджет
  500 МБ); холодный старт цифрового PDF 136 мс (бюджет 300 мс).
- `auto` в PdfToAll с 2026-12-24 использует установленный `unidoc` (Этапы
  A+B1+C): простой цифровой PDF → `unidoc` (иначе `native`), формы с
  доминирующей merged-таблицей → всегда `native`, multi-column →
  `docling`→`marker`→`unidoc`→`native`, сканы/изображения →
  `marker`→`unidoc`→`docling`→ошибка; сам `auto` ничего не скачивает и не
  ставит, движок ставится отдельным UniDoc-пакетом (не engine pack).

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

PdfToAll ищет бинарник через `UNIDOC_ENGINE_BIN` (или установленный
UniDoc-пакет `%LOCALAPPDATA%\PdfToAll\unidoc`, `PATH`, рядом с Python),
каталог моделей — через `UNIDOC_MODELS_DIR` или `models/` рядом с exe.
Включается явно (`-e unidoc` в CLI, `engine=unidoc` в API/заданиях или пункт
`UniDoc` в десктоп-оболочке) и с 2026-12-24 участвует в `auto`, если пакет/
бинарник установлен (`available_engines()["unidoc"]`; сам `auto` ничего не
скачивает). Пакет `0.2.0` ставится/удаляется из UI/API PdfToAll
(`GET/POST/DELETE /unidoc-pack`, `%LOCALAPPDATA%\PdfToAll\unidoc`, проверка
SHA-256/лимитов/zip-slip, атомарная замена); релиз `v0.2.0` опубликован,
SHA CI-ассета закреплён в `UNIDOC_PACK_SHA256`, поэтому установка на Windows x64
работает по умолчанию без env (`PDFTOALL_UNIDOC_PACK_URL`/
`PDFTOALL_UNIDOC_PACK_SHA256` и `UNIDOC_ENGINE_BIN` остаются для переопределения/
dev). Движок не входит в engine pack. Подробности, переменные, ограничения и
решение по `auto` — в
[PdfToAll docs/unidoc.md](https://github.com/vkust/PdfToAll/blob/main/docs/unidoc.md)
и [решении по auto](https://github.com/vkust/PdfToAll/blob/main/docs/superpowers/specs/2026-12-24-unidoc-auto-decision.md).

## Лицензии

Код проекта распространяется под MIT (см. [LICENSE](LICENSE)). Разрешённые
лицензии зависимостей, обоснование `Unicode-3.0`/`CDLA-Permissive-2.0` и
лицензии моделей OCR описаны в [docs/licenses.md](docs/licenses.md). В
упаковку входят ONNX Runtime (MIT), PDFium (BSD-3-Clause) и 8 файлов
весов/словарей PP-OCR (Apache-2.0); полные тексты лицензий и уведомления
собраны в `THIRD_PARTY_LICENSES.txt`. Zip-архив также содержит
`docs/licenses.md`, поэтому ссылки из README внутри архива работают;
`docs/benchmark.md` остаётся в репозитории и доступен по ссылке на GitHub.

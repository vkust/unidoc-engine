# uniDoc Engine

Лёгкий локальный движок распознавания документов на Rust: цифровые PDF, сканы
и отдельные изображения → JSON `pdftoall-document/1` (текст, таблицы,
изображения, порядок чтения, ONNX OCR).

Проект — отдельный MIT-движок, подключаемый к
[PdfToAll](https://github.com/vkust/PdfToAll) как экспериментальный движок
`unidoc`.

Дизайн и спецификация:
[docs/superpowers/specs/2026-12-23-rust-universal-engine-design.md](https://github.com/vkust/PdfToAll/blob/4d38724/docs/superpowers/specs/2026-12-23-rust-universal-engine-design.md).

## Структура

- `crates/unidoc-model` — serde-контракт `pdftoall-document/1`;
- `crates/unidoc-pdf`, `unidoc-ocr`, `unidoc-layout`, `unidoc-engine`,
  `unidoc-cli` — добавляются по плану Phase 1.

## Сборка и проверки

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses bans advisories
```

## Лицензии

Код проекта распространяется под MIT. Разрешённые лицензии зависимостей и
причина исключения для `Unicode-3.0` описаны в [docs/licenses.md](docs/licenses.md).

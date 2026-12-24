# OCR models

The ONNX weights for the `unidoc-ocr` PP-OCR pipeline are **not committed** to
git. `models/manifest.json` pins each file by size and SHA-256; download and
verify them with:

```bash
python scripts/fetch_models.py --out models
```

`unidoc-ocr` looks for `manifest.json` in this order: explicit path passed to
`resolve_models_dir`, `UNIDOC_MODELS_DIR`, `<exe_dir>/models`,
`<exe_dir>/../models`, `./models`. A missing or corrupt file yields
`OcrError::MissingModel` / `OcrError::Model` with the checked path and a hint to
run `scripts/fetch_models.py` or set `UNIDOC_MODELS_DIR`.

## Weights and licenses

All files are Apache-2.0 PP-OCR ONNX models and dictionaries published by the
RapidOCR project (`RapidAI/RapidOCR`) on ModelScope; they are conversions of the
PaddleOCR PP-OCRv5 mobile models. **Only the weights and character
dictionaries are used** — no PaddleOCR or RapidOCR Python source code is
vendored or executed; inference is implemented in this repository with ONNX
Runtime (`ort`).

| File | Role | Language coverage | License | Bytes | SHA-256 | Source |
| --- | --- | --- | --- | ---: | --- | --- |
| `det.onnx` | DBNet text detector (`ch_PP-OCRv5_det_mobile`) | script-independent (text regions) | Apache-2.0 | 4 819 576 | `4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx |
| `cls.onnx` | Text-line orientation classifier 0°/180° (`ch_PP-LCNet_x0_25_textline_ori_cls_mobile`); input size is read from the model's static NCHW shape (80×160 for PP-OCRv5, 48×192 fallback for PP-OCRv4) | script-independent | Apache-2.0 | 1 018 508 | `54379ae5174d026780215fc748a7f31910dee36818e63d49e17dc598ecc82df7` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx |
| `rec_cyrillic.onnx` | CRNN recognizer (`cyrillic_PP-OCRv5_rec_mobile`) | Cyrillic (Russian, Ukrainian, Belarusian, Serbian, ...) + Latin + digits/punctuation | Apache-2.0 | 8 074 092 | `90f761b4bfcce0c8c561c0cb5c887b0971d3ec01c32164bdf7374a35b0982711` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/rec/cyrillic_PP-OCRv5_rec_mobile.onnx |
| `rec_latin.onnx` | CRNN recognizer (`latin_PP-OCRv5_rec_mobile`) | Latin scripts (English, European languages) + digits/punctuation | Apache-2.0 | 7 904 513 | `b20bd37c168a570f583afbc8cd7925603890efbcdc000a59e22c269d160b5f5a` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile.onnx |
| `cyrillic_dict.txt` | Character dictionary for `rec_cyrillic.onnx` | 850 entries, one character per line | Apache-2.0 | 2 781 | `db40aa52ceb112055be80c694afdf655d5d2c4f7873704524cc16a447ca913ba` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv5/rec/cyrillic_PP-OCRv5_rec_mobile/ppocrv5_cyrillic_dict.txt |
| `latin_dict.txt` | Character dictionary for `rec_latin.onnx` | 502 entries, one character per line | Apache-2.0 | 1 634 | `3c0a8a79b612653c25f765271714f71281e4e955962c153e272b7b8c1d2b13ff` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile/ppocrv5_latin_dict.txt |
| `rec_en.onnx` | Optional compact fallback recognizer (`en_PP-OCRv5_rec_mobile`), manifest `role: "fallback"`, input height 68 px | English/Latin + digits/punctuation; run only on low-confidence non-Cyrillic lines | Apache-2.0 | 7 872 351 | `c3461add59bb4323ecba96a492ab75e06dda42467c9e3d0c18db5d1d21924be8` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/rec/en_PP-OCRv5_rec_mobile.onnx |
| `en_dict.txt` | Character dictionary for `rec_en.onnx` | 436 entries, one character per line | Apache-2.0 | 1 416 | `e025a66d31f327ba0c232e03f407ae8d105e1e709e7ccb3f408aa778c24e70d6` | https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv5/rec/en_PP-OCRv5_rec_mobile/ppocrv5_en_dict.txt |

Optional manifest fields for `kind: "rec"` entries: `role` (`"primary"` or
`"fallback"`; absent means primary) and `height` (recognizer input height in
pixels, 16–256, default 48). Fallback recognizers are loaded only when listed,
never run on every line, and are skipped for lines whose primary text contains
Cyrillic. The manifest and the fetch script are backward compatible: a manifest
without `role`/`height` loads as primary-only.

Dictionary format: one character per line (UTF-8), no blank or space line. The
recognizers emit `num_classes = len(dict) + 2`: class 0 is the CTC blank,
classes `1..=len(dict)` map to the dictionary lines, and the final class is the
space character appended by PP-OCR (`use_space_char`). The loader accepts both
this layout and dictionaries that already start with a space line (PP-OCRv3/v4
style) by checking the model's output class count.

## Pipeline summary

1. Estimate the page orientation **axis** (0°/90°) by running DBNet on a
   ~640 px thumbnail for each of 0°/90°/180°/270° and counting horizontal
   boxes (`w >= 1.5 * h`, score >= 0.5); 180° is indistinguishable from 0° at
   this stage and only votes for the same axis. Rotate the image to the
   winning axis and detect text boxes on the upright full-resolution image.
2. Resolve the 0°/180° ambiguity at page level: take up to three largest
   detected boxes (`width >= 24`, `height >= 10`, `w >= 1.5 * h`), crop them,
   and run the 0°/180° classifier at the model-native input size (static
   H×W read from the ONNX input shape: 80×160 for the PP-OCRv5 textline
   classifier, 48×192 fallback for PP-OCRv4; aspect ratio preserved,
   zero-padded). If the majority of checked boxes are 180°, rotate the page
   by an additional 180° and re-run detection.
3. Run DBNet at long side <= 960 px (padded to a multiple of 32, ImageNet
   normalization), threshold the probability map at 0.3, keep 8-connected
   components with box score >= 0.6, unclip by `area * 1.5 / perimeter`, drop
   tiny boxes, sort top-to-bottom / left-to-right. If the full pass finds no
   boxes on a page with dark ink, or fewer than half the estimated text bands
   on a dense page (>= 8 bands), retry with an overlapping 2×2 tile grid (60%
   overlap; small tiles upscaled toward the 960 px cap), drop boxes clipped at
   interior tile edges, merge/dedupe by IoU >= 0.45 or containment >= 0.70 and
   cap at 1200 boxes. Clean pages whose detections already cover their text
   bands never pay for tiles.
4. Crop each detected line (2% padding) and run both primary recognizers on
   the crop resized to height 48 (aspect preserved, width <= 960), CTC greedy
   decode; choose the script-aware best candidate (Cyrillic-primary recognizer
   for Cyrillic dictionaries). The per-line classifier is deliberately **not**
   applied: if the best upright recognition confidence is below 0.5, retry
   the 180°-rotated crop and accept it only when its confidence beats the
   upright result by more than 0.1.
5. **Low-confidence fallback:** if the primary result is not Cyrillic and its
   confidence is below 0.88, normalize the crop's illumination (grayscale
   background division + ink/paper contrast stretch), resize to height 68 and
   run the compact fallback recognizer(s) (`rec_en.onnx`). The fallback result
   replaces the primary only when it is valid alphanumeric text. This targets
   handwritten and unusual low-confidence lines; clean scans stay above the
   threshold and are unchanged.
6. Map boxes back to the original input pixels; `angle` is the page rotation
   applied (0/90/180/270 degrees clockwise plus any preprocessing deskew).

## Model evaluation (2026-12-24, Phase 2 Task 3)

All candidates are Apache-2.0 ONNX weights/dictionaries from the same verified
RapidOCR ModelScope repository (`RapidAI/RapidOCR`, ModelScope license Apache
License 2.0; PaddleOCR PP-OCR weights). They were downloaded to a temporary
directory, verified by size and SHA-256 against the ModelScope API listing,
and evaluated on the public Unidoc corpora (Windows 11, CPU-only ONNX Runtime
1.31.0, release `unidoc-engine`, PdfToAll `unidoc_phase2_gate.py`). Target for
handwriting was F1 >= 0.55 / order >= 0.50 without regressing clean OCR
(>= 0.99) or dirty/camera (>= 0.85).

| Candidate | Bytes | SHA-256 | Role tested | Result |
| --- | ---: | --- | --- | --- |
| `onnx/PP-OCRv5/rec/en_PP-OCRv5_rec_mobile.onnx` + `paddle/PP-OCRv5/rec/en_PP-OCRv5_rec_mobile/ppocrv5_en_dict.txt` (1 416 B) | 7 872 351 | `c3461add59bb4323ecba96a492ab75e06dda42467c9e3d0c18db5d1d21924be8` | **Adopted** as `rec_en` (`role: "fallback"`, `height: 68`, normalized crop) | Handwriting 0.4685/0.4336 → **0.5848/0.5363** (PASS). Clean avg 0.9927/0.9875 unchanged (per-scan en 1.000, ru 0.981/0.960, fr 1.000, es 0.990/0.990); dirty avg 0.9698/0.8847 vs 0.9696/0.8849; camera avg 0.9617/0.9147 unchanged. Adds ~4 s to the 3-page handwriting gate (9.6 → 13.8 s), zero cost on clean/dirty/camera pages because the fallback threshold is not crossed. |
| Same `en_PP-OCRv5_rec_mobile` as **replacement** for `rec_latin` | 7 872 351 | same | Rejected | Handwriting 0.5269/0.4875 (raw 48 px crop), but clean_en 0.8175, clean_fr 0.6462, dirty avg 0.6922, camera avg 0.6564: the English model drops inter-word spaces and accented Latin, so the multilingual `rec_latin` stays primary. |
| `onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx` + `paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt` (74 947 B) | 21 234 383 | `6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884` | Rejected as primary replacement | Handwriting 0.5052/0.4843; clean avg 0.9903/0.9851 (en 0.998, fr 0.9923, ru 0.9805/0.9596), dirty avg 0.9597/0.8736 (worse than 0.9696/0.8849), camera avg 0.9651/0.9182. Dictionary has no Cyrillic letters. Crop-level voting with `en` + this model reached ~0.61/0.60 raw handwriting but cost +21 MB and extra inference per low-confidence line for margin beyond the already passing target; not adopted. |
| `onnx/PP-OCRv6/rec/PP-OCRv6_rec_tiny.onnx` + `ppocrv6_tiny_dict.txt` (27 156 B) | 4 489 813 | `e16e242de5937ad92609223f19bc2aff3727ee40b095f996907c24749bad251b` | Rejected | Handwriting 0.3542/0.3090 (worse than baseline 0.4685/0.4336). |
| `onnx/PP-OCRv4/rec/en_PP-OCRv4_rec_mobile.onnx` + `paddle/PP-OCRv4/rec/en_PP-OCRv4_rec_mobile/en_dict.txt` (190 B) | 7 653 044 | `e8770c967605983d1570cdf5352041dfb68fa0c21664f49f47b155abd3e0e318` | Rejected | Handwriting 0.1550/0.1096 (degraded output, far below baseline). |
| `onnx/PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile.onnx` + `ppocrv5_eslav_dict.txt` (1 663 B) | 7 911 802 | `08705d6721849b1347d26187f15a5e362c431963a2a62bfff4feac578c489aab` | Rejected as `rec_cyrillic` replacement | Handwriting 0.4694/0.3853 (no gain); clean_ru 0.9756/0.9546 vs 0.9805/0.9596; dirty_ru 0.9190/0.7277 vs 0.9211/0.7298; camera_ru 0.8800/0.7179 vs 0.8737/0.7221 — mixed, lower clean/F1, so `cyrillic_PP-OCRv5_rec_mobile` stays. |
| `ch_PP-OCRv5_rec_server.onnx` (84 577 022 B), `ch_PP-OCRv5_rec_mobile.onnx` (16 631 306 B), `PP-OCRv6_rec_medium.onnx` (76 629 984 B), `ch_PP-OCRv5_det_server.onnx` (88 118 768 B), `PP-OCRv6_det_small.onnx` (9 929 594 B) | — | — | Not adopted | Server/medium weights alone would consume most or all of the 100 MiB zip budget and add CPU latency; the Chinese/English models lack Cyrillic. The current mobile detector already detects every handwriting line (18/19/4 per page) and clean scan lines; tiling covers dense/low-detection pages without replacing it. |

**Decision:** keep the existing primary PP-OCRv5 mobile det/cls/cyrillic/latin
set and add one compact fallback (`rec_en`, 7.87 MB + 1.4 KB dictionary ≈
8.13 MiB uncompressed), bringing model files to 29 694 871 B and the package
still well under the 100 MiB limit. Model/recognition tuning that was evaluated
and rejected is recorded above rather than shipped.

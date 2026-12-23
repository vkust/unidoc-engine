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
   tiny boxes, sort top-to-bottom / left-to-right.
4. Crop each detected line (2% padding) and run both recognizers on the crop
   resized to height 48 (aspect preserved, width <= 960), CTC greedy decode;
   choose the script-aware best candidate (Cyrillic-primary recognizer for
   Cyrillic dictionaries). The per-line classifier is deliberately **not**
   applied: if the best upright recognition confidence is below 0.5, retry
   the 180°-rotated crop and accept it only when its confidence beats the
   upright result by more than 0.1.
5. Map boxes back to the original input pixels; `angle` is the page rotation
   applied (0/90/180/270 degrees clockwise).

use std::path::PathBuf;
use unidoc_ocr::{ctc_decode, resolve_models_dir, OcrEngine, OcrError};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}
fn models_dir() -> Option<PathBuf> {
    std::env::var_os("UNIDOC_MODELS_DIR")
        .map(PathBuf::from)
        .filter(|p| p.join("manifest.json").exists())
}

#[test]
fn ctc_greedy_decode_collapses_repeats_and_drops_blank() {
    let dict: Vec<String> = ["", "a", "b"].iter().map(|s| s.to_string()).collect();
    let logits = vec![
        vec![0.05, 0.90, 0.05],
        vec![0.05, 0.90, 0.05],
        vec![0.05, 0.05, 0.90],
        vec![0.05, 0.05, 0.90],
        vec![0.90, 0.05, 0.05],
    ];
    let (text, conf) = ctc_decode(&logits, &dict);
    assert_eq!(text, "ab");
    assert!((conf - 0.9).abs() < 0.05);
}

#[test]
fn manifest_has_permissive_models_and_hashes() {
    let manifest_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../models/manifest.json");
    let manifest: unidoc_ocr::ModelManifest =
        serde_json::from_str(&std::fs::read_to_string(manifest_path).unwrap()).unwrap();
    assert_eq!(
        manifest.models.iter().filter(|m| m.kind == "det").count(),
        1
    );
    assert_eq!(
        manifest.models.iter().filter(|m| m.kind == "cls").count(),
        1
    );
    assert!(manifest.models.iter().filter(|m| m.kind == "rec").count() >= 1);
    assert!(manifest.models.iter().any(|m| m.kind == "dict"));
    let mut names = std::collections::HashSet::new();
    let mut files = std::collections::HashSet::new();
    let mut total_bytes = 0u64;
    for m in &manifest.models {
        assert!(names.insert(m.name.as_str()), "duplicate name {}", m.name);
        assert!(files.insert(m.file.as_str()), "duplicate file {}", m.file);
        assert_eq!(m.sha256.len(), 64, "{}", m.name);
        assert!(m.bytes > 0, "{}", m.name);
        total_bytes += m.bytes;
        assert!(
            matches!(m.license.as_str(), "Apache-2.0" | "MIT" | "BSD-3-Clause"),
            "{}: {}",
            m.name,
            m.license
        );
        assert!(m.source.starts_with("https://"), "{}", m.name);
        if let Some(role) = m.role.as_deref() {
            assert!(
                matches!(role, "primary" | "fallback"),
                "{}: bad role {role}",
                m.name
            );
            // Only compact recognizers are optional fallback models.
            assert_eq!(m.kind, "rec", "{}: role only valid for rec", m.name);
            assert_eq!(role, "fallback", "{}: unexpected role", m.name);
        }
        if let Some(height) = m.height {
            assert!(
                (16..=256).contains(&height),
                "{}: bad height {height}",
                m.name
            );
            assert_eq!(m.kind, "rec", "{}: height only valid for rec", m.name);
        }
    }
    // The compact English fallback recognizer (PP-OCRv5 en mobile, 7.9 MB) is
    // optional in code (manifest parsed with Option fields) but shipped in the
    // default manifest for low-confidence Latin/handwriting lines.
    let fallback: Vec<_> = manifest
        .models
        .iter()
        .filter(|m| m.role.as_deref() == Some("fallback"))
        .collect();
    assert!(!fallback.is_empty(), "no fallback recognizer in manifest");
    for m in &fallback {
        assert_eq!(m.kind, "rec");
        assert!(m.height.is_some(), "{}: fallback sets input height", m.name);
        assert!(m.dict.is_some(), "{}: fallback has a dictionary", m.name);
        assert!(
            m.bytes <= 16 * 1024 * 1024,
            "{}: fallback too large",
            m.name
        );
    }
    // All model weights and dictionaries must fit comfortably inside the
    // 100 MiB package budget alongside the binary and runtime DLLs.
    assert!(
        total_bytes <= 40 * 1024 * 1024,
        "model files total {total_bytes} bytes exceed 40 MiB budget"
    );
    // Every recognizer's dictionary is listed as a kind=dict entry.
    let dicts: std::collections::HashSet<&str> = manifest
        .models
        .iter()
        .filter(|m| m.kind == "dict")
        .map(|m| m.file.as_str())
        .collect();
    for m in manifest.models.iter().filter(|m| m.kind == "rec") {
        let dict = m.dict.as_deref().expect("rec dict");
        assert!(dicts.contains(dict), "{}: missing dict {dict}", m.name);
    }
}

#[test]
fn missing_models_error_lists_help() {
    let dir = std::env::temp_dir().join("unidoc-empty-models");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let err = OcrEngine::load(&dir).unwrap_err();
    assert!(matches!(err, OcrError::MissingModel(_)));
    assert!(err.to_string().contains("fetch_models.py"));
    assert!(resolve_models_dir(Some(&dir)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recognizes_cyrillic_and_english_scan_fixtures() {
    let Some(dir) = models_dir() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let engine = OcrEngine::load(&dir).unwrap();
    for (file, needle) in [
        ("corpus/05_scan_cyrillic.pdf", "Отчёт"),
        ("corpus/06_scan_english.pdf", "Annual"),
    ] {
        let pdf = unidoc_pdf::PdfDoc::open(&fixture(file)).unwrap();
        let img = pdf.render(0, 200.0).unwrap();
        let lines = engine.lines(&img).unwrap();
        let text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(needle), "{file}: {text}");
        assert!(lines.iter().all(|l| (0.0..=1.0).contains(&l.confidence)));
        let avg = lines.iter().map(|l| l.confidence as f64).sum::<f64>() / lines.len() as f64;
        assert!(avg > 0.7, "{file}: avg confidence {avg}");
        assert!(lines.iter().all(|l| l.bbox[0] >= -2.0 && l.bbox[1] >= -2.0));
    }
}

#[test]
fn rotated_scan_is_still_recognized() {
    let Some(dir) = models_dir() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let engine = OcrEngine::load(&dir).unwrap();
    let pdf = unidoc_pdf::PdfDoc::open(&fixture("corpus/06_scan_english.pdf")).unwrap();
    let img = pdf.render(0, 200.0).unwrap();
    let rotated = image::imageops::rotate90(&img);
    let lines = engine.lines(&rotated).unwrap();
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Annual"), "{text}");
    assert!(lines.iter().any(|l| l.angle != 0.0));
}

#[test]
fn resolve_models_dir_accepts_explicit_directory_with_manifest() {
    let dir = std::env::temp_dir().join("unidoc-manifest-only");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), "{\"version\":1,\"models\":[]}").unwrap();
    let resolved = resolve_models_dir(Some(&dir)).unwrap();
    assert_eq!(resolved, dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupted_or_missing_model_file_is_reported() {
    let dir = std::env::temp_dir().join("unidoc-bad-model");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = r#"{"version":1,"models":[{"name":"det","kind":"det","file":"det.onnx","sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":4,"license":"Apache-2.0","source":"https://example.invalid/det.onnx"}]}"#;
    std::fs::write(dir.join("manifest.json"), manifest).unwrap();
    // Missing file -> MissingModel with the fetch hint.
    let err = OcrEngine::load(&dir).unwrap_err();
    assert!(matches!(err, OcrError::MissingModel(_)), "{err}");
    assert!(err.to_string().contains("fetch_models.py"));
    // Wrong byte size -> Model error.
    std::fs::write(dir.join("det.onnx"), b"abc").unwrap();
    let err = OcrEngine::load(&dir).unwrap_err();
    assert!(matches!(err, OcrError::Model(_)), "{err}");
    assert!(err.to_string().contains("size mismatch"), "{err}");
    // Right size, wrong content -> SHA-256 mismatch.
    std::fs::write(dir.join("det.onnx"), b"abcd").unwrap();
    let err = OcrEngine::load(&dir).unwrap_err();
    assert!(matches!(err, OcrError::Model(_)), "{err}");
    assert!(err.to_string().contains("SHA-256 mismatch"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blank_image_yields_no_lines() {
    let Some(dir) = models_dir() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let engine = OcrEngine::load(&dir).unwrap();
    let img = image::RgbImage::from_pixel(300, 200, image::Rgb([255, 255, 255]));
    let lines = engine.lines(&img).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
fn upright_scan_keeps_zero_angle_and_top_down_order() {
    let Some(dir) = models_dir() else {
        eprintln!("skip: UNIDOC_MODELS_DIR with models not set");
        return;
    };
    let engine = OcrEngine::load(&dir).unwrap();
    let pdf = unidoc_pdf::PdfDoc::open(&fixture("corpus/06_scan_english.pdf")).unwrap();
    let img = pdf.render(0, 150.0).unwrap();
    let lines = engine.lines(&img).unwrap();
    assert!(lines.iter().all(|l| l.angle == 0.0), "{lines:?}");
    let title = lines
        .iter()
        .position(|l| l.text.contains("Annual"))
        .unwrap_or_else(|| {
            panic!(
                "no title in {:?}",
                lines.iter().map(|l| &l.text).collect::<Vec<_>>()
            )
        });
    assert_eq!(title, 0, "title should be the topmost line");
}

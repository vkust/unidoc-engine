use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_unidoc-engine")
}
fn fixture(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn parse_digital_pdf_emits_valid_json() {
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("corpus/01_digital_report.pdf"))
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["schema"], "pdftoall-document/1");
    assert_eq!(v["pages"].as_array().unwrap().len(), 2);
}

#[test]
fn corrupt_pdf_exits_2_and_scan_without_models_exits_3() {
    let dir = std::env::temp_dir().join("unidoc-cli-bad");
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.pdf");
    std::fs::write(&bad, b"not a pdf").unwrap();
    let out = Command::new(bin())
        .args(["parse"])
        .arg(&bad)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error:"));
    let empty = dir.join("empty-models");
    std::fs::create_dir_all(&empty).unwrap();
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("corpus/05_scan_cyrillic.pdf"))
        .arg("--models-dir")
        .arg(&empty)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn version_prints_binary_name_and_version() {
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("unidoc-engine {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn output_flag_writes_json_file_and_stdout_stays_empty() {
    let path = std::env::temp_dir().join(format!("unidoc-cli-out-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("corpus/03_tables.pdf"))
        .arg("--json")
        .arg("-o")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    let text = std::fs::read_to_string(&path).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["schema"], "pdftoall-document/1");
    assert_eq!(v["pages"].as_array().unwrap().len(), 1);
    let blocks = v["pages"][0]["blocks"].as_array().unwrap();
    assert_eq!(blocks.iter().filter(|b| b["kind"] == "table").count(), 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn no_ocr_flag_keeps_scan_page_as_image_without_models() {
    let dir = std::env::temp_dir().join("unidoc-cli-no-ocr");
    let empty = dir.join("empty-models");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&empty).unwrap();
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("corpus/05_scan_cyrillic.pdf"))
        .arg("--no-ocr")
        .arg("--models-dir")
        .arg(&empty)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["scanned"], true);
    let blocks = v["pages"][0]["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["kind"], "image");
    assert!(blocks[0]["image"]["data_b64"].as_str().is_some());
    assert_eq!(v["pages"][0]["background"], serde_json::Value::Null);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_dpi_and_unsupported_files_exit_2() {
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("corpus/01_digital_report.pdf"))
        .arg("--ocr-dpi")
        .arg("0")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error:"));

    let dir = std::env::temp_dir().join("unidoc-cli-unsupported");
    std::fs::create_dir_all(&dir).unwrap();
    let txt = dir.join("notes.txt");
    std::fs::write(&txt, b"plain text").unwrap();
    let out = Command::new(bin())
        .args(["parse"])
        .arg(&txt)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error:"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parses_image_file_without_ocr() {
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("images/sample.png"))
        .arg("--json")
        .arg("--no-ocr")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["schema"], "pdftoall-document/1");
    assert_eq!(v["engine"], "unidoc");
    assert_eq!(v["scanned"], true);
    assert!(v["source"].as_str().unwrap().ends_with("sample.png"));
    let pages = v["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0]["number"], 1);
    assert!((pages[0]["width"].as_f64().unwrap() - 841.89).abs() < 0.02);
    let blocks = pages[0]["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0]["kind"], "image");
    assert_eq!(blocks[0]["image"]["ext"], "png");
    assert_eq!(blocks[0]["image"]["width"], 40);
    assert_eq!(blocks[0]["image"]["height"], 20);
    assert!(blocks[0]["image"]["data_b64"].as_str().is_some());
    assert!(pages[0]["background"].is_null());
}

#[test]
fn corrupt_image_exits_2_and_image_without_models_exits_3() {
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("images/corrupt.png"))
        .arg("--no-ocr")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("error: cannot read image:"), "{stderr}");

    let dir = std::env::temp_dir().join("unidoc-cli-image-no-models");
    let empty = dir.join("empty-models");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&empty).unwrap();
    let out = Command::new(bin())
        .args(["parse"])
        .arg(fixture("images/sample.png"))
        .arg("--models-dir")
        .arg(&empty)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("error:"), "{stderr}");
    assert!(
        stderr.contains("fetch_models.py") || stderr.contains("UNIDOC_MODELS_DIR"),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

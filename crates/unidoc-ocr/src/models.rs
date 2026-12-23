//! Model manifest, model directory resolution and checksum verification.
//!
//! `models/manifest.json` pins every ONNX weight file and character
//! dictionary by byte size and SHA-256. Model files themselves are not
//! committed; `scripts/fetch_models.py` downloads and verifies them.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::OcrError;

/// Name of the manifest file inside a models directory.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Parsed `models/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelManifest {
    /// Manifest format version (currently 1).
    pub version: u32,
    /// All model and dictionary files.
    pub models: Vec<ModelSpec>,
}

/// One entry of [`ModelManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    /// Logical name, e.g. `det`, `cls`, `rec_cyrillic`, `dict_cyrillic`.
    pub name: String,
    /// One of `det`, `cls`, `rec` or `dict`.
    pub kind: String,
    /// File name inside the models directory.
    pub file: String,
    /// Lower-case hex SHA-256 of the file contents.
    pub sha256: String,
    /// Exact file size in bytes.
    pub bytes: u64,
    /// SPDX license identifier (the bundled PP-OCR weights are Apache-2.0).
    pub license: String,
    /// Upstream download URL.
    pub source: String,
    /// For `rec` entries: file name of the matching `dict` entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dict: Option<String>,
}

fn missing_help(checked: &[PathBuf]) -> String {
    let list = checked
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "manifest.json not found; checked: {list}; run scripts/fetch_models.py or set UNIDOC_MODELS_DIR"
    )
}

/// Resolve the directory that holds `manifest.json`.
///
/// Search order: explicit path, `UNIDOC_MODELS_DIR`, `<exe_dir>/models`,
/// `<exe_dir>/../models`, `./models`. When no candidate contains
/// `manifest.json`, [`OcrError::MissingModel`] lists every checked path and
/// mentions `scripts/fetch_models.py`.
pub fn resolve_models_dir(explicit: Option<&Path>) -> Result<PathBuf, OcrError> {
    let has_manifest = |dir: &Path| dir.join(MANIFEST_FILE).is_file();

    if let Some(dir) = explicit {
        if has_manifest(dir) {
            return Ok(dir.to_path_buf());
        }
        return Err(OcrError::MissingModel(missing_help(&[dir.to_path_buf()])));
    }

    let mut checked = Vec::new();

    if let Some(env_dir) = std::env::var_os("UNIDOC_MODELS_DIR") {
        if !env_dir.is_empty() {
            let dir = PathBuf::from(env_dir);
            checked.push(dir.clone());
            if has_manifest(&dir) {
                return Ok(dir);
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            for candidate in [exe_dir.join("models"), exe_dir.join("..").join("models")] {
                checked.push(candidate.clone());
                if has_manifest(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }

    let cwd = PathBuf::from("models");
    checked.push(cwd.clone());
    if has_manifest(&cwd) {
        return Ok(cwd);
    }

    Err(OcrError::MissingModel(missing_help(&checked)))
}

/// Whether a manifest file name is a plain name inside the models directory.
pub(crate) fn validate_file_name(spec: &ModelSpec, file: &str) -> Result<(), OcrError> {
    let unsafe_name = file.is_empty()
        || file == "."
        || file == ".."
        || file.contains('/')
        || file.contains('\\')
        || Path::new(file).is_absolute();
    if unsafe_name {
        return Err(OcrError::Model(format!(
            "{}: unsafe file name {file:?} in manifest",
            spec.name
        )));
    }
    Ok(())
}

/// Compute the lower-case hex SHA-256 of a file.
pub(crate) fn sha256_file(path: &Path) -> Result<String, OcrError> {
    let bytes = std::fs::read(path)
        .map_err(|err| OcrError::Model(format!("cannot read {}: {err}", path.display())))?;
    Ok(sha256_hex(&bytes))
}

/// Lower-case hex SHA-256 of a byte slice.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Verify one manifest entry on disk (existence, byte size, SHA-256).
pub(crate) fn verify_model_file(models_dir: &Path, spec: &ModelSpec) -> Result<PathBuf, OcrError> {
    validate_file_name(spec, &spec.file)?;
    let path = models_dir.join(&spec.file);
    if !path.is_file() {
        return Err(OcrError::MissingModel(format!(
            "model file {} ({}) is missing; looked in {}; run scripts/fetch_models.py or set UNIDOC_MODELS_DIR",
            spec.name,
            spec.file,
            path.display()
        )));
    }
    let size = std::fs::metadata(&path)
        .map_err(|err| OcrError::Model(format!("cannot stat {}: {err}", path.display())))?
        .len();
    if size != spec.bytes {
        return Err(OcrError::Model(format!(
            "{} ({}): size mismatch: expected {} bytes, got {size}; re-run scripts/fetch_models.py",
            spec.name,
            path.display(),
            spec.bytes
        )));
    }
    let actual = sha256_file(&path)?;
    let expected = spec.sha256.to_ascii_lowercase();
    if actual != expected {
        return Err(OcrError::Model(format!(
            "{} ({}): SHA-256 mismatch: expected {expected}, got {actual}; re-run scripts/fetch_models.py",
            spec.name,
            path.display()
        )));
    }
    Ok(path)
}

/// Read and verify the manifest and all files it lists.
pub(crate) fn load_and_verify(
    models_dir: &Path,
) -> Result<(ModelManifest, Vec<PathBuf>), OcrError> {
    let manifest_path = models_dir.join(MANIFEST_FILE);
    if !manifest_path.is_file() {
        return Err(OcrError::MissingModel(missing_help(&[
            models_dir.to_path_buf()
        ])));
    }
    let text = std::fs::read_to_string(&manifest_path).map_err(|err| {
        OcrError::Model(format!("cannot read {}: {err}", manifest_path.display()))
    })?;
    let manifest: ModelManifest = serde_json::from_str(&text)
        .map_err(|err| OcrError::Model(format!("invalid {}: {err}", manifest_path.display())))?;
    if manifest.models.is_empty() {
        return Err(OcrError::Model(format!(
            "{}: no models listed",
            manifest_path.display()
        )));
    }
    let mut paths = Vec::with_capacity(manifest.models.len());
    for spec in &manifest.models {
        paths.push(verify_model_file(models_dir, spec)?);
    }
    Ok((manifest, paths))
}

/// Read a dictionary file: one character per line, UTF-8.
///
/// The first line of the PP-OCR dictionaries is a single space, which is
/// preserved. A trailing newline is ignored.
pub(crate) fn read_dict_lines(path: &Path) -> Result<Vec<String>, OcrError> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        OcrError::Model(format!("cannot read dictionary {}: {err}", path.display()))
    })?;
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.is_empty() {
        return Err(OcrError::Model(format!(
            "dictionary {} is empty",
            path.display()
        )));
    }
    Ok(lines)
}

#![forbid(unsafe_code)]

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use unidoc_engine::{parse_file, EngineError, ParseOptions};

#[derive(Debug, Parser)]
#[command(
    name = "unidoc-engine",
    version,
    about = "UniDoc parser: PDF and images to pdftoall-document/1 JSON"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Parse a PDF or image file into the pdftoall-document/1 JSON model.
    Parse {
        /// Input file (PDF or image).
        file: PathBuf,
        /// Output JSON to stdout (the default; accepted for compatibility).
        #[arg(long)]
        json: bool,
        /// Write the JSON document to this file instead of stdout.
        #[arg(short = 'o', value_name = "PATH")]
        output: Option<PathBuf>,
        /// Directory with OCR models and manifest.json (overrides
        /// UNIDOC_MODELS_DIR).
        #[arg(long, value_name = "DIR")]
        models_dir: Option<PathBuf>,
        /// OCR render resolution in DPI (long side is capped at 3500 px).
        #[arg(long, value_name = "DPI", default_value_t = 200.0)]
        ocr_dpi: f64,
        /// Do not run OCR; scanned pages become a page image block.
        #[arg(long)]
        no_ocr: bool,
        /// Run OCR on every page, including digital ones.
        #[arg(long)]
        force_ocr: bool,
    },
}

fn run() -> Result<(), EngineError> {
    let cli = Cli::parse();
    match cli.command {
        Command::Parse {
            file,
            json: _,
            output,
            models_dir,
            ocr_dpi,
            no_ocr,
            force_ocr,
        } => {
            if !ocr_dpi.is_finite() || ocr_dpi <= 0.0 {
                return Err(EngineError::Input(format!(
                    "invalid --ocr-dpi value {ocr_dpi}: expected a positive number"
                )));
            }
            let opts = ParseOptions {
                models_dir,
                ocr_dpi: ocr_dpi as f32,
                ocr_enabled: !no_ocr,
                force_ocr,
            };
            let document = parse_file(&file, &opts)?;
            // Stream the document straight into the writer instead of building
            // a second full JSON String in memory (large multi-page documents
            // carry many embedded base64 images/backgrounds).
            let serialize = |writer: &mut dyn Write| {
                serde_json::to_writer(writer, &document)
                    .map_err(|err| EngineError::Json(format!("cannot serialize JSON: {err}")))
            };
            match output {
                Some(path) => {
                    let file = std::fs::File::create(&path).map_err(|err| {
                        EngineError::Io(format!("cannot write {}: {err}", path.display()))
                    })?;
                    let mut writer = BufWriter::new(file);
                    serialize(&mut writer)?;
                    writer.flush().map_err(|err| {
                        EngineError::Io(format!("cannot write {}: {err}", path.display()))
                    })?;
                }
                None => {
                    let stdout = std::io::stdout();
                    let mut writer = BufWriter::new(stdout.lock());
                    serialize(&mut writer)?;
                    writer
                        .write_all(b"\n")
                        .and_then(|()| writer.flush())
                        .map_err(|err| EngineError::Io(format!("cannot write stdout: {err}")))?;
                }
            }
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            match error {
                EngineError::Input(_) => ExitCode::from(2),
                EngineError::Ocr(_) => ExitCode::from(3),
                EngineError::Json(_) | EngineError::Io(_) => ExitCode::from(1),
            }
        }
    }
}

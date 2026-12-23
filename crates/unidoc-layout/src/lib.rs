//! UniDoc layout engine.
//!
//! Turns PDFium characters and graphics into logical page blocks. For now it
//! exposes the line/run builder ported from PdfToAll's `ingest.py`.

#![forbid(unsafe_code)]

pub mod lines;

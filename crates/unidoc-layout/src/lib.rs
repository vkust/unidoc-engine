//! UniDoc layout engine.
//!
//! Turns PDFium characters and graphics into logical page blocks: the
//! line/run builder and the block/furniture heuristics ported from PdfToAll's
//! `ingest.py`.

#![forbid(unsafe_code)]

pub mod blocks;
pub mod lines;

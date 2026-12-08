//! FCPXML 1.8–1.11 import and FCPXML 1.9/1.10/1.11 export for DaVinci Resolve.

pub mod export;
pub mod import;

pub use export::{build_passthrough_cut_plan, export_fcpxml, export_fcpxml_to_file};
pub use import::{import_fcpxml, import_fcpxml_file, ImportedClipRef, ImportedTimeline};

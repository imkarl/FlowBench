//! Read-only access to Feishu / Lark online spreadsheets through the official `lark-cli`.
//!
//! Only a fixed set of read commands is exposed. Nothing in this crate can change a document.

mod client;
mod link;
mod normalize;

pub use client::{LarkCli, LarkError, LarkIdentityStatus, LarkStatus, Workbook};
pub use link::{SheetLink, parse_sheet_link};
pub use normalize::{CellChunk, FloatImage, apply_float_images, fill_merged_cells, parse_cells};

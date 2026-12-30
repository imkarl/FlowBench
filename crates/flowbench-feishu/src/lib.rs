//! Access to Feishu / Lark online spreadsheets through the official `lark-cli`.
//!
//! Only a fixed set of commands is exposed. The one change this crate can make to a document is
//! replacing the text of a single cell, and only while the cell still has the expected text.

mod client;
mod link;
mod normalize;

pub use client::{CellValue, LarkCli, LarkError, LarkIdentityStatus, LarkStatus, Workbook};
pub use link::{SheetLink, parse_sheet_link};
pub use normalize::{
    CellChunk, FloatImage, apply_float_images, column_letters, fill_merged_cells, parse_cells,
};

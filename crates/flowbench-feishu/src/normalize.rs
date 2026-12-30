use std::collections::BTreeMap;

use flowbench_core::{SheetAttachment, SheetCell, SheetImage, SheetRow};
use serde_json::Value;

/// One page of a sheet as returned by `+cells-get`.
#[derive(Debug, Clone, Default)]
pub struct CellChunk {
    pub rows: BTreeMap<u32, Vec<SheetCell>>,
    pub last_row: Option<u32>,
    pub has_more: bool,
    pub revision: i64,
}

/// An image placed over the grid rather than inside a cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloatImage {
    pub row: u32,
    pub column: usize,
    pub image: SheetImage,
}

/// Converts `data` of a `+cells-get` response, placing cells by the reported indices because
/// hidden rows or truncation make array positions unreliable.
pub fn parse_cells(data: &Value, column_count: usize) -> CellChunk {
    let mut chunk = CellChunk {
        has_more: data["has_more"].as_bool().unwrap_or(false),
        revision: data["revision"].as_i64().unwrap_or(0),
        ..Default::default()
    };
    for range in data["ranges"].as_array().into_iter().flatten() {
        chunk.has_more |= range["truncated"].as_bool().unwrap_or(false);
        let columns: Vec<Option<usize>> = array(&range["col_indices"])
            .iter()
            .map(|c| c.as_str().and_then(column_index))
            .collect();
        for (row_number, cells) in array(&range["row_indices"])
            .iter()
            .zip(array(&range["cells"]))
        {
            let Some(row_number) = row_number.as_u64().map(|n| n as u32) else {
                continue;
            };
            chunk.last_row = chunk.last_row.max(Some(row_number));
            let mut out = vec![SheetCell::default(); column_count];
            for (column, cell) in columns.iter().zip(array(cells)) {
                if let Some(slot) = column.and_then(|c| out.get_mut(c)) {
                    *slot = parse_cell(cell);
                }
            }
            chunk.rows.insert(row_number, out);
        }
    }
    chunk
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn parse_cell(cell: &Value) -> SheetCell {
    let mut out = SheetCell::default();
    let mut rich = String::new();
    for part in array(&cell["rich_text"]) {
        let text = part["text"].as_str().unwrap_or("");
        match part["type"].as_str().unwrap_or("") {
            "embed-image" => {
                if let Some(token) = part["image_token"].as_str() {
                    out.images.push(SheetImage {
                        token: token.to_string(),
                        width: part["image_width"].as_i64(),
                        height: part["image_height"].as_i64(),
                    });
                }
            }
            "attachment" => {
                let token = part["attachment_token"].as_str().unwrap_or("").to_string();
                let mime_type = part["mime_type"].as_str().unwrap_or("").to_string();
                if mime_type.starts_with("image/") && !token.is_empty() {
                    out.images.push(SheetImage {
                        token,
                        width: None,
                        height: None,
                    });
                } else {
                    out.attachments.push(SheetAttachment {
                        token,
                        name: text.to_string(),
                        mime_type,
                    });
                }
                rich.push_str(text);
            }
            "mention" => {
                let name = text.trim().to_string();
                if !name.is_empty() && !out.mentions.contains(&name) {
                    out.mentions.push(name);
                }
                rich.push_str(text);
            }
            _ => rich.push_str(text),
        }
    }
    out.text = match &cell["value"] {
        Value::String(s) => s.clone(),
        Value::Null => rich,
        Value::Array(items) => items.iter().map(scalar_text).collect::<Vec<_>>().join(", "),
        other => scalar_text(other),
    }
    .replace("\r\n", "\n")
    .trim()
    .to_string();
    out
}

fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `A` → 0, `Z` → 25, `AA` → 26.
pub(crate) fn column_index(letters: &str) -> Option<usize> {
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let mut index = 0usize;
    for c in letters.chars() {
        if !c.is_ascii_uppercase() {
            return None;
        }
        index = index * 26 + (c as usize - 'A' as usize + 1);
    }
    Some(index - 1)
}

/// 0 → `A`, 26 → `AA`.
pub fn column_letters(mut index: usize) -> String {
    let mut out = String::new();
    loop {
        out.insert(0, (b'A' + (index % 26) as u8) as char);
        if index < 26 {
            return out;
        }
        index = index / 26 - 1;
    }
}

/// Parses `D25` into (column, row).
pub(crate) fn parse_address(address: &str) -> Option<(usize, u32)> {
    let split = address.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = address.split_at(split);
    Some((column_index(letters)?, digits.parse().ok()?))
}

/// Copies the value of a vertically merged block into its remaining rows, which the API reports
/// as empty. Horizontal merges are left alone: repeating them would duplicate task sections.
pub fn fill_merged_cells(rows: &mut BTreeMap<u32, Vec<SheetCell>>, merges: &[String]) {
    for range in merges {
        let Some((start, end)) = range.split_once(':') else {
            continue;
        };
        let (Some((column, first)), Some((_, last))) = (parse_address(start), parse_address(end))
        else {
            continue;
        };
        let Some(source) = rows.get(&first).and_then(|r| r.get(column)).cloned() else {
            continue;
        };
        if source.is_empty() {
            continue;
        }
        for (_, cells) in rows.range_mut(first..=last).skip(1) {
            if let Some(cell) = cells.get_mut(column)
                && cell.is_empty()
            {
                *cell = source.clone();
            }
        }
    }
}

pub fn apply_float_images(
    rows: &mut BTreeMap<u32, Vec<SheetCell>>,
    images: Vec<FloatImage>,
    column_count: usize,
) {
    for float in images {
        if float.column >= column_count {
            continue;
        }
        rows.entry(float.row)
            .or_insert_with(|| vec![SheetCell::default(); column_count])[float.column]
            .images
            .push(float.image);
    }
}

pub(crate) fn into_sheet_rows(rows: BTreeMap<u32, Vec<SheetCell>>) -> Vec<SheetRow> {
    rows.into_iter()
        .filter(|(_, cells)| cells.iter().any(|c| !c.is_empty()))
        .map(|(row, cells)| SheetRow { row, cells })
        .collect()
}

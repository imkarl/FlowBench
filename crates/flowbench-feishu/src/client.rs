use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use flowbench_agent::{build_sanitized_env, resolve_tool_binary};
use flowbench_core::{SheetData, SheetIdentity, SheetImage, SheetSummary};
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;
use tokio::process::Command;

use crate::link::is_safe_token;
use crate::normalize::{
    FloatImage, apply_float_images, column_letters, fill_merged_cells, into_sheet_rows,
    parse_address, parse_cells,
};

const READ_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// Rows requested per call; the response may still be shorter and is then continued.
const ROWS_PER_READ: u32 = 2000;
const MAX_CHARS_PER_READ: &str = "8000000";
const MAX_ROWS: u32 = 20_000;
const MAX_COLUMNS: u32 = 200;

/// Scopes needed to read sheets, download their images, and update the status column.
const LOGIN_COMMAND: &str = "lark-cli auth login --scope \"sheets:spreadsheet.meta:read sheets:spreadsheet:read sheets:spreadsheet:write_only wiki:node:retrieve wiki:node:read docs:document.media:download\"";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LarkError {
    #[error("{0}")]
    InvalidLink(String),
    #[error("未找到 lark-cli。请先运行 npm install -g @larksuite/cli 安装")]
    NotInstalled,
    #[error("飞书账号未登录或授权已过期。请在终端运行：{LOGIN_COMMAND}")]
    NotLoggedIn,
    #[error("飞书授权缺少所需权限：{0}。请在终端运行：{LOGIN_COMMAND}")]
    MissingScope(String),
    #[error("当前身份没有阅读该文档的权限，请让文档所有者授权，或切换读取身份")]
    NoReadPermission,
    #[error("当前身份没有该文档的导出权限，无法下载图片。请让文档所有者开通，或切换读取身份")]
    NoExportPermission,
    #[error("当前身份没有编辑该文档的权限，无法修改状态。请让文档所有者授权")]
    NoWritePermission,
    #[error("文档不存在或已删除")]
    NotFound,
    #[error("访问飞书超时，请稍后重试")]
    Timeout,
    #[error("访问飞书失败：{0}")]
    Other(String),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LarkIdentityStatus {
    pub available: bool,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LarkStatus {
    pub installed: bool,
    pub resolved_path: Option<String>,
    pub version: Option<String>,
    pub user: LarkIdentityStatus,
    pub bot: LarkIdentityStatus,
    pub login_command: String,
}

#[derive(Debug, Clone)]
pub struct Workbook {
    pub token: String,
    pub title: String,
    pub revision: i64,
    pub sheets: Vec<SheetSummary>,
}

/// A single cell as it is right now, without values borrowed from merged neighbours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellValue {
    pub text: String,
    /// Document revision the value belongs to; it grows with every edit.
    pub revision: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Download,
    Write,
}

/// Runs a fixed set of `lark-cli` commands: reads, and replacing the exact text of one cell.
#[derive(Debug, Clone, Default)]
pub struct LarkCli {
    binary: Option<PathBuf>,
}

impl LarkCli {
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses a specific executable instead of searching `PATH`.
    pub fn with_binary(path: impl Into<PathBuf>) -> Self {
        Self {
            binary: Some(path.into()),
        }
    }

    fn resolve(&self) -> Option<PathBuf> {
        self.binary
            .clone()
            .or_else(|| resolve_tool_binary("lark-cli"))
    }

    pub async fn status(&self) -> LarkStatus {
        let mut status = LarkStatus {
            login_command: LOGIN_COMMAND.to_string(),
            ..Default::default()
        };
        let Some(binary) = self.resolve() else {
            return status;
        };
        status.installed = true;
        status.resolved_path = Some(binary.to_string_lossy().to_string());
        let timeout = Duration::from_secs(8);
        let (version, auth) = tokio::join!(
            self.run_raw(&["--version"], None, timeout),
            self.run_json(&["auth", "status"], None, timeout)
        );
        status.version = version
            .ok()
            .and_then(|(out, _)| out.lines().next().map(|l| l.trim().to_string()))
            .filter(|v| !v.is_empty());
        if let Ok(auth) = auth {
            let read = |kind: &str| LarkIdentityStatus {
                available: auth["identities"][kind]["available"]
                    .as_bool()
                    .unwrap_or(false),
                name: auth["identities"][kind]["userName"]
                    .as_str()
                    .map(str::to_string),
            };
            status.user = read("user");
            status.bot = read("bot");
        }
        status
    }

    pub async fn workbook(
        &self,
        doc_url: &str,
        identity: SheetIdentity,
    ) -> Result<Workbook, LarkError> {
        let data = self
            .read(
                &[
                    "sheets",
                    "+workbook-info",
                    "--url",
                    doc_url,
                    "--as",
                    identity.as_str(),
                ],
                None,
            )
            .await?;
        let token = data["token"]
            .as_str()
            .filter(|t| is_safe_token(t))
            .ok_or_else(|| LarkError::Other("返回内容缺少文档标识".to_string()))?
            .to_string();
        let sheets = data["sheets"]
            .as_array()
            .into_iter()
            .flatten()
            // Embedded Base tables and other blocks are listed too but have no cells to read.
            .filter(|s| s["resource_type"].as_str().unwrap_or("sheet") == "sheet")
            .filter_map(|s| {
                Some(SheetSummary {
                    sheet_id: s["sheet_id"]
                        .as_str()
                        .filter(|id| is_safe_token(id))?
                        .to_string(),
                    sheet_name: s["sheet_name"].as_str()?.to_string(),
                    row_count: s["row_count"].as_u64().unwrap_or(0) as u32,
                    column_count: s["column_count"].as_u64().unwrap_or(0) as u32,
                    hidden: s["is_hidden"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        Ok(Workbook {
            token,
            title: data["title"].as_str().unwrap_or("").to_string(),
            revision: data["revision"].as_i64().unwrap_or(0),
            sheets,
        })
    }

    /// Reads a whole sheet: cell text, mentions, attachments, and both kinds of images.
    pub async fn sheet(
        &self,
        doc_token: &str,
        sheet: &SheetSummary,
        identity: SheetIdentity,
    ) -> Result<SheetData, LarkError> {
        check_tokens(doc_token, &sheet.sheet_id)?;
        if sheet.row_count > MAX_ROWS {
            return Err(LarkError::Other(format!(
                "工作表有 {} 行，超过 {MAX_ROWS} 行的上限",
                sheet.row_count
            )));
        }
        let columns = sheet.column_count.clamp(1, MAX_COLUMNS) as usize;
        let (cells, floats, merges) = tokio::try_join!(
            self.read_cells(doc_token, sheet, columns, identity),
            self.read_float_images(doc_token, &sheet.sheet_id, identity),
            self.read_merges(doc_token, &sheet.sheet_id, identity),
        )?;
        let (mut rows, revision) = cells;
        fill_merged_cells(&mut rows, &merges);
        apply_float_images(&mut rows, floats, columns);
        Ok(SheetData {
            sheet_id: sheet.sheet_id.clone(),
            sheet_name: sheet.sheet_name.clone(),
            revision,
            column_count: columns,
            rows: into_sheet_rows(rows),
        })
    }

    async fn read_cells(
        &self,
        doc_token: &str,
        sheet: &SheetSummary,
        columns: usize,
        identity: SheetIdentity,
    ) -> Result<(BTreeMap<u32, Vec<flowbench_core::SheetCell>>, i64), LarkError> {
        let last_column = column_letters(columns - 1);
        let mut rows = BTreeMap::new();
        let mut revision = 0;
        let mut next = 1u32;
        while next <= sheet.row_count {
            let end = (next + ROWS_PER_READ - 1).min(sheet.row_count);
            let range = format!("A{next}:{last_column}{end}");
            let data = self
                .read(
                    &[
                        "sheets",
                        "+cells-get",
                        "--spreadsheet-token",
                        doc_token,
                        "--sheet-id",
                        &sheet.sheet_id,
                        "--range",
                        &range,
                        "--include",
                        "value",
                        "--max-chars",
                        MAX_CHARS_PER_READ,
                        "--as",
                        identity.as_str(),
                    ],
                    None,
                )
                .await?;
            let chunk = parse_cells(&data, columns);
            revision = chunk.revision.max(revision);
            rows.extend(chunk.rows);
            next = if chunk.has_more {
                match chunk.last_row {
                    Some(last) if last >= next => last + 1,
                    _ => {
                        return Err(LarkError::Other(format!(
                            "第 {next} 行内容过大，无法完整读取"
                        )));
                    }
                }
            } else {
                end + 1
            };
        }
        Ok((rows, revision))
    }

    async fn read_float_images(
        &self,
        doc_token: &str,
        sheet_id: &str,
        identity: SheetIdentity,
    ) -> Result<Vec<FloatImage>, LarkError> {
        let data = self
            .read(
                &[
                    "sheets",
                    "+float-image-list",
                    "--spreadsheet-token",
                    doc_token,
                    "--sheet-id",
                    sheet_id,
                    "--as",
                    identity.as_str(),
                ],
                None,
            )
            .await?;
        Ok(data["sheets"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|s| s["float_images"].as_array().into_iter().flatten())
            .filter_map(|image| {
                let (column, row) = parse_address(image["address"].as_str()?)?;
                Some(FloatImage {
                    row,
                    column,
                    image: SheetImage {
                        token: image["image_token"].as_str()?.to_string(),
                        width: image["size"]["width"].as_f64().map(|w| w as i64),
                        height: image["size"]["height"].as_f64().map(|h| h as i64),
                    },
                })
            })
            .collect())
    }

    async fn read_merges(
        &self,
        doc_token: &str,
        sheet_id: &str,
        identity: SheetIdentity,
    ) -> Result<Vec<String>, LarkError> {
        let data = self
            .read(
                &[
                    "sheets",
                    "+sheet-info",
                    "--spreadsheet-token",
                    doc_token,
                    "--sheet-id",
                    sheet_id,
                    "--as",
                    identity.as_str(),
                ],
                None,
            )
            .await?;
        Ok(data["merged_cells"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["range"].as_str().map(str::to_string))
            .collect())
    }

    pub async fn cell(
        &self,
        doc_token: &str,
        sheet_id: &str,
        column: usize,
        row: u32,
        identity: SheetIdentity,
    ) -> Result<CellValue, LarkError> {
        check_tokens(doc_token, sheet_id)?;
        let address = format!("{}{row}", column_letters(column));
        let data = self
            .read(
                &[
                    "sheets",
                    "+cells-get",
                    "--spreadsheet-token",
                    doc_token,
                    "--sheet-id",
                    sheet_id,
                    "--range",
                    &format!("{address}:{address}"),
                    "--include",
                    "value",
                    "--as",
                    identity.as_str(),
                ],
                None,
            )
            .await?;
        let mut chunk = parse_cells(&data, column + 1);
        let cell = chunk
            .rows
            .remove(&row)
            .and_then(|mut cells| cells.pop())
            .ok_or_else(|| LarkError::Other(format!("没有读到单元格 {address}")))?;
        Ok(CellValue {
            text: cell.text,
            revision: chunk.revision,
        })
    }

    /// Whether a cell shares its value with others, so that changing it would change them too.
    pub async fn is_merged(
        &self,
        doc_token: &str,
        sheet_id: &str,
        column: usize,
        row: u32,
        identity: SheetIdentity,
    ) -> Result<bool, LarkError> {
        check_tokens(doc_token, sheet_id)?;
        let merges = self.read_merges(doc_token, sheet_id, identity).await?;
        Ok(merges.iter().any(|range| {
            let Some((Some(start), Some(end))) = range
                .split_once(':')
                .map(|(a, b)| (parse_address(a), parse_address(b)))
            else {
                return false;
            };
            (start.0..=end.0).contains(&column) && (start.1..=end.1).contains(&row)
        }))
    }

    /// Changes one cell from `expected` to `replacement`. Feishu compares the whole cell itself,
    /// so a value somebody else entered meanwhile is never overwritten. A cell that does not match
    /// is not an error: read it again to learn what happened.
    pub async fn replace_cell(
        &self,
        doc_token: &str,
        sheet_id: &str,
        (column, row): (usize, u32),
        expected: &str,
        replacement: &str,
        identity: SheetIdentity,
    ) -> Result<(), LarkError> {
        check_tokens(doc_token, sheet_id)?;
        // An empty search text or a missing range would reach far beyond the one cell.
        if row == 0
            || [expected, replacement]
                .iter()
                .any(|t| t.trim().is_empty() || t.starts_with('-'))
        {
            return Err(LarkError::Other("要修改的单元格内容无效".to_string()));
        }
        let address = format!("{}{row}", column_letters(column));
        self.run(
            &[
                "sheets",
                "+cells-replace",
                "--spreadsheet-token",
                doc_token,
                "--sheet-id",
                sheet_id,
                "--range",
                &format!("{address}:{address}"),
                "--find",
                expected,
                "--replacement",
                replacement,
                "--match-case",
                "--match-entire-cell",
                "--as",
                identity.as_str(),
            ],
            None,
            Access::Write,
        )
        .await?;
        Ok(())
    }

    /// Downloads one image. The command checks the document's export permission first; when that
    /// is denied the error is returned as is instead of falling back to the preview endpoint.
    pub async fn download_image(
        &self,
        token: &str,
        identity: SheetIdentity,
    ) -> Result<Vec<u8>, LarkError> {
        if !is_safe_token(token) {
            return Err(LarkError::Other("图片标识无效".to_string()));
        }
        let io = |e: std::io::Error| LarkError::Other(format!("保存图片失败：{e}"));
        let dir = tempfile::tempdir().map_err(io)?;
        // The CLI only writes below its working directory and picks the extension itself.
        self.read(
            &[
                "docs",
                "+media-download",
                "--token",
                token,
                "--output",
                "./image",
                "--as",
                identity.as_str(),
            ],
            Some(dir.path()),
        )
        .await?;
        let mut entries = tokio::fs::read_dir(dir.path()).await.map_err(io)?;
        while let Some(entry) = entries.next_entry().await.map_err(io)? {
            if entry.file_type().await.map_err(io)?.is_file() {
                return tokio::fs::read(entry.path()).await.map_err(io);
            }
        }
        Err(LarkError::Other("下载完成但没有得到文件".to_string()))
    }

    async fn read(&self, args: &[&str], cwd: Option<&Path>) -> Result<Value, LarkError> {
        let access = if args[1] == "+media-download" {
            Access::Download
        } else {
            Access::Read
        };
        self.run(args, cwd, access).await
    }

    /// Runs a command and returns its `data`.
    async fn run(
        &self,
        args: &[&str],
        cwd: Option<&Path>,
        access: Access,
    ) -> Result<Value, LarkError> {
        let timeout = if cwd.is_some() {
            DOWNLOAD_TIMEOUT
        } else {
            READ_TIMEOUT
        };
        let mut json = self.run_json(args, cwd, timeout).await?;
        if json["ok"].as_bool() != Some(true) {
            return Err(classify_error(&json, access));
        }
        Ok(json["data"].take())
    }

    async fn run_json(
        &self,
        args: &[&str],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<Value, LarkError> {
        let (stdout, stderr) = self.run_raw(args, cwd, timeout).await?;
        // Failures are reported as JSON on stderr.
        [&stdout, &stderr]
            .into_iter()
            .find_map(|text| {
                let start = text.find('{')?;
                serde_json::Deserializer::from_str(&text[start..])
                    .into_iter::<Value>()
                    .next()?
                    .ok()
            })
            .ok_or_else(|| {
                let detail: String = stderr.trim().chars().take(300).collect();
                LarkError::Other(if detail.is_empty() {
                    "lark-cli 没有返回可识别的结果".to_string()
                } else {
                    detail
                })
            })
    }

    async fn run_raw(
        &self,
        args: &[&str],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<(String, String), LarkError> {
        let binary = self.resolve().ok_or(LarkError::NotInstalled)?;
        let mut command = Command::new(binary);
        command
            .args(args)
            .env_clear()
            .envs(build_sanitized_env(&HashMap::new()))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| LarkError::Timeout)?
            .map_err(|e| LarkError::Other(format!("无法运行 lark-cli：{e}")))?;
        Ok((
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}

fn check_tokens(doc_token: &str, sheet_id: &str) -> Result<(), LarkError> {
    if is_safe_token(doc_token) && is_safe_token(sheet_id) {
        Ok(())
    } else {
        Err(LarkError::Other("文档标识无效".to_string()))
    }
}

fn classify_error(json: &Value, access: Access) -> LarkError {
    let denied = match access {
        Access::Read => LarkError::NoReadPermission,
        Access::Download => LarkError::NoExportPermission,
        Access::Write => LarkError::NoWritePermission,
    };
    let error = &json["error"];
    let kind = error["type"].as_str().unwrap_or("");
    let subtype = error["subtype"].as_str().unwrap_or("");
    let message = error["message"].as_str().unwrap_or("未知错误");
    let lower = message.to_lowercase();
    match (kind, subtype) {
        ("authentication", _) => LarkError::NotLoggedIn,
        (_, s) if s.contains("scope") => LarkError::MissingScope(message.to_string()),
        ("authorization", _) => denied,
        _ if lower.contains("not found") => LarkError::NotFound,
        _ if lower.contains("permission") || lower.contains("forbidden") => denied,
        _ => LarkError::Other(message.chars().take(300).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_map_to_what_the_user_can_do() {
        let err = |kind: &str, subtype: &str, message: &str, access: Access| {
            classify_error(
                &json!({"ok": false, "error": {"type": kind, "subtype": subtype, "message": message}}),
                access,
            )
        };
        assert_eq!(
            err(
                "authentication",
                "token_missing",
                "need_user_authorization",
                Access::Read
            ),
            LarkError::NotLoggedIn
        );
        assert_eq!(
            err(
                "authorization",
                "permission_denied",
                "no export permission",
                Access::Download
            ),
            LarkError::NoExportPermission
        );
        assert_eq!(
            err("authorization", "permission_denied", "x", Access::Read),
            LarkError::NoReadPermission
        );
        assert_eq!(
            err("authorization", "permission_denied", "x", Access::Write),
            LarkError::NoWritePermission
        );
        assert_eq!(
            err("api", "server_error", "msg=record not found", Access::Read),
            LarkError::NotFound
        );
        assert!(matches!(
            err(
                "authorization",
                "missing_scope",
                "sheets:spreadsheet:read",
                Access::Read
            ),
            LarkError::MissingScope(_)
        ));
        assert!(matches!(
            err("api", "server_error", "boom", Access::Read),
            LarkError::Other(_)
        ));
    }

    #[test]
    fn column_letters_round_trip() {
        for (index, letters) in [(0, "A"), (19, "T"), (25, "Z"), (26, "AA"), (701, "ZZ")] {
            assert_eq!(column_letters(index), letters);
            assert_eq!(crate::normalize::column_index(letters), Some(index));
        }
    }
}

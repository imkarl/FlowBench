use url::Url;

use crate::client::LarkError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetLink {
    /// Document link without query or fragment.
    pub doc_url: String,
    pub sheet_id: Option<String>,
}

const HOSTS: [&str; 3] = ["feishu.cn", "larksuite.com", "larkoffice.com"];

/// Accepts `https://<tenant>.feishu.cn/{wiki,sheets}/<token>?sheet=<id>` links only.
pub fn parse_sheet_link(raw: &str) -> Result<SheetLink, LarkError> {
    let invalid = || {
        LarkError::InvalidLink(
            "请粘贴飞书表格或知识库表格的完整链接，例如 https://xxx.feishu.cn/sheets/…".to_string(),
        )
    };
    let url = Url::parse(raw.trim()).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?.to_ascii_lowercase();
    let known_host = HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")));
    if url.scheme() != "https"
        || !known_host
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let [kind @ ("wiki" | "sheets"), token] = segments[..] else {
        return Err(invalid());
    };
    if !is_safe_token(token) {
        return Err(invalid());
    }
    let sheet_id = url
        .query_pairs()
        .find(|(k, _)| k == "sheet")
        .map(|(_, v)| v.into_owned())
        .filter(|v| is_safe_token(v));
    Ok(SheetLink {
        doc_url: format!("https://{host}/{kind}/{token}"),
        sheet_id,
    })
}

/// Tokens become command arguments, so anything that could read as a flag or path is rejected.
pub(crate) fn is_safe_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && !token.starts_with('-')
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

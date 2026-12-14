//! Tauri 命令前后端契约模型入口。
//!
//! 按业务领域拆分为 `question`、`paper`、`template`、`import`、`system` 五个子模块，
//! 并在此统一重导出全部公开类型，保持 `crate::api::models::*` 外部引用契约零变动。

mod import;
mod paper;
mod question;
mod system;
mod template;

use serde::{Deserialize, Serialize};

pub use import::*;
pub use paper::*;
pub use question::*;
pub use system::*;
pub use template::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RichContentApi {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<serde_json::Value>,
    pub html: String,
    pub plain_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ooxml: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageResultApi<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub page: u32,
    pub page_size: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxDiagnosticApi {
    pub severity: String,
    pub code: String,
    pub part_name: Option<String>,
    pub message: String,
    pub suggested_action: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl CommandError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn database(error: impl std::fmt::Display) -> Self {
        Self::new("DATABASE_ERROR", format!("本地数据库操作失败：{error}"))
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::new("VALIDATION_ERROR", message)
    }
}

pub type CommandResult<T> = Result<T, CommandError>;

pub(super) fn default_usage() -> String {
    "all".to_owned()
}

pub(super) fn default_tag_match_mode() -> String {
    "all".to_owned()
}

pub(super) fn default_page() -> u32 {
    1
}

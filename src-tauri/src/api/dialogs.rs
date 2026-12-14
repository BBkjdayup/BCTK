//! 原生文件/目录选择对话框与系统文件资源管理器打开能力。
//!
//! 统一封装目录选择、单文件打开、导出/备份保存路径选择以及受控文件打开/定位逻辑，
//! 确保所有阻塞式系统弹窗均在 `spawn_blocking` 中运行，绝不跨越弹窗持有维护锁或数据库连接租约。

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::infra::is_symlink_or_reparse_point;

use super::{
    AppState,
    models::{CommandError, CommandResult},
    settings,
};

struct FolderDialogSpec {
    title: &'static str,
    path_error_code: &'static str,
    path_error_label: &'static str,
    task_error_code: &'static str,
    task_error_label: &'static str,
}

struct OpenFileDialogSpec {
    title: &'static str,
    filter_name: &'static str,
    extensions: &'static [&'static str],
    initial_directory: Option<PathBuf>,
    path_error_code: &'static str,
    path_error_label: &'static str,
    task_error_code: &'static str,
    task_error_label: &'static str,
}

struct SaveFileDialogSpec {
    title: &'static str,
    directory: PathBuf,
    file_name: String,
    filter_name: &'static str,
    extensions: &'static [&'static str],
    path_error_code: &'static str,
    path_error_label: &'static str,
    task_error_code: &'static str,
    task_error_label: &'static str,
}

struct ExportSaveSpec {
    default_file_name: &'static str,
    extension: &'static str,
    title: &'static str,
    filter_name: &'static str,
    path_error_code: &'static str,
    task_error_code: &'static str,
    task_error_label: &'static str,
}

/// 弹出原生文件夹选择窗口以选择新的数据目录。
pub(super) async fn pick_data_directory(app: AppHandle) -> CommandResult<Option<String>> {
    pick_folder_dialog(
        app,
        FolderDialogSpec {
            title: "选择空的数据目标文件夹",
            path_error_code: "DATA_MOVE_DIALOG_PATH_INVALID",
            path_error_label: "无法读取目标文件夹路径",
            task_error_code: "DATA_MOVE_DIALOG_TASK_FAILED",
            task_error_label: "目标文件夹选择窗口未能正常完成",
        },
    )
    .await
}

/// 弹出原生文件夹选择窗口以选择默认导出目录。
pub(super) async fn pick_export_directory(app: AppHandle) -> CommandResult<Option<String>> {
    pick_folder_dialog(
        app,
        FolderDialogSpec {
            title: "选择默认导出文件夹",
            path_error_code: "EXPORT_DIRECTORY_PATH_INVALID",
            path_error_label: "无法读取导出文件夹路径",
            task_error_code: "EXPORT_DIRECTORY_DIALOG_FAILED",
            task_error_label: "导出文件夹选择窗口未能正常完成",
        },
    )
    .await
}

/// 在 Windows 文件资源管理器中打开应用本地诊断日志目录（即使处于 `location_locked` 受控降级态也可安全访问）。
pub(super) fn open_logs_directory(app: &AppHandle) -> CommandResult<()> {
    let logs_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|error| {
            CommandError::new(
                "DATA_DIRECTORY_OPEN_FAILED",
                format!("无法确定诊断日志目录位置：{error}"),
            )
        })?
        .join("logs");
    open_directory_in_explorer(&logs_dir)
}

/// 在 Windows 文件资源管理器中打开受控数据目录的指定子组件。
pub(super) async fn open_data_directory(state: &AppState, component: &str) -> CommandResult<()> {
    state.ensure_location_confirmed()?;
    let _maintenance = state.maintenance_read_lease().await;
    state.ensure_location_confirmed()?;
    let path = match component.trim() {
        "root" => state.data_root().clone(),
        "database" => state.data_root().join("database"),
        "resources" => state.data_root().join("resources"),
        "templates" => state.data_root().join("templates"),
        "backup" => state.data_root().join("backup"),
        "export" => state.data_root().join("export"),
        _ => return Err(CommandError::validation("要打开的数据目录类型无效。")),
    };
    open_directory_in_explorer(&path)
}

/// 校验目标路径为安全的真实目录后，通过 Windows 文件资源管理器打开。
fn open_directory_in_explorer(path: &Path) -> CommandResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        CommandError::new(
            "DATA_DIRECTORY_OPEN_FAILED",
            format!("无法检查数据目录：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(CommandError::new(
            "DATA_DIRECTORY_OPEN_FAILED",
            "要打开的位置不是安全的真实目录。",
        ));
    }
    let explorer = windows_explorer_executable("DATA_DIRECTORY_OPEN_FAILED")?;
    Command::new(explorer).arg(path).spawn().map_err(|error| {
        CommandError::new(
            "DATA_DIRECTORY_OPEN_FAILED",
            format!("无法打开 Windows 文件资源管理器：{error}"),
        )
    })?;
    Ok(())
}

/// 校验并直接打开已导出的 `.docx` / `.xlsx` 文件。
pub(super) fn open_exported_file(path: &str) -> CommandResult<()> {
    let exported = validated_exported_document_path(path)?;
    let explorer = windows_explorer_executable("PAPER_EXPORT_OPEN_FAILED")?;
    Command::new(explorer)
        .arg(exported)
        .spawn()
        .map_err(|error| {
            CommandError::new(
                "PAPER_EXPORT_OPEN_FAILED",
                format!("无法通过 Windows 文件资源管理器打开导出文件：{error}"),
            )
        })?;
    Ok(())
}

/// 校验并在 Windows 文件资源管理器中选中定位已导出的 `.docx` / `.xlsx` 文件。
pub(super) fn reveal_exported_file(path: &str) -> CommandResult<()> {
    let exported = validated_exported_document_path(path)?;
    let explorer = windows_explorer_executable("PAPER_EXPORT_REVEAL_FAILED")?;
    Command::new(explorer)
        .arg("/select,")
        .arg(exported)
        .spawn()
        .map_err(|error| {
            CommandError::new(
                "PAPER_EXPORT_REVEAL_FAILED",
                format!("无法在 Windows 文件资源管理器中定位导出文件：{error}"),
            )
        })?;
    Ok(())
}

/// 弹出完整备份保存位置选择窗口。
pub(super) async fn pick_backup_save_path(
    app: AppHandle,
    state: &AppState,
) -> CommandResult<Option<String>> {
    state.ensure_location_confirmed()?;
    // 仅读取静态数据根目录路径，绝不跨越阻塞原生文件对话框持有 maintenance 读锁。
    let backup_dir = state.data_root().join("backup");
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    save_file_dialog(
        app,
        SaveFileDialogSpec {
            title: "选择完整备份保存位置",
            directory: backup_dir,
            file_name: format!("TK试题题库备份_{timestamp}.tqb"),
            filter_name: "TK试题题库备份",
            extensions: &["tqb"],
            path_error_code: "BACKUP_DIALOG_PATH_INVALID",
            path_error_label: "无法读取备份文件路径",
            task_error_code: "BACKUP_DIALOG_TASK_FAILED",
            task_error_label: "备份保存窗口未能正常完成",
        },
    )
    .await
}

/// 弹出题库备份文件选择窗口。
pub(super) async fn pick_backup_file(
    app: AppHandle,
    state: &AppState,
) -> CommandResult<Option<String>> {
    state.ensure_location_confirmed()?;
    // 仅读取静态数据根目录路径，绝不跨越阻塞原生文件对话框持有 maintenance 读锁。
    let backup_dir = state.data_root().join("backup");
    open_file_dialog(
        app,
        OpenFileDialogSpec {
            title: "选择要检查或恢复的题库备份",
            filter_name: "TK试题题库备份",
            extensions: &["tqb"],
            initial_directory: Some(backup_dir),
            path_error_code: "BACKUP_DIALOG_PATH_INVALID",
            path_error_label: "无法读取备份文件路径",
            task_error_code: "BACKUP_DIALOG_TASK_FAILED",
            task_error_label: "备份文件选择窗口未能正常完成",
        },
    )
    .await
}

/// 弹出待导入 Word 文档选择窗口。
pub(super) async fn pick_docx_file(app: AppHandle) -> CommandResult<Option<String>> {
    open_file_dialog(
        app,
        OpenFileDialogSpec {
            title: "选择要导入的 Word 文档",
            filter_name: "Word 文档",
            extensions: &["docx"],
            initial_directory: None,
            path_error_code: "DOCX_DIALOG_PATH_INVALID",
            path_error_label: "无法读取所选文件路径",
            task_error_code: "DOCX_DIALOG_TASK_FAILED",
            task_error_label: "Word 文件选择窗口未能正常完成",
        },
    )
    .await
}

/// 弹出待导入 Excel 题库文件选择窗口。
pub(super) async fn pick_xlsx_file(app: AppHandle) -> CommandResult<Option<String>> {
    open_file_dialog(
        app,
        OpenFileDialogSpec {
            title: "选择要导入的 Excel 题库",
            filter_name: "Excel 工作簿",
            extensions: &["xlsx"],
            initial_directory: None,
            path_error_code: "XLSX_DIALOG_PATH_INVALID",
            path_error_label: "无法读取所选文件路径",
            task_error_code: "XLSX_DIALOG_TASK_FAILED",
            task_error_label: "Excel 文件选择窗口未能正常完成",
        },
    )
    .await
}

/// 弹出 Word 试卷导出保存位置选择窗口。
pub(super) async fn pick_docx_save_path(
    app: AppHandle,
    state: &AppState,
    suggested_name: &str,
) -> CommandResult<Option<String>> {
    pick_export_save_path(
        app,
        state,
        suggested_name,
        ExportSaveSpec {
            default_file_name: "未命名试卷.docx",
            extension: "docx",
            title: "选择 Word 导出位置",
            filter_name: "Word 文档",
            path_error_code: "DOCX_DIALOG_PATH_INVALID",
            task_error_code: "DOCX_DIALOG_TASK_FAILED",
            task_error_label: "Word 保存位置窗口未能正常完成",
        },
    )
    .await
}

/// 弹出 Excel 题库导出保存位置选择窗口。
pub(super) async fn pick_xlsx_save_path(
    app: AppHandle,
    state: &AppState,
    suggested_name: &str,
) -> CommandResult<Option<String>> {
    pick_export_save_path(
        app,
        state,
        suggested_name,
        ExportSaveSpec {
            default_file_name: "TK试题题库.xlsx",
            extension: "xlsx",
            title: "选择 Excel 导出位置",
            filter_name: "Excel 工作簿",
            path_error_code: "XLSX_DIALOG_PATH_INVALID",
            task_error_code: "XLSX_DIALOG_TASK_FAILED",
            task_error_label: "Excel 保存位置窗口未能正常完成",
        },
    )
    .await
}

/// 目录选择对话框共享核心实现。
async fn pick_folder_dialog(
    app: AppHandle,
    spec: FolderDialogSpec,
) -> CommandResult<Option<String>> {
    tokio::task::spawn_blocking(move || {
        let selected = app
            .dialog()
            .file()
            .set_title(spec.title)
            .blocking_pick_folder();
        selected
            .map(|path| {
                path.into_path()
                    .map_err(|error| {
                        CommandError::new(
                            spec.path_error_code,
                            format!("{}：{error}", spec.path_error_label),
                        )
                    })
                    .and_then(|path| unicode_dialog_path(path, spec.path_error_code))
            })
            .transpose()
    })
    .await
    .map_err(|error| {
        CommandError::new(
            spec.task_error_code,
            format!("{}：{error}", spec.task_error_label),
        )
    })?
}

/// 单文件选择对话框共享核心实现。
async fn open_file_dialog(
    app: AppHandle,
    spec: OpenFileDialogSpec,
) -> CommandResult<Option<String>> {
    tokio::task::spawn_blocking(move || {
        let mut builder = app
            .dialog()
            .file()
            .set_title(spec.title)
            .add_filter(spec.filter_name, spec.extensions);
        if let Some(directory) = spec.initial_directory {
            builder = builder.set_directory(directory);
        }
        builder
            .blocking_pick_file()
            .map(|path| {
                path.into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| {
                        CommandError::new(
                            spec.path_error_code,
                            format!("{}：{error}", spec.path_error_label),
                        )
                    })
            })
            .transpose()
    })
    .await
    .map_err(|error| {
        CommandError::new(
            spec.task_error_code,
            format!("{}：{error}", spec.task_error_label),
        )
    })?
}

/// 单文件保存位置对话框共享核心实现。
async fn save_file_dialog(
    app: AppHandle,
    spec: SaveFileDialogSpec,
) -> CommandResult<Option<String>> {
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title(spec.title)
            .set_directory(spec.directory)
            .set_file_name(spec.file_name)
            .add_filter(spec.filter_name, spec.extensions)
            .blocking_save_file()
            .map(|path| {
                path.into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| {
                        CommandError::new(
                            spec.path_error_code,
                            format!("{}：{error}", spec.path_error_label),
                        )
                    })
            })
            .transpose()
    })
    .await
    .map_err(|error| {
        CommandError::new(
            spec.task_error_code,
            format!("{}：{error}", spec.task_error_label),
        )
    })?
}

/// 导出保存对话框共享编排：先净化文件名、读取默认导出目录并立即释放数据库读锁，再弹出保存窗口。
async fn pick_export_save_path(
    app: AppHandle,
    state: &AppState,
    suggested_name: &str,
    spec: ExportSaveSpec,
) -> CommandResult<Option<String>> {
    let safe_name =
        sanitize_export_file_name(suggested_name, spec.default_file_name, spec.extension);
    let database = state.database().await?;
    let app_settings = settings::get_settings(database.pool()).await?;
    // 读取设置后立即释放数据库及 maintenance 读锁，避免阻塞弹窗期间阻塞备份、恢复或数据目录迁移。
    drop(database);
    let default_directory = validated_export_dialog_directory(
        &app_settings.default_export_directory,
        &state.data_root().join("export"),
    )?;
    save_file_dialog(
        app,
        SaveFileDialogSpec {
            title: spec.title,
            directory: default_directory,
            file_name: safe_name,
            filter_name: spec.filter_name,
            extensions: match spec.extension {
                "docx" => &["docx"],
                "xlsx" => &["xlsx"],
                _ => &[],
            },
            path_error_code: spec.path_error_code,
            path_error_label: "无法读取导出文件路径",
            task_error_code: spec.task_error_code,
            task_error_label: spec.task_error_label,
        },
    )
    .await
}

/// 清洗建议导出文件名中的 Windows 非法路径字符、限制最大长度并补齐规范扩展名。
fn sanitize_export_file_name(
    suggested_name: &str,
    default_file_name: &str,
    extension: &str,
) -> String {
    let safe_name = suggested_name
        .trim()
        .chars()
        .map(|character| {
            if matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            ) {
                '_'
            } else {
                character
            }
        })
        .take(120)
        .collect::<String>();
    let suffix = format!(".{extension}");
    if safe_name.is_empty() {
        default_file_name.to_owned()
    } else if safe_name.to_ascii_lowercase().ends_with(&suffix) {
        safe_name
    } else {
        format!("{safe_name}{suffix}")
    }
}

fn validated_exported_document_path(raw: &str) -> CommandResult<PathBuf> {
    let requested = PathBuf::from(raw.trim());
    if raw.trim().is_empty() || !requested.is_absolute() {
        return Err(CommandError::validation("导出文件必须使用非空的绝对路径。"));
    }
    if !requested
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "docx" | "xlsx"))
    {
        return Err(CommandError::validation(
            "只能打开已导出的 .docx 或 .xlsx 文件。",
        ));
    }
    let metadata = fs::symlink_metadata(&requested).map_err(|error| {
        CommandError::new(
            "PAPER_EXPORT_FILE_UNAVAILABLE",
            format!("导出文件不存在或无法访问：{error}"),
        )
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(CommandError::new(
            "PAPER_EXPORT_FILE_UNSAFE",
            "要打开的位置不是安全的普通文件。",
        ));
    }
    let canonical = fs::canonicalize(&requested).map_err(|error| {
        CommandError::new(
            "PAPER_EXPORT_FILE_UNAVAILABLE",
            format!("无法解析导出文件路径：{error}"),
        )
    })?;
    if !canonical
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "docx" | "xlsx"))
    {
        return Err(CommandError::new(
            "PAPER_EXPORT_FILE_UNSAFE",
            "导出文件解析后的类型不是 .docx 或 .xlsx。",
        ));
    }
    Ok(strip_windows_verbatim_prefix(canonical))
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(stripped) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(stripped);
            }
        }
    }
    path
}

fn windows_explorer_executable(code: &'static str) -> CommandResult<PathBuf> {
    let windows_root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| {
            CommandError::new(
                code,
                "无法确定 Windows 系统目录，因此没有启动文件资源管理器。",
            )
        })?;
    let explorer = windows_root.join("explorer.exe");
    let metadata = fs::symlink_metadata(&explorer).map_err(|error| {
        CommandError::new(code, format!("无法检查 Windows 文件资源管理器：{error}"))
    })?;
    if is_symlink_or_reparse_point(&metadata) || !metadata.is_file() {
        return Err(CommandError::new(
            code,
            "Windows 文件资源管理器程序不存在或不是安全的普通文件。",
        ));
    }
    Ok(explorer)
}

fn unicode_dialog_path(path: PathBuf, code: &'static str) -> CommandResult<String> {
    path.into_os_string().into_string().map_err(|_| {
        CommandError::new(
            code,
            "所选路径包含无法安全传给界面的字符，请换一个文件夹后重试。",
        )
    })
}

fn validated_export_dialog_directory(configured: &str, fallback: &Path) -> CommandResult<PathBuf> {
    let requested = if configured.trim().is_empty() {
        fallback.to_path_buf()
    } else {
        PathBuf::from(configured.trim())
    };
    if !requested.is_absolute() {
        return Err(CommandError::new(
            "EXPORT_DEFAULT_DIRECTORY_INVALID",
            "设置中的默认导出目录不是完整绝对路径，请到系统设置中重新选择。",
        ));
    }
    let canonical = fs::canonicalize(&requested).map_err(|error| {
        CommandError::new(
            "EXPORT_DEFAULT_DIRECTORY_UNAVAILABLE",
            format!("设置中的默认导出目录当前不可用，请到系统设置中重新选择：{error}"),
        )
    })?;
    let metadata = fs::metadata(&canonical).map_err(|error| {
        CommandError::new(
            "EXPORT_DEFAULT_DIRECTORY_UNAVAILABLE",
            format!("无法读取设置中的默认导出目录：{error}"),
        )
    })?;
    if !metadata.is_dir() {
        return Err(CommandError::new(
            "EXPORT_DEFAULT_DIRECTORY_INVALID",
            "设置中的默认导出位置不是文件夹，请到系统设置中重新选择。",
        ));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_export_file_name_replaces_illegal_chars_and_appends_extension() {
        assert_eq!(
            sanitize_export_file_name("  ", "未命名试卷.docx", "docx"),
            "未命名试卷.docx"
        );
        assert_eq!(
            sanitize_export_file_name("期中:试卷/一?", "未命名试卷.docx", "docx"),
            "期中_试卷_一_.docx"
        );
        assert_eq!(
            sanitize_export_file_name("题库.XLSX", "TK试题题库.xlsx", "xlsx"),
            "题库.XLSX"
        );
    }
}

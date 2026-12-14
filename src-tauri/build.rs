fn main() {
    // 确保新增、删除或修改 SQL 迁移文件时，Cargo 都会重新编译展开 sqlx::migrate!()，避免二进制静默遗漏新迁移。
    println!("cargo:rerun-if-changed=migrations");
    if let Ok(entries) = std::fs::read_dir("migrations") {
        let mut migration_files: Vec<String> = entries
            .filter_map(|entry| entry.ok().map(|item| item.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("sql"))
            })
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect();
        migration_files.sort();
        for file in migration_files {
            println!("cargo:rerun-if-changed={file}");
        }
    }
    tauri_build::build()
}

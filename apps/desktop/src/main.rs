#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use qemu_profile_core::{
    Catalog, CloneMode, Dashboard, Document, Host, Machine, PRESETS, Preset, Request, checksum,
};
use std::{fs::File, io::Write, path::PathBuf};
use tauri_plugin_dialog::DialogExt;

type Response<T> = std::result::Result<T, String>;

async fn background<T: Send + 'static>(
    work: impl FnOnce(Catalog) -> Result<T> + Send + 'static,
) -> Response<T> {
    tauri::async_runtime::spawn_blocking(move || work(Catalog::open()?))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn dashboard() -> Response<Dashboard> {
    background(|c| c.list()).await
}

#[tauri::command]
async fn environment() -> Response<(Host, &'static [Preset])> {
    background(|c| Ok((c.doctor(), PRESETS))).await
}

#[tauri::command]
async fn draft(preset: String, name: String) -> Response<Document> {
    background(move |c| c.draft(&preset, &name)).await
}

#[tauri::command]
async fn import_file(path: PathBuf) -> Response<Document> {
    background(move |_| {
        ensure!(
            path.extension().and_then(|v| v.to_str()).is_some_and(|e| e
                .eq_ignore_ascii_case("json")
                || e.eq_ignore_ascii_case("profile")),
            "Expected .json or .profile"
        );
        Document::load(&path)
    })
    .await
}

#[tauri::command]
async fn document(id: String) -> Response<Document> {
    background(move |c| c.document(&id)).await
}

#[tauri::command]
async fn preview(doc: Document, edit: Option<String>) -> Response<Machine> {
    background(move |c| c.preview(doc, edit.as_deref())).await
}

#[tauri::command]
async fn save(doc: Document, edit: Option<String>) -> Response<String> {
    background(move |c| c.save(doc, edit.as_deref())).await
}

#[tauri::command]
async fn execute(id: String, request: Request) -> Response<()> {
    background(move |c| {
        ensure!(request.revision.is_some(), "Missing configuration revision");
        c.execute(&id, &request)
    })
    .await
}

#[tauri::command]
async fn clone_vm(
    id: String,
    revision: String,
    target: String,
    mode: CloneMode,
    template: Option<PathBuf>,
    adapter: Option<PathBuf>,
) -> Response<String> {
    background(move |c| match template {
        Some(path) => c.provision(&path, &id, adapter.as_deref(), Some(&revision)),
        None => c.clone_disk(&id, &target, mode, Some(&revision)),
    })
    .await
}

#[tauri::command]
async fn health(id: String) -> Response<Machine> {
    background(move |c| c.health(&id)).await
}

#[tauri::command]
async fn launch_plan(id: String) -> Response<qemu_profile_core::Plan> {
    background(move |c| c.plan(&id)).await
}

#[tauri::command]
async fn screen(id: String, launch: Option<String>) -> Response<String> {
    background(move |c| Ok(STANDARD.encode(c.screenshot(&id, launch.as_deref())?))).await
}

#[tauri::command]
async fn save_frame(app: tauri::AppHandle, png: String) -> Response<bool> {
    background(move |_| {
        let data = STANDARD.decode(png)?;
        ensure!(
            data.len() <= 8 * 1024 * 1024 && data.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Invalid screenshot"
        );
        let Some(file) = app
            .dialog()
            .file()
            .set_file_name("screen.png")
            .add_filter("PNG", &["png"])
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = file.into_path()?;
        ensure!(
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png")),
            "Save as PNG"
        );
        File::create_new(path)?.write_all(&data)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
async fn hash_media(path: PathBuf) -> Response<String> {
    background(move |_| checksum(&path)).await
}

#[tauri::command]
async fn log_tail(id: String) -> Response<String> {
    background(move |c| c.log_tail(&id)).await
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            dashboard,
            environment,
            draft,
            import_file,
            document,
            preview,
            save,
            execute,
            clone_vm,
            health,
            launch_plan,
            screen,
            save_frame,
            hash_media,
            log_tail
        ])
        .run(tauri::generate_context!())
        .expect("QEMU Profile desktop failed to start");
}

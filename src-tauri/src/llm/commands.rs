//! Tauri commands for api.ts section `llm/`.

use super::catalog::{self, CatalogModel, ModelRole};
use super::download::{self, DlError, DlState, DownloadProgress, DownloadSpec};
use super::hardware::{self, Hardware};
use super::runtime;
use super::{relativize, resolve_model_path, RuntimeStatus};
use crate::error::{msg, CmdResult};
use crate::state::AppState;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalModel {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub role: Option<ModelRole>,
    pub catalog_id: Option<String>,
    pub in_data_dir: bool,
}

fn gb(b: u64) -> String {
    format!("{:.1}", b as f64 / GIB as f64)
}

/// Save the active model for a role (stored relative to the data dir when inside it).
pub fn set_role_model(state: &AppState, role: ModelRole, path: Option<&Path>) -> anyhow::Result<()> {
    let mut s = state.settings();
    let v = path.map(|p| relativize(&state.paths.root, p));
    match role {
        ModelRole::Chat => s.chat_model = v,
        ModelRole::Embed => s.embed_model = v,
    }
    state.save_settings(s.clone())?;
    state.llm.update_settings(&s);
    state.indexer.notify_settings_changed();
    Ok(())
}

/// Save the image projector used with the embedding model (None = none).
pub fn set_mmproj(state: &AppState, path: Option<&Path>) -> anyhow::Result<()> {
    let mut s = state.settings();
    s.embed_mmproj = path.map(|p| relativize(&state.paths.root, p));
    state.save_settings(s.clone())?;
    state.llm.update_settings(&s);
    state.indexer.notify_settings_changed();
    Ok(())
}

fn configured_mmproj(state: &AppState) -> Option<PathBuf> {
    let v = state.settings().embed_mmproj?;
    (!v.trim().is_empty()).then(|| resolve_model_path(&state.paths.root, v.trim()))
}

fn configured(state: &AppState, role: ModelRole) -> Option<PathBuf> {
    let s = state.settings();
    let v = match role {
        ModelRole::Chat => s.chat_model,
        ModelRole::Embed => s.embed_model,
    }?;
    (!v.trim().is_empty()).then(|| resolve_model_path(&state.paths.root, v.trim()))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn local_model(state: &AppState, p: &Path) -> LocalModel {
    let name = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let entry = catalog::find_by_file(&name);
    let role = entry.map(|e| e.role).or_else(|| {
        if catalog::is_mmproj_name(&name) {
            return Some(ModelRole::Embed);
        }
        if configured(state, ModelRole::Chat).is_some_and(|c| same_path(&c, p)) {
            Some(ModelRole::Chat)
        } else if configured(state, ModelRole::Embed).is_some_and(|c| same_path(&c, p)) {
            Some(ModelRole::Embed)
        } else if name.to_lowercase().contains("embed") {
            Some(ModelRole::Embed)
        } else {
            None
        }
    });
    LocalModel {
        path: p.to_string_lossy().into_owned(),
        file_name: name,
        size_bytes: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        role,
        catalog_id: entry.map(|e| e.id.to_string()),
        in_data_dir: state.paths.is_inside(p),
    }
}

fn emit_progress(app: &AppHandle, p: DownloadProgress) {
    let _ = app.emit("download-progress", p);
}

fn final_progress(id: &str, label: &str, received: u64, state: DlState, error: Option<String>) -> DownloadProgress {
    DownloadProgress { id: id.into(), label: label.into(), received, total: received, state, error }
}

/// Hardware for the installed runtime (or, before install, for the build that would be chosen).
fn detect_hardware(paths: &crate::paths::DataPaths) -> Hardware {
    let rt = runtime::find(paths);
    let backend = runtime::read_config(paths).backend;
    hardware::detect(&paths.root, rt.as_ref().map(|r| (r.variant.as_str(), r.force_cpu)), backend)
}

#[tauri::command]
pub async fn hardware_info(state: State<'_, Arc<AppState>>) -> CmdResult<Hardware> {
    let paths = state.paths.clone();
    let hw = tauri::async_runtime::spawn_blocking(move || detect_hardware(&paths))
        .await
        .map_err(|e| msg(e.to_string()))?;
    Ok(hw)
}

#[tauri::command]
pub async fn model_catalog(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<CatalogModel>> {
    let paths = state.paths.clone();
    let list = tauri::async_runtime::spawn_blocking(move || catalog::build(&detect_hardware(&paths), &paths.models()))
        .await
        .map_err(|e| msg(e.to_string()))?;
    Ok(list)
}

#[tauri::command]
pub fn list_local_models(state: State<'_, Arc<AppState>>) -> CmdResult<Vec<LocalModel>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(state.paths.models()) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_file() && name.ends_with(".gguf") && !name.starts_with("mmproj") {
                paths.push(p);
            }
        }
    }
    for role in [ModelRole::Chat, ModelRole::Embed] {
        if let Some(p) = configured(&state, role) {
            if p.is_file() && !paths.iter().any(|x| same_path(x, &p)) {
                paths.push(p);
            }
        }
    }
    paths.sort();
    Ok(paths.iter().map(|p| local_model(&state, p)).collect())
}

fn is_gguf(p: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"GGUF"
}

/// Validate a GGUF chosen from disk and (with `copy`) copy it into the models folder.
async fn import_gguf(state: &AppState, path: &str, copy: bool) -> CmdResult<PathBuf> {
    if has_parent_dir(path) {
        return Err(msg("That file could not be found."));
    }
    let src = std::fs::canonicalize(path).map_err(|_| msg("That file could not be found."))?;
    if !src.is_file() {
        return Err(msg("That file could not be found."));
    }
    if !is_gguf(&src) {
        return Err(msg("That file is not a model file OfficeBuddy can use (a .gguf file is needed)."));
    }
    let models = state.paths.models();
    let models_canon = std::fs::canonicalize(&models).unwrap_or_else(|_| models.clone());
    if !(copy && !src.starts_with(&models_canon)) {
        return Ok(src);
    }
    tauri::async_runtime::spawn_blocking(move || copy_imported_model(&src, &models))
        .await
        .map_err(|e| msg(e.to_string()))?
}

fn copy_imported_model(src: &Path, models: &Path) -> CmdResult<PathBuf> {
    use std::{fs, io};
    let name = src.file_name().ok_or_else(|| msg("Invalid file name"))?;
    let size = src.metadata()?.len();
    fs::create_dir_all(models)?;
    // Only copy once, even if another import claims the candidate name while we write.
    let mut staged = None;
    for number in 0.. {
        let dest = if number == 0 { models.join(name) } else { models.join(crate::fs_ops::copy_name(src, false, number)) };
        match fs::symlink_metadata(&dest) {
            Ok(meta) => {
                if meta.is_file() && meta.len() == size
                    && crate::versions::same_content(&mut fs::File::open(src)?, &mut fs::File::open(&dest)?)?
                {
                    return Ok(dest);
                }
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if staged.is_none() {
            let free = hardware::free_disk_bytes(models).unwrap_or(u64::MAX);
            if free < size.saturating_add(GIB) {
                return Err(msg(format!(
                    "Not enough free disk space to copy the model: needs {} GB, {} GB free.", gb(size + GIB), gb(free)
                )));
            }
            let mut tmp = tempfile::NamedTempFile::new_in(models)?;
            io::copy(&mut fs::File::open(src)?, tmp.as_file_mut())?;
            tmp.as_file().sync_all()?;
            staged = Some(tmp.into_temp_path());
        }
        match crate::fs_ops::rename_new(staged.as_ref().unwrap(), &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!()
}

#[tauri::command]
pub async fn add_model_from_disk(
    state: State<'_, Arc<AppState>>,
    path: String,
    role: ModelRole,
    copy: bool,
) -> CmdResult<LocalModel> {
    let target = import_gguf(&state, &path, copy).await?;
    set_role_model(&state, role, Some(&target))?;
    Ok(local_model(&state, &target))
}

/// Use an image projector (`mmproj-*.gguf`) chosen from disk for "Search images too".
#[tauri::command]
pub async fn add_mmproj_from_disk(state: State<'_, Arc<AppState>>, path: String, copy: bool) -> CmdResult<LocalModel> {
    let target = import_gguf(&state, &path, copy).await?;
    set_mmproj(&state, Some(&target))?;
    let mut lm = local_model(&state, &target);
    lm.role = Some(ModelRole::Embed);
    Ok(lm)
}

/// Choose (or with `null` forget) the image projector.
#[tauri::command]
pub fn set_active_mmproj(state: State<'_, Arc<AppState>>, path: Option<String>) -> CmdResult<()> {
    let p = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let p = resolve_model_path(&state.paths.root, s);
            if !p.is_file() {
                return Err(msg("That file could not be found."));
            }
            Some(p)
        }
        None => None,
    };
    set_mmproj(&state, p.as_deref())?;
    Ok(())
}

/// JPEG preview of an image file for search results (never for cloud-only files: reading one
/// would download it).
#[tauri::command]
pub async fn image_thumbnail(path: String, max_px: u32) -> CmdResult<tauri::ipc::Response> {
    let p = PathBuf::from(&path);
    let bytes = tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<Vec<u8>> {
        let md = std::fs::metadata(&p)?;
        anyhow::ensure!(!crate::indexer::scan::is_cloud_only(&md), "This picture is only in the cloud.");
        crate::imaging::thumbnail(&p, max_px)
    })
    .await
    .map_err(|e| msg(e.to_string()))??;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub fn set_active_model(state: State<'_, Arc<AppState>>, role: ModelRole, path: Option<String>) -> CmdResult<()> {
    let p = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let p = resolve_model_path(&state.paths.root, s);
            if !p.is_file() {
                return Err(msg("That model file could not be found."));
            }
            Some(p)
        }
        None => None,
    };
    set_role_model(&state, role, p.as_deref())?;
    Ok(())
}

/// Text-level check: no `..` components.
fn has_parent_dir(p: &str) -> bool {
    Path::new(p).components().any(|c| matches!(c, std::path::Component::ParentDir))
}

/// The canonical path of `p` if it is a regular `.gguf` file directly inside the (canonical)
/// models folder. Symlinks and other file types are not accepted.
pub fn model_file_in_dir(models: &Path, p: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(p).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let is_gguf = p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
    let (c, m) = (std::fs::canonicalize(p).ok()?, std::fs::canonicalize(models).ok()?);
    (is_gguf && c.parent() == Some(m.as_path())).then_some(c)
}

/// Deletes model files inside officebuddy_data/models; files elsewhere are only unregistered.
/// Remove a file, retrying for a few seconds: on Windows a model file stays locked (mapped) until
/// the llama-server that used it has really exited, and killing it is asynchronous.
async fn remove_file_retrying(file: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && tries < 30 => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            r => return r,
        }
    }
}

#[tauri::command]
pub async fn delete_model(state: State<'_, Arc<AppState>>, path: String) -> CmdResult<()> {
    if has_parent_dir(&path) {
        return Err(msg("Invalid model path."));
    }
    let p = resolve_model_path(&state.paths.root, &path);
    for role in [ModelRole::Chat, ModelRole::Embed] {
        if configured(&state, role).is_some_and(|c| same_path(&c, &p)) {
            set_role_model(&state, role, None)?;
        }
    }
    if configured_mmproj(&state).is_some_and(|c| same_path(&c, &p)) {
        set_mmproj(&state, None)?;
    }
    if let Some(file) = model_file_in_dir(&state.paths.models(), &p) {
        remove_file_retrying(&file).await?;
    }
    let partial = download::partial_path(&p);
    if std::fs::symlink_metadata(&partial).is_ok_and(|m| m.file_type().is_file())
        && std::fs::canonicalize(&partial).ok().and_then(|c| c.parent().map(Path::to_path_buf))
            == std::fs::canonicalize(state.paths.models()).ok()
    {
        let _ = std::fs::remove_file(partial);
    }
    Ok(())
}

#[tauri::command]
pub async fn download_model(app: AppHandle, state: State<'_, Arc<AppState>>, catalog_id: String) -> CmdResult<String> {
    let entry = catalog::find(&catalog_id).ok_or_else(|| msg(format!("Unknown model: {catalog_id}")))?;
    let id = format!("model:{}", entry.id);
    let dest = state.paths.models().join(entry.file);
    let label = entry.name.to_string();
    let role = entry.role;

    if dest.is_file() {
        if configured(&state, role).is_none() {
            set_role_model(&state, role, Some(&dest))?;
        }
        let size = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        emit_progress(&app, final_progress(&id, &label, size, DlState::Done, None));
        return Ok(id);
    }
    let have = std::fs::metadata(download::partial_path(&dest)).map(|m| m.len()).unwrap_or(0);
    let need = entry.size_bytes.saturating_sub(have) + GIB;
    if let Some(free) = hardware::free_disk_bytes(&state.paths.models()) {
        if free < need {
            return Err(msg(format!(
                "Not enough free disk space: the download needs about {} GB, but only {} GB is free.",
                gb(need),
                gb(free)
            )));
        }
    }
    let Some(token) = state.llm.register_download(&id) else {
        return Ok(id); // already running
    };
    let spec = DownloadSpec {
        id: id.clone(),
        label: label.clone(),
        url: catalog::download_url(entry),
        dest,
        size: Some(entry.size_bytes),
        exact_size: entry.sha256.is_some(),
        sha256: entry.sha256.map(String::from),
    };
    let st: Arc<AppState> = state.inner().clone();
    let id2 = id.clone();
    tauri::async_runtime::spawn(async move {
        let app2 = app.clone();
        // "done" is emitted only after settings are updated.
        let report = move |p: DownloadProgress| {
            if p.state != DlState::Done {
                emit_progress(&app2, p);
            }
        };
        let res = download::download(&st.llm.net_client(), &spec, &token, &report).await;
        st.llm.finish_download(&id2);
        let ev = match res {
            Ok(path) => {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let mut err = None;
                if configured(&st, role).is_none() {
                    if let Err(e) = set_role_model(&st, role, Some(&path)) {
                        err = Some(e.to_string());
                    }
                }
                st.llm.emit_status();
                final_progress(&id2, &label, size, if err.is_some() { DlState::Error } else { DlState::Done }, err)
            }
            Err(DlError::Cancelled) => final_progress(&id2, &label, 0, DlState::Cancelled, None),
            Err(DlError::Failed(m)) => final_progress(&id2, &label, 0, DlState::Error, Some(m)),
        };
        emit_progress(&app, ev);
    });
    Ok(id)
}

/// Download the image projector of a catalog model ("Search images too"). Download id
/// `mmproj:<catalog id>`; when done it becomes the active projector unless one is configured.
#[tauri::command]
pub async fn download_mmproj(app: AppHandle, state: State<'_, Arc<AppState>>, catalog_id: String) -> CmdResult<String> {
    let entry = catalog::find(&catalog_id).ok_or_else(|| msg(format!("Unknown model: {catalog_id}")))?;
    let mm = entry.mmproj.as_ref().ok_or_else(|| msg("This search model cannot read pictures."))?;
    let id = format!("mmproj:{}", entry.id);
    let dest = state.paths.models().join(mm.file);
    let label = format!("{} – pictures", entry.name);
    let needs_setting = |st: &AppState| configured_mmproj(st).is_none_or(|p| !p.is_file());
    if dest.is_file() {
        if needs_setting(&state) {
            set_mmproj(&state, Some(&dest))?;
        }
        let size = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        emit_progress(&app, final_progress(&id, &label, size, DlState::Done, None));
        return Ok(id);
    }
    let have = std::fs::metadata(download::partial_path(&dest)).map(|m| m.len()).unwrap_or(0);
    let need = mm.size_bytes.saturating_sub(have) + GIB;
    if let Some(free) = hardware::free_disk_bytes(&state.paths.models()) {
        if free < need {
            return Err(msg(format!(
                "Not enough free disk space: the download needs about {} GB, but only {} GB is free.",
                gb(need),
                gb(free)
            )));
        }
    }
    let Some(token) = state.llm.register_download(&id) else {
        return Ok(id);
    };
    let spec = DownloadSpec {
        id: id.clone(),
        label: label.clone(),
        url: catalog::file_url(entry, mm.file),
        dest,
        size: Some(mm.size_bytes),
        exact_size: mm.sha256.is_some(),
        sha256: mm.sha256.map(String::from),
    };
    let st: Arc<AppState> = state.inner().clone();
    let id2 = id.clone();
    tauri::async_runtime::spawn(async move {
        let app2 = app.clone();
        let report = move |p: DownloadProgress| {
            if p.state != DlState::Done {
                emit_progress(&app2, p);
            }
        };
        let res = download::download(&st.llm.net_client(), &spec, &token, &report).await;
        st.llm.finish_download(&id2);
        let ev = match res {
            Ok(path) => {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let mut err = None;
                if needs_setting(&st) {
                    if let Err(e) = set_mmproj(&st, Some(&path)) {
                        err = Some(e.to_string());
                    }
                }
                st.llm.emit_status();
                final_progress(&id2, &label, size, if err.is_some() { DlState::Error } else { DlState::Done }, err)
            }
            Err(DlError::Cancelled) => final_progress(&id2, &label, 0, DlState::Cancelled, None),
            Err(DlError::Failed(m)) => final_progress(&id2, &label, 0, DlState::Error, Some(m)),
        };
        emit_progress(&app, ev);
    });
    Ok(id)
}

#[tauri::command]
pub fn cancel_download(state: State<'_, Arc<AppState>>, id: String) -> CmdResult<()> {
    state.llm.cancel_download(&id);
    Ok(())
}

#[tauri::command]
pub fn runtime_status(state: State<'_, Arc<AppState>>) -> RuntimeStatus {
    state.llm.status()
}

/// Downloads the pinned llama.cpp build chosen for this computer (graphics card + the user's
/// backend choice, see `hardware::choose_variant`). Returns the download id ("runtime").
#[tauri::command]
pub async fn install_runtime(app: AppHandle, state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    start_runtime_install(app, state.inner().clone()).await
}

/// Start downloading the engine build Automatic / the user's choice calls for (also used by the
/// fallback ladder, see `LlmManager::maybe_step_down`). Progress goes out as download events
/// with the id "runtime".
pub async fn start_runtime_install(app: AppHandle, state: Arc<AppState>) -> CmdResult<String> {
    let id = "runtime".to_string();
    let cfg = runtime::read_config(&state.paths);
    let backend = cfg.backend;
    let choice = tauri::async_runtime::spawn_blocking(move || runtime::wanted_variant(&cfg))
        .await
        .map_err(|e| msg(e.to_string()))?;
    let variant = choice.variant;
    log::info!("AI engine: installing {variant} ({:?}, preference {backend:?})", choice.reason);
    // archive(s) + unpacked files + 200 MB slack
    let need = runtime::asset(variant).map(|a| a.download_size() * 3).unwrap_or(GIB) + 200 * 1024 * 1024;
    if let Some(free) = hardware::free_disk_bytes(&state.paths.runtime()) {
        if free < need {
            return Err(msg(format!(
                "Not enough free disk space: needs about {} GB, {} GB free.",
                gb(need),
                gb(free)
            )));
        }
    }
    let Some(token) = state.llm.register_download(&id) else {
        return Ok(id);
    };
    let st: Arc<AppState> = state.clone();
    let id2 = id.clone();
    tauri::async_runtime::spawn(async move {
        let label = "AI engine (llama.cpp)";
        let app2 = app.clone();
        let report = move |p: DownloadProgress| {
            if p.state != DlState::Done {
                emit_progress(&app2, p);
            }
        };
        // Servers keep running during the download; they are stopped (and kept from restarting)
        // only while the engine folders are replaced: a running one would lock them on Windows.
        let res =
            runtime::install(&st.paths, &st.llm.net_client(), variant, &id2, &token, &report, || st.llm.pause_servers())
                .await;
        st.llm.finish_download(&id2);
        let ev = match res {
            Ok(_) => final_progress(&id2, label, 0, DlState::Done, None),
            Err(DlError::Cancelled) => final_progress(&id2, label, 0, DlState::Cancelled, None),
            Err(DlError::Failed(m)) => final_progress(&id2, label, 0, DlState::Error, Some(m)),
        };
        st.llm.stop_all();
        st.llm.emit_status();
        emit_progress(&app, ev);
    });
    Ok(id)
}

/// Save the AI engine choice ("auto" | "cpu" | "vulkan" | "cuda"). Also clears a CPU fallback,
/// so calling it with the current value means "try the graphics card again". Does not download:
/// when `wantedVariant` differs from the installed variant the UI offers `install_runtime`.
#[tauri::command]
pub async fn set_runtime_backend(state: State<'_, Arc<AppState>>, backend: String) -> CmdResult<RuntimeStatus> {
    let b = hardware::Backend::parse(&backend).ok_or_else(|| msg(format!("Unknown AI engine choice: {backend}")))?;
    runtime::set_backend(&state.paths, b)?;
    log::info!("AI engine choice set to {b:?}");
    // GPU detection may still be running; don't block the UI thread on it.
    let _ = tauri::async_runtime::spawn_blocking(hardware::gpus).await;
    state.llm.stop_all();
    state.llm.emit_status();
    Ok(state.llm.status())
}

/// Use a llama-server binary already on disk (stored in runtime/runtime.json).
#[tauri::command]
pub async fn set_runtime_from_disk(state: State<'_, Arc<AppState>>, path: String) -> CmdResult<RuntimeStatus> {
    let bin = PathBuf::from(&path);
    if !bin.is_file() {
        return Err(msg("That file could not be found."));
    }
    let name = bin.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !name.starts_with("llama-server") {
        return Err(msg("Please choose the llama-server program (llama-server or llama-server.exe)."));
    }
    runtime::import_custom_runtime(&state.paths, bin, || state.llm.pause_servers()).await?;
    state.llm.emit_status();
    Ok(state.llm.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importing_different_models_with_the_same_name_preserves_both() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        let src = dir.path().join("project.gguf");
        std::fs::write(&src, b"GGUF-1").unwrap();
        let first = copy_imported_model(&src, &models).unwrap();
        std::fs::write(&src, b"GGUF-2").unwrap();
        let second = copy_imported_model(&src, &models).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first).unwrap(), b"GGUF-1");
        assert_eq!(std::fs::read(&second).unwrap(), b"GGUF-2");
        assert_eq!(copy_imported_model(&src, &models).unwrap(), second);
    }

    #[test]
    fn model_deletion_scope() {
        let base = std::env::temp_dir().join(format!("ob-models-{}", uuid::Uuid::new_v4()));
        let models = base.join("models");
        std::fs::create_dir_all(models.join("sub")).unwrap();
        std::fs::write(models.join("a.gguf"), "GGUF").unwrap();
        std::fs::write(models.join("notes.txt"), "x").unwrap();
        std::fs::write(models.join("sub/b.gguf"), "GGUF").unwrap();
        std::fs::write(base.join("outside.gguf"), "GGUF").unwrap();
        assert!(model_file_in_dir(&models, &models.join("a.gguf")).is_some());
        assert!(model_file_in_dir(&models, &models.join("notes.txt")).is_none());
        assert!(model_file_in_dir(&models, &models.join("sub/b.gguf")).is_none());
        assert!(model_file_in_dir(&models, &models.join("../outside.gguf")).is_none());
        assert!(model_file_in_dir(&models, &models.join("sub")).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("outside.gguf"), models.join("link.gguf")).unwrap();
            assert!(model_file_in_dir(&models, &models.join("link.gguf")).is_none(), "symlink to outside");
        }
        assert!(has_parent_dir("models/../../etc/x.gguf") && !has_parent_dir("models/a.gguf"));
        std::fs::remove_dir_all(base).unwrap();
    }
}

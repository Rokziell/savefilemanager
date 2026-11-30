mod backup;
mod config;
mod manifest;
mod scan;
mod sync;

use config::Config;
use manifest::Manifest;
use scan::DetectedGame;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{Manager, State};

struct AppState {
    config_path: PathBuf,
    manifest_path: PathBuf,
    config: Mutex<Config>,
    manifest: Mutex<Option<Arc<Manifest>>>,
    games: Mutex<BTreeMap<String, DetectedGame>>,
}

type CmdResult<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

impl AppState {
    fn backup_root(&self) -> PathBuf {
        PathBuf::from(&self.config.lock().unwrap().backup_root)
    }

    fn manifest(&self) -> anyhow::Result<Arc<Manifest>> {
        if let Some(m) = self.manifest.lock().unwrap().as_ref() {
            return Ok(m.clone());
        }
        if !self.manifest_path.exists() {
            manifest::download(&self.manifest_path)?;
        }
        let m = Arc::new(manifest::load(&self.manifest_path)?);
        *self.manifest.lock().unwrap() = Some(m.clone());
        Ok(m)
    }

    /// (files to back up, save locations they were found in)
    fn game_files(&self, name: &str) -> anyhow::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let games = self.games.lock().unwrap();
        let g = games
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("{name} has no save files detected on this PC. Try scanning again."))?;
        Ok((g.files.iter().cloned().collect(), g.save_paths.iter().cloned().collect()))
    }

    fn save_roots(&self, name: &str) -> Vec<PathBuf> {
        self.game_files(name).map(|(_, roots)| roots).unwrap_or_default()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GameInfo {
    name: String,
    /// "manifest" | "custom" | "backup-only" (has backups, saves not found on this PC)
    source: String,
    steam_id: Option<u64>,
    save_paths: Vec<String>,
    file_count: usize,
    total_size: u64,
    last_modified: Option<String>,
    backup_count: usize,
    last_backup: Option<String>,
}

fn game_list(state: &AppState) -> Vec<GameInfo> {
    let summaries = backup::summarize_all(&state.backup_root());
    let games = state.games.lock().unwrap();
    let mut out: Vec<GameInfo> = games
        .values()
        .map(|g| {
            let (size, modified) = g.stats();
            let s = summaries.get(&g.name);
            GameInfo {
                name: g.name.clone(),
                source: g.source.into(),
                steam_id: g.steam_id,
                // Hide paths that sit inside another listed path.
                save_paths: g
                    .save_paths
                    .iter()
                    .filter(|p| !g.save_paths.iter().any(|q| q != *p && p.starts_with(q)))
                    .map(|p| p.display().to_string())
                    .collect(),
                file_count: g.files.len(),
                total_size: size,
                last_modified: modified
                    .map(|m| chrono::DateTime::<chrono::Local>::from(m).to_rfc3339()),
                backup_count: s.map_or(0, |s| s.count),
                last_backup: s.and_then(|s| s.latest.clone()),
            }
        })
        .collect();
    for (name, s) in &summaries {
        if !games.contains_key(name) {
            out.push(GameInfo {
                name: name.clone(),
                source: "backup-only".into(),
                steam_id: None,
                save_paths: vec![],
                file_count: 0,
                total_size: 0,
                last_modified: None,
                backup_count: s.count,
                last_backup: s.latest.clone(),
            });
        }
    }
    out.sort_by_key(|g| g.name.to_lowercase());
    out
}

#[tauri::command]
fn get_config(state: State<AppState>) -> Config {
    state.config.lock().unwrap().clone()
}

#[tauri::command]
fn set_config(state: State<AppState>, config: Config) -> CmdResult<()> {
    config.save(&state.config_path).map_err(err)?;
    *state.config.lock().unwrap() = config;
    Ok(())
}

#[tauri::command(async)]
fn scan_games(state: State<AppState>) -> CmdResult<Vec<GameInfo>> {
    let manifest = state.manifest().map_err(err)?;
    let config = state.config.lock().unwrap().clone();
    let found = scan::scan(&manifest, &config);
    *state.games.lock().unwrap() = found;
    Ok(game_list(&state))
}

/// Game list using the last scan (no rescanning), e.g. after a backup.
#[tauri::command(async)]
fn list_games(state: State<AppState>) -> Vec<GameInfo> {
    game_list(&state)
}

#[tauri::command(async)]
fn update_manifest(state: State<AppState>) -> CmdResult<usize> {
    manifest::download(&state.manifest_path).map_err(err)?;
    let m = Arc::new(manifest::load(&state.manifest_path).map_err(err)?);
    let n = m.len();
    *state.manifest.lock().unwrap() = Some(m);
    Ok(n)
}

#[tauri::command(async)]
fn backup_game(state: State<AppState>, name: String) -> CmdResult<backup::BackupMeta> {
    let (files, roots) = state.game_files(&name).map_err(err)?;
    backup::create(&state.backup_root(), &name, &files, &roots, "manual").map_err(err)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupAllResult {
    backed_up: usize,
    /// Games whose saves haven't changed since their newest backup.
    unchanged: usize,
    failed: Vec<String>,
}

#[tauri::command(async)]
fn backup_all(state: State<AppState>) -> BackupAllResult {
    let root = state.backup_root();
    let games: Vec<(String, Vec<PathBuf>, Vec<PathBuf>)> = state
        .games
        .lock()
        .unwrap()
        .values()
        .map(|g| {
            (
                g.name.clone(),
                g.files.iter().cloned().collect(),
                g.save_paths.iter().cloned().collect(),
            )
        })
        .collect();
    let mut result = BackupAllResult { backed_up: 0, unchanged: 0, failed: vec![] };
    for (name, files, roots) in games {
        if backup::unchanged_since_latest(&root, &name, &files) {
            result.unchanged += 1;
            continue;
        }
        match backup::create(&root, &name, &files, &roots, "manual") {
            Ok(_) => result.backed_up += 1,
            Err(e) => result.failed.push(format!("{name}: {e:#}")),
        }
    }
    result
}

/// Backups of a game, newest first, without the per-file list.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupInfo {
    id: String,
    created: String,
    reason: String,
    total_size: u64,
    file_count: usize,
}

#[tauri::command(async)]
fn list_backups(state: State<AppState>, name: String) -> Vec<BackupInfo> {
    backup::list(&state.backup_root(), &name)
        .into_iter()
        .map(|m| BackupInfo {
            id: m.id,
            created: m.created,
            reason: m.reason,
            total_size: m.total_size,
            file_count: m.files.len(),
        })
        .collect()
}

#[tauri::command(async)]
fn restore_backup(state: State<AppState>, name: String, id: String) -> CmdResult<backup::RestoreResult> {
    let roots = state.save_roots(&name);
    backup::restore(&state.backup_root(), &name, &id, &roots).map_err(err)
}

#[tauri::command]
fn default_excludes() -> Vec<String> {
    config::default_excludes()
}

#[tauri::command(async)]
fn sync_status(state: State<AppState>) -> sync::SyncStatus {
    sync::status(&state.backup_root())
}

#[tauri::command(async)]
fn sync_now(state: State<AppState>) -> CmdResult<String> {
    sync::sync(&state.backup_root()).map_err(err)
}

/// Opens a folder (or the folder containing a file) in Explorer.
#[tauri::command]
fn open_folder(path: String) -> CmdResult<()> {
    let p = Path::new(&path);
    let mut cmd = std::process::Command::new("explorer");
    if p.is_file() {
        cmd.arg(format!("/select,{}", p.display()));
    } else {
        cmd.arg(p);
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let config_dir = app.path().app_config_dir()?;
            let cache_dir = app.path().app_cache_dir()?;
            let config_path = config_dir.join("config.json");
            let config = Config::load(&config_path);
            if !config_path.exists() {
                config.save(&config_path)?;
            }
            app.manage(AppState {
                config_path,
                manifest_path: cache_dir.join("manifest.yaml"),
                config: Mutex::new(config),
                manifest: Mutex::new(None),
                games: Mutex::new(BTreeMap::new()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            set_config,
            scan_games,
            list_games,
            update_manifest,
            backup_game,
            backup_all,
            list_backups,
            restore_backup,
            default_excludes,
            sync_status,
            sync_now,
            open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

mod backup;
mod cleanup;
mod config;
mod github;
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

    /// Looks for save files again. Games create new save files (e.g. a new
    /// save slot) while the app is open, so this runs before every backup.
    fn rescan(&self) -> anyhow::Result<()> {
        let manifest = self.manifest()?;
        let config = self.config.lock().unwrap().clone();
        let found = scan::scan(&manifest, &config);
        *self.games.lock().unwrap() = found;
        Ok(())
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
    /// Launchers whose cloud also syncs this game's saves (e.g. "steam", "gog").
    cloud: Vec<String>,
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
                cloud: g.cloud.clone(),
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
    let manifest = state.manifest.lock().unwrap().clone();
    for (name, s) in &summaries {
        if !games.contains_key(name) {
            out.push(GameInfo {
                name: name.clone(),
                source: "backup-only".into(),
                steam_id: None,
                cloud: manifest
                    .as_ref()
                    .and_then(|m| m.get(name))
                    .map(|e| e.cloud_launchers())
                    .unwrap_or_default(),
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
fn set_config(state: State<AppState>, mut config: Config) -> CmdResult<()> {
    let mut current = state.config.lock().unwrap();
    // The GitHub link is only changed by the GitHub commands, never by a
    // (possibly stale) copy of the settings coming from the UI.
    config.github = current.github.clone();
    config.github_prompt_dismissed = current.github_prompt_dismissed;
    // Cleanup settings are saved by `cleanup_save`, after the user confirms.
    config.cleanup = current.cleanup.clone();
    config.save(&state.config_path).map_err(err)?;
    *current = config;
    Ok(())
}

impl AppState {
    fn update_config(&self, f: impl FnOnce(&mut Config)) -> anyhow::Result<Config> {
        let mut cfg = self.config.lock().unwrap();
        f(&mut cfg);
        cfg.save(&self.config_path)?;
        Ok(cfg.clone())
    }
}

#[tauri::command(async)]
fn scan_games(state: State<AppState>) -> CmdResult<Vec<GameInfo>> {
    state.rescan().map_err(err)?;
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupGameResult {
    file_count: usize,
    total_size: u64,
    /// Old backups removed afterwards by the cleanup rule.
    cleaned_up: usize,
    freed: u64,
    /// Old backups the rule would remove, held back because some of them
    /// aren't on GitHub yet; the app asks the user what to do.
    cleanup_waiting: Vec<cleanup::CleanupItem>,
}

struct AutoCleanup {
    done: cleanup::CleanupResult,
    waiting: Vec<cleanup::CleanupItem>,
}

impl AppState {
    /// Applies the user's cleanup rule to one game, after a new backup. If any
    /// backup it would remove isn't on GitHub yet, nothing is removed and the
    /// planned removals are returned for the user to decide.
    fn auto_cleanup(&self, game: &str) -> AutoCleanup {
        let cfg = self.config.lock().unwrap().cleanup.clone();
        let mut out = AutoCleanup { done: Default::default(), waiting: vec![] };
        if cfg.rule_for(game).is_none() {
            return out;
        }
        let root = self.backup_root();
        let planned: Vec<_> = cleanup::plan(&root, &cfg, chrono::Local::now())
            .into_iter()
            .filter(|i| i.game == game)
            .collect();
        if planned.iter().any(|i| i.on_github == Some(false)) {
            out.waiting = planned;
        } else if !planned.is_empty() {
            out.done = cleanup::apply(&root, &cfg, Some(&planned), Some(game), false);
        }
        out
    }
}

#[tauri::command(async)]
fn backup_game(state: State<AppState>, name: String) -> CmdResult<BackupGameResult> {
    state.rescan().map_err(err)?;
    let (files, roots) = state.game_files(&name).map_err(err)?;
    let meta = backup::create(&state.backup_root(), &name, &files, &roots, "manual").map_err(err)?;
    let c = state.auto_cleanup(&name);
    Ok(BackupGameResult {
        file_count: meta.files.len(),
        total_size: meta.total_size,
        cleaned_up: c.done.removed,
        freed: c.done.freed,
        cleanup_waiting: c.waiting,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupAllResult {
    backed_up: usize,
    /// Games whose saves haven't changed since their newest backup.
    unchanged: usize,
    failed: Vec<String>,
    /// Old backups removed afterwards by the cleanup rule.
    cleaned_up: usize,
    freed: u64,
    /// Held back because some aren't on GitHub yet (see BackupGameResult).
    cleanup_waiting: Vec<cleanup::CleanupItem>,
}

#[tauri::command(async)]
fn backup_all(state: State<AppState>) -> BackupAllResult {
    let rescan_failed = state.rescan().err();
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
    let mut result = BackupAllResult { backed_up: 0, unchanged: 0, failed: vec![], cleaned_up: 0, freed: 0, cleanup_waiting: vec![] };
    if let Some(e) = rescan_failed {
        result.failed.push(format!("Looking for new save files failed, so only files found earlier were backed up: {e:#}"));
    }
    for (name, files, roots) in games {
        if backup::unchanged_since_latest(&root, &name, &files) {
            result.unchanged += 1;
            continue;
        }
        match backup::create(&root, &name, &files, &roots, "manual") {
            Ok(_) => {
                result.backed_up += 1;
                let c = state.auto_cleanup(&name);
                result.cleaned_up += c.done.removed;
                result.freed += c.done.freed;
                result.failed.extend(c.done.failed.into_iter().map(|f| format!("Cleanup of {f}")));
                result.cleanup_waiting.extend(c.waiting);
            }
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
fn restore_backup(
    state: State<AppState>,
    name: String,
    id: String,
    files: Option<Vec<String>>,
) -> CmdResult<backup::RestoreResult> {
    let roots = state.save_roots(&name);
    backup::restore(&state.backup_root(), &name, &id, &roots, files.as_deref()).map_err(err)
}

#[tauri::command(async)]
fn backup_contents(state: State<AppState>, name: String, id: String) -> CmdResult<Vec<backup::ContentEntry>> {
    backup::contents(&state.backup_root(), &name, &id).map_err(err)
}

#[tauri::command(async)]
fn restore_history(state: State<AppState>, name: String) -> Vec<backup::RestoreRecord> {
    backup::restore_history(&state.backup_root(), &name)
}

/// What the given cleanup settings would remove right now (nothing is removed).
#[tauri::command(async)]
fn cleanup_preview(state: State<AppState>, cleanup: config::CleanupConfig) -> Vec<cleanup::CleanupItem> {
    cleanup::plan(&state.backup_root(), &cleanup, chrono::Local::now())
}

/// Saves the cleanup settings, then removes the backups the user confirmed in
/// the preview (only those that the new settings still say to remove).
/// `require_on_github`: keep any that still aren't on GitHub (used after
/// "Sync, then remove", in case the sync didn't upload them).
#[tauri::command(async)]
fn cleanup_save(
    state: State<AppState>,
    cleanup: config::CleanupConfig,
    confirmed: Vec<cleanup::CleanupItem>,
    require_on_github: bool,
) -> CmdResult<cleanup::CleanupResult> {
    let saved = state.update_config(|c| c.cleanup = cleanup).map_err(err)?;
    if confirmed.is_empty() {
        return Ok(cleanup::CleanupResult::default());
    }
    Ok(cleanup::apply(&state.backup_root(), &saved.cleanup, Some(&confirmed), None, require_on_github))
}

/// Removes confirmed backups using the saved settings: the automatic cleanup
/// that was held back because some backups weren't on GitHub.
#[tauri::command(async)]
fn cleanup_run(
    state: State<AppState>,
    confirmed: Vec<cleanup::CleanupItem>,
    require_on_github: bool,
) -> cleanup::CleanupResult {
    let cfg = state.config.lock().unwrap().cleanup.clone();
    cleanup::apply(&state.backup_root(), &cfg, Some(&confirmed), None, require_on_github)
}

#[tauri::command]
fn default_excludes() -> Vec<String> {
    config::default_excludes()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncInfo {
    #[serde(flatten)]
    status: sync::SyncStatus,
    /// A GitHub sign-in is saved on this PC.
    connected: bool,
    github: Option<config::GitHubLink>,
    prompt_dismissed: bool,
}

#[tauri::command(async)]
fn sync_status(state: State<AppState>) -> SyncInfo {
    let cfg = state.config.lock().unwrap().clone();
    SyncInfo {
        status: sync::status(Path::new(&cfg.backup_root)),
        connected: github::is_connected(),
        github: cfg.github,
        prompt_dismissed: cfg.github_prompt_dismissed,
    }
}

#[tauri::command(async)]
fn sync_now(state: State<AppState>) -> CmdResult<String> {
    let cfg = state.config.lock().unwrap().clone();
    let auth = match github::saved_token() {
        Some(t) => sync::Auth::Token(t),
        None => sync::Auth::System,
    };
    let signature = cfg.github.as_ref().and_then(|g| {
        let acct = github::Account { login: g.login.clone(), id: g.user_id };
        git2::Signature::now(&acct.login, &acct.noreply_email()).ok()
    });
    sync::sync(Path::new(&cfg.backup_root), &auth, signature).map_err(err)
}

#[tauri::command(async)]
fn github_login_start() -> CmdResult<github::DeviceCode> {
    github::start_login().map_err(err)
}

#[tauri::command(async)]
fn github_login_finish(state: State<AppState>, code: github::DeviceCode) -> CmdResult<github::Account> {
    let acct = github::finish_login(code).map_err(err)?;
    let a = acct.clone();
    state
        .update_config(move |c| {
            let same_user = c.github.as_ref().is_some_and(|g| g.user_id == a.id);
            if !same_user {
                c.github = Some(config::GitHubLink { login: a.login, user_id: a.id, repo: None, repo_url: None });
            }
        })
        .map_err(err)?;
    Ok(acct)
}

/// State of the GitHub sign-in on this PC:
/// "ok", "expired" (GitHub rejects it, or it went missing while a repo is
/// linked), "none" (never connected), or "offline" (couldn't check).
#[tauri::command(async)]
fn github_check(state: State<AppState>) -> String {
    let linked = state.config.lock().unwrap().github.is_some();
    match github::saved_token() {
        None if linked => "expired",
        None => "none",
        Some(t) => match github::token_works(&t) {
            Ok(true) => "ok",
            Ok(false) => "expired",
            Err(_) => "offline",
        },
    }
    .into()
}

#[tauri::command]
fn github_login_cancel() {
    github::CANCEL_LOGIN.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetupResult {
    repo: github::RepoInfo,
    downloaded_backups: usize,
}

/// Finds or creates the user's private game-saves repo and links the backup folder to it.
#[tauri::command(async)]
fn github_setup_repo(state: State<AppState>) -> CmdResult<SetupResult> {
    let token = github::saved_token().ok_or("Connect GitHub first.")?;
    let link = state.config.lock().unwrap().github.clone().ok_or("Connect GitHub first.")?;
    let repo = github::find_or_create_repo(&token, &link.login).map_err(err)?;

    let root = state.backup_root();
    let auth = sync::Auth::Token(token);
    // A repo created a moment ago can take a few seconds to become fetchable.
    let mut attempt = 0;
    let linked = loop {
        match sync::link(&root, &repo.clone_url, &repo.default_branch, &auth) {
            Ok(r) => break r,
            Err(_) if repo.created && attempt < 4 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(e) => return Err(err(e)),
        }
    };

    let (name, url) = (repo.full_name.clone(), repo.html_url.clone());
    state
        .update_config(move |c| {
            if let Some(g) = c.github.as_mut() {
                g.repo = Some(name);
                g.repo_url = Some(url);
            }
        })
        .map_err(err)?;
    Ok(SetupResult { repo, downloaded_backups: linked.downloaded_backups })
}

/// Forgets the GitHub sign-in on this PC. The repo and all backups stay.
#[tauri::command(async)]
fn github_disconnect(state: State<AppState>) -> CmdResult<()> {
    github::forget_token().map_err(err)?;
    state.update_config(|c| c.github = None).map_err(err)?;
    Ok(())
}

#[tauri::command]
fn github_prompt_dismiss(state: State<AppState>) -> CmdResult<()> {
    state.update_config(|c| c.github_prompt_dismissed = true).map(|_| ()).map_err(err)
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
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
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
            backup_contents,
            restore_history,
            default_excludes,
            cleanup_preview,
            cleanup_save,
            cleanup_run,
            sync_status,
            sync_now,
            github_login_start,
            github_login_finish,
            github_login_cancel,
            github_check,
            github_setup_repo,
            github_disconnect,
            github_prompt_dismiss,
            open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

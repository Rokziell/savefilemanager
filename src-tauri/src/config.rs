use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A game the user added by hand, with the folders/files that hold its saves.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CustomGame {
    pub name: String,
    pub paths: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// Where backups are written. Also the git repo that gets pushed to GitHub.
    pub backup_root: String,
    /// Extra folders that contain installed games (one game per subfolder),
    /// e.g. `D:\Games` or `C:\XboxGames`. Used to resolve `<base>` paths.
    pub extra_game_roots: Vec<String>,
    pub custom_games: Vec<CustomGame>,
    /// Glob patterns (matched case-insensitively against full paths, with `/`
    /// separators) for files that are never backed up: logs, caches, dumps.
    pub exclude_patterns: Vec<String>,
    /// Connected GitHub account (the token itself lives in Windows Credential Manager).
    pub github: Option<GitHubLink>,
    /// The user chose "Not now" on the connect-GitHub prompt.
    pub github_prompt_dismissed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GitHubLink {
    pub login: String,
    pub user_id: u64,
    /// e.g. "octocat/game-saves", once the repo is set up.
    pub repo: Option<String>,
    pub repo_url: Option<String>,
}

pub fn default_excludes() -> Vec<String> {
    [
        "**/*.log",
        "**/*.dmp",
        "**/*.tmp",
        "**/output_log*.txt",
        "**/logs/**",
        "**/log/**",
        "**/Crashes/**",
        "**/CrashReports/**",
        "**/CrashDumps/**",
        "**/*ShaderCache*",
        "**/*ShaderCache*/**",
        "**/shader_cache/**",
        "**/GPUCache/**",
        "**/Code Cache/**",
        "**/Analytics/**",
    ]
    .map(String::from)
    .to_vec()
}

impl Default for Config {
    fn default() -> Self {
        let docs = dirs::document_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Documents"));
        Self {
            backup_root: docs.join("GameSaveBackups").to_string_lossy().into_owned(),
            extra_game_roots: vec![],
            custom_games: vec![],
            exclude_patterns: default_excludes(),
            github: None,
            github_prompt_dismissed: false,
        }
    }
}

impl Config {
    /// Loads the config. If the file exists but can't be parsed, it is renamed
    /// (never deleted) to `config.json.broken-<timestamp>` and defaults are used.
    pub fn load(path: &Path) -> Config {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Config::default();
        };
        match serde_json::from_str(&text) {
            Ok(cfg) => cfg,
            Err(_) => {
                let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let mut broken = PathBuf::from(path);
                broken.set_extension(format!("json.broken-{ts}"));
                let _ = std::fs::rename(path, broken);
                Config::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

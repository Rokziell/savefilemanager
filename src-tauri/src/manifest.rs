//! Reads the Ludusavi manifest: a community-maintained list of where PC games
//! keep their save files. https://github.com/mtkennerly/ludusavi-manifest

use anyhow::Context;
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::BTreeMap;
use std::path::Path;

pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct When {
    pub os: Option<String>,
    pub store: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct FileEntry {
    pub tags: Vec<String>,
    pub when: Vec<When>,
}

impl FileEntry {
    /// True if this path applies to Windows (no OS constraint, or os: windows).
    pub fn applies_to_windows(&self) -> bool {
        self.when.is_empty()
            || self
                .when
                .iter()
                .any(|w| w.os.as_deref().is_none_or(|os| os == "windows"))
    }
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct SteamInfo {
    pub id: Option<u64>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct GameEntry {
    pub files: BTreeMap<String, Option<FileEntry>>,
    #[serde(rename = "installDir")]
    pub install_dir: BTreeMap<String, IgnoredAny>,
    pub steam: Option<SteamInfo>,
    /// Launchers that sync this game's saves to their own cloud,
    /// e.g. `cloud: { steam: true, gog: true }`.
    pub cloud: BTreeMap<String, serde_yaml::Value>,
}

impl GameEntry {
    /// Names of the launchers whose cloud syncs this game's saves.
    pub fn cloud_launchers(&self) -> Vec<String> {
        self.cloud
            .iter()
            .filter(|(_, v)| v.as_bool() == Some(true))
            .map(|(k, _)| k.clone())
            .collect()
    }
}

pub type Manifest = BTreeMap<String, GameEntry>;

pub fn load(path: &Path) -> anyhow::Result<Manifest> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("opening manifest {}", path.display()))?;
    let reader = std::io::BufReader::new(file);
    serde_yaml::from_reader(reader).context("parsing Ludusavi manifest")
}

/// Downloads the manifest to `path` (via a temp file, so a failed download
/// never leaves a half-written manifest behind).
pub fn download(path: &Path) -> anyhow::Result<()> {
    // reqwest's blocking client runs its own tokio runtime, which panics if it is
    // created or dropped on one of Tauri's async worker threads. Use a plain thread.
    let path = path.to_path_buf();
    std::thread::spawn(move || download_on_this_thread(&path))
        .join()
        .map_err(|_| anyhow::anyhow!("manifest download thread crashed"))?
}

fn download_on_this_thread(path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let client = reqwest::blocking::Client::builder()
        .user_agent("SaveFileManager")
        .timeout(std::time::Duration::from_secs(300))
        .build()?;
    let bytes = client
        .get(MANIFEST_URL)
        .send()
        .context("downloading Ludusavi manifest")?
        .error_for_status()?
        .bytes()?;
    let tmp = path.with_extension("yaml.download");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Run with: SFM_MANIFEST=<path to manifest.yaml> cargo test -- --ignored
    #[test]
    #[ignore]
    fn parses_real_manifest() {
        let path = std::env::var("SFM_MANIFEST").expect("set SFM_MANIFEST");
        let m = super::load(std::path::Path::new(&path)).unwrap();
        assert!(m.len() > 1000);
        assert!(m.contains_key("Axiom Verge"));
        assert_eq!(m["Baldur's Gate 3"].cloud_launchers(), vec!["gog", "steam"]);
    }
}

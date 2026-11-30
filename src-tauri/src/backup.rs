//! Backups live at `<backup_root>/<game>/<timestamp>/`, containing `backup.json`
//! (each file's original path and where it is stored) and a `files/` tree with
//! one short-named folder per save location (see `assign_storage`).
//! Older backups stored full mirrored paths (`files/C/Users/...`); restore reads
//! the `stored` path from backup.json, so both layouts restore the same way.
//!
//! Backups are only ever added, never deleted, and restore only writes the files
//! contained in the backup. The one exception: a backup that fails partway
//! removes its own half-written folder.

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const META_FILE: &str = "backup.json";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub original: String,
    /// Relative to the backup folder, with `/` separators.
    pub stored: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupMeta {
    pub game: String,
    pub id: String,
    /// RFC 3339 timestamp.
    pub created: String,
    /// "manual" | "pre-restore"
    pub reason: String,
    pub total_size: u64,
    pub files: Vec<BackupFile>,
}

/// Folder name for a game: Windows-forbidden characters replaced with `_`.
pub fn safe_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    if s.is_empty() { "_".into() } else { s }
}

/// Decides where each file goes inside a backup, keeping paths short:
/// files are stored relative to the save folder they belong to, under a short
/// label taken from that folder's name, e.g.
/// `C:\Users\me\AppData\LocalLow\Studio\Game\Slot1.sav` -> `files/Game/Slot1.sav`.
/// `save_roots` are the save locations the scanner matched (folders or files);
/// a file outside all of them is grouped under its own parent folder.
/// The original location of every file is recorded in backup.json for restore.
pub(crate) fn assign_storage(files: &[PathBuf], save_roots: &[PathBuf]) -> Vec<(PathBuf, String)> {
    // Folders only (a file root stands for its parent), outermost first.
    let mut roots: Vec<PathBuf> = save_roots
        .iter()
        .filter_map(|r| if r.is_file() { r.parent().map(Path::to_path_buf) } else { Some(r.clone()) })
        .collect();
    roots.sort();
    roots.dedup();
    let snapshot = roots.clone();
    roots.retain(|r| !snapshot.iter().any(|o| o != r && r.starts_with(o)));

    let mut labels: Vec<(PathBuf, String)> = Vec::new();
    let mut label_for = |root: &Path| -> String {
        if let Some((_, l)) = labels.iter().find(|(r, _)| r == root) {
            return l.clone();
        }
        let base = root
            .file_name()
            .map(|n| safe_name(&n.to_string_lossy()))
            .unwrap_or_else(|| "root".into());
        let mut label = base.clone();
        let mut n = 2;
        while labels.iter().any(|(_, l)| l.eq_ignore_ascii_case(&label)) {
            label = format!("{base} ({n})");
            n += 1;
        }
        labels.push((root.to_path_buf(), label.clone()));
        label
    };

    files
        .iter()
        .map(|f| {
            let root = roots
                .iter()
                .find(|r| f.starts_with(r) && f != *r)
                .cloned()
                .or_else(|| f.parent().map(Path::to_path_buf))
                .unwrap_or_default();
            let rel = f.strip_prefix(&root).unwrap_or(f.as_path());
            let rel = rel.to_string_lossy().replace('\\', "/");
            (f.clone(), format!("files/{}/{}", label_for(&root), rel))
        })
        .collect()
}

/// Copies a file, returning its size. Windows' normal copy tries to keep EFS
/// encryption (used by some Microsoft Store game saves, e.g. Minecraft Bedrock)
/// and fails with os error 6000 when the target can't be encrypted; in that
/// case fall back to a plain read+write and keep the original timestamp.
fn copy_file(src: &Path, dest: &Path) -> std::io::Result<u64> {
    match std::fs::copy(src, dest) {
        Ok(n) => Ok(n),
        Err(first) => {
            let fallback = (|| {
                let mut input = std::fs::File::open(src)?;
                let modified = input.metadata()?.modified()?;
                let mut output = std::fs::File::create(dest)?;
                let n = std::io::copy(&mut input, &mut output)?;
                output.set_modified(modified)?;
                Ok::<u64, std::io::Error>(n)
            })();
            fallback.map_err(|_| first)
        }
    }
}

fn game_dir(root: &Path, game: &str) -> PathBuf {
    root.join(safe_name(game))
}

/// Copies `files` into a new timestamped backup of `game`.
pub fn create(
    root: &Path,
    game: &str,
    files: &[PathBuf],
    save_roots: &[PathBuf],
    reason: &str,
) -> anyhow::Result<BackupMeta> {
    if files.is_empty() {
        bail!("No save files found for {game}");
    }
    let now = chrono::Local::now();
    let dir = game_dir(root, game);
    let base_id = now.format("%Y-%m-%d_%H-%M-%S").to_string();
    let mut id = base_id.clone();
    let mut n = 2;
    while dir.join(&id).exists() {
        id = format!("{base_id}-{n}");
        n += 1;
    }
    let target = dir.join(&id);
    std::fs::create_dir_all(&target).with_context(|| format!("creating {}", target.display()))?;

    let copied = (|| {
        let mut entries = Vec::with_capacity(files.len());
        let mut total = 0;
        for (f, stored) in assign_storage(files, save_roots) {
            let dest = target.join(&stored);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let size = copy_file(&f, &dest).with_context(|| format!("copying {}", f.display()))?;
            total += size;
            entries.push(BackupFile { original: f.to_string_lossy().into_owned(), stored, size });
        }
        Ok::<_, anyhow::Error>((entries, total))
    })();
    let (entries, total) = match copied {
        Ok(v) => v,
        Err(e) => {
            // Remove only the folder this call just created: it holds nothing
            // but partial copies, and would otherwise linger as a broken backup.
            let _ = std::fs::remove_dir_all(&target);
            return Err(e);
        }
    };

    let meta = BackupMeta {
        game: game.to_string(),
        id,
        created: now.to_rfc3339(),
        reason: reason.to_string(),
        total_size: total,
        files: entries,
    };
    // Written last: a folder without backup.json is an incomplete backup.
    std::fs::write(target.join(META_FILE), serde_json::to_string_pretty(&meta)?)?;
    Ok(meta)
}

fn read_meta(dir: &Path) -> Option<BackupMeta> {
    let text = std::fs::read_to_string(dir.join(META_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Backups of one game, newest first.
pub fn list(root: &Path, game: &str) -> Vec<BackupMeta> {
    list_dir(&game_dir(root, game))
}

fn list_dir(dir: &Path) -> Vec<BackupMeta> {
    let mut out: Vec<BackupMeta> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read_meta(&e.path()))
        .collect();
    out.sort_by(|a, b| b.created.cmp(&a.created));
    out
}

/// True if the newest backup of `game` already holds exactly these files, with
/// the same sizes and none modified since that backup was made.
pub fn unchanged_since_latest(root: &Path, game: &str, files: &[PathBuf]) -> bool {
    let Some(latest) = list(root, game).into_iter().next() else { return false };
    let Ok(created) = chrono::DateTime::parse_from_rfc3339(&latest.created) else { return false };
    let created: std::time::SystemTime = created.into();
    if latest.files.len() != files.len() {
        return false;
    }
    let recorded: std::collections::HashMap<&str, u64> =
        latest.files.iter().map(|f| (f.original.as_str(), f.size)).collect();
    files.iter().all(|f| {
        let key = f.to_string_lossy();
        recorded.get(key.as_ref()).is_some_and(|&size| {
            std::fs::metadata(f)
                .is_ok_and(|m| m.len() == size && m.modified().is_ok_and(|t| t <= created))
        })
    })
}

pub struct Summary {
    pub count: usize,
    pub latest: Option<String>,
}

/// Every game that has backups, keyed by the game name stored in backup.json.
pub fn summarize_all(root: &Path) -> BTreeMap<String, Summary> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(root) else { return out };
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) || e.file_name() == ".git" {
            continue;
        }
        let backups = list_dir(&e.path());
        if let Some(first) = backups.first() {
            out.insert(
                first.game.clone(),
                Summary { count: backups.len(), latest: Some(first.created.clone()) },
            );
        }
    }
    out
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub restored_files: usize,
    /// Id of the safety backup taken of the files that were about to be overwritten.
    pub safety_backup: Option<String>,
}

/// Copies a backup's files back to their original locations.
/// First takes a "pre-restore" backup of every file that would be overwritten.
/// `save_roots` (the game's current save locations, if known) only affect how
/// the safety backup is laid out.
pub fn restore(root: &Path, game: &str, id: &str, save_roots: &[PathBuf]) -> anyhow::Result<RestoreResult> {
    let dir = game_dir(root, game).join(id);
    let meta = read_meta(&dir).with_context(|| format!("backup {id} of {game} not found"))?;

    let existing: Vec<PathBuf> = meta
        .files
        .iter()
        .map(|f| PathBuf::from(&f.original))
        .filter(|p| p.is_file())
        .collect();
    let safety_backup = if existing.is_empty() {
        None
    } else {
        Some(create(root, game, &existing, save_roots, "pre-restore").context("safety backup before restore failed; nothing was restored")?.id)
    };

    for f in &meta.files {
        let src = dir.join(&f.stored);
        let dest = PathBuf::from(&f.original);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        copy_file(&src, &dest).with_context(|| format!("restoring {}", dest.display()))?;
    }
    Ok(RestoreResult { restored_files: meta.files.len(), safety_backup })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name("Half-Life: Alyx?"), "Half-Life_ Alyx_");
    }

    #[test]
    fn short_storage_paths() {
        let wgs = PathBuf::from(
            r"C:\Users\me\AppData\Local\Packages\Team17.Golf_j5x4\SystemAppData\wgs\0009_6E94",
        );
        let docs = PathBuf::from(r"H:\Docs\My Games\Golf");
        let other = PathBuf::from(r"D:\Other\Golf"); // same folder name as `docs`
        let files = vec![
            wgs.join(r"5CC2\62B1"),
            wgs.join("containers.index"),
            docs.join("settings.ini"),
            other.join("save.dat"),
            PathBuf::from(r"E:\Loose\thing.sav"), // outside every root
        ];
        let got: Vec<String> = assign_storage(&files, &[wgs.clone(), docs.clone(), other.clone()])
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        assert_eq!(
            got,
            vec![
                "files/0009_6E94/5CC2/62B1",
                "files/0009_6E94/containers.index",
                "files/Golf/settings.ini",
                "files/Golf (2)/save.dat",
                "files/Loose/thing.sav",
            ]
        );
    }

    #[test]
    fn backup_and_restore_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("sfm-test-{}", std::process::id()));
        let live = tmp.join("live");
        let root = tmp.join("backups");
        std::fs::create_dir_all(live.join("sub")).unwrap();
        let a = live.join("a.sav");
        let b = live.join("sub").join("b.sav");
        std::fs::write(&a, "one").unwrap();
        std::fs::write(&b, "two").unwrap();

        let m = create(&root, "Test: Game", &[a.clone(), b.clone()], &[live.clone()], "manual").unwrap();
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.files[1].stored, "files/live/sub/b.sav");

        std::fs::write(&a, "changed").unwrap();
        std::fs::write(&b, "changed").unwrap();
        let r = restore(&root, "Test: Game", &m.id, &[live.clone()]).unwrap();
        assert_eq!(r.restored_files, 2);
        assert!(r.safety_backup.is_some());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "two");

        // A fresh backup of the restored files counts as unchanged until a file changes.
        create(&root, "Test: Game", &[a.clone(), b.clone()], &[live.clone()], "manual").unwrap();
        assert!(unchanged_since_latest(&root, "Test: Game", &[a.clone(), b.clone()]));
        assert!(!unchanged_since_latest(&root, "Test: Game", &[a.clone()]));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&b, "new progress").unwrap();
        assert!(!unchanged_since_latest(&root, "Test: Game", &[a.clone(), b.clone()]));
        assert_eq!(list(&root, "Test: Game").len(), 3);
        assert_eq!(summarize_all(&root)["Test: Game"].count, 3);

        let _ = std::fs::remove_dir_all(&tmp); // test's own temp folder
    }
}

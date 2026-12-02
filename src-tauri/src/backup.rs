//! Backups live at `<backup_root>/<game>/<timestamp>/`, containing `backup.json`
//! (each file's original path and where it is stored) and a `files/` tree with
//! one short-named folder per save location (see `assign_storage`).
//! Older backups stored full mirrored paths (`files/C/Users/...`); restore reads
//! the `stored` path from backup.json, so both layouts restore the same way.
//!
//! Backups are only removed by the cleanup rule the user turns on (see cleanup.rs).
//! Restore only writes the files contained in the backup. A backup that fails
//! partway removes its own half-written folder.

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

pub(crate) fn game_dir(root: &Path, game: &str) -> PathBuf {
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

pub(crate) fn list_dir(dir: &Path) -> Vec<BackupMeta> {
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

/// One file inside a backup, for choosing what to restore.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContentEntry {
    /// Path inside the backup (`files/...`), also the id used to select it.
    pub stored: String,
    pub original: String,
    pub size: u64,
    /// When the game last wrote the file before it was backed up (RFC 3339).
    pub modified: Option<String>,
}

/// The files in one backup.
pub fn contents(root: &Path, game: &str, id: &str) -> anyhow::Result<Vec<ContentEntry>> {
    let dir = game_dir(root, game).join(id);
    let meta = read_meta(&dir).with_context(|| format!("backup {id} of {game} not found"))?;
    Ok(meta
        .files
        .into_iter()
        .map(|f| {
            let modified = std::fs::metadata(dir.join(&f.stored))
                .and_then(|m| m.modified())
                .ok()
                .map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339());
            ContentEntry { stored: f.stored, original: f.original, size: f.size, modified }
        })
        .collect())
}

/// True if both files have exactly the same bytes.
fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (fa, fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ra, mut rb) = (std::io::BufReader::new(fa), std::io::BufReader::new(fb));
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = ra.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        rb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub restored_files: usize,
    /// Files re-read after restoring and confirmed identical to the backup.
    pub verified_files: usize,
    /// Restored files whose contents don't match the backup (should be empty).
    pub mismatched: Vec<String>,
    /// Id of the safety backup taken of the files that were about to be overwritten.
    pub safety_backup: Option<String>,
}

/// One restore, as shown in the game's restore history.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RestoreRecord {
    /// When the restore happened (RFC 3339).
    pub at: String,
    pub backup_id: String,
    /// When the restored backup was made.
    pub backup_created: String,
    pub files: usize,
    /// The backup holds more files than were restored.
    pub partial: bool,
    pub verified: bool,
    pub safety_backup: Option<String>,
}

const HISTORY_FILE: &str = "restore-history.json";

/// Past restores of a game, newest first.
pub fn restore_history(root: &Path, game: &str) -> Vec<RestoreRecord> {
    let path = game_dir(root, game).join(HISTORY_FILE);
    let mut list: Vec<RestoreRecord> = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    list.sort_by(|a, b| b.at.cmp(&a.at));
    list
}

fn add_history(root: &Path, game: &str, record: RestoreRecord) -> anyhow::Result<()> {
    let mut list = restore_history(root, game);
    list.insert(0, record);
    let path = game_dir(root, game).join(HISTORY_FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&list)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// Copies a backup's files back to their original locations: all of them, or
/// only the ones whose `stored` path is in `only`.
/// First takes a "pre-restore" backup of every file that would be overwritten,
/// then re-reads every restored file to confirm it matches the backup, and
/// records the restore in the game's history.
/// `save_roots` (the game's current save locations, if known) only affect how
/// the safety backup is laid out.
pub fn restore(
    root: &Path,
    game: &str,
    id: &str,
    save_roots: &[PathBuf],
    only: Option<&[String]>,
) -> anyhow::Result<RestoreResult> {
    let dir = game_dir(root, game).join(id);
    let meta = read_meta(&dir).with_context(|| format!("backup {id} of {game} not found"))?;

    let selected: Vec<&BackupFile> = match only {
        None => meta.files.iter().collect(),
        Some(list) => {
            let wanted: std::collections::HashSet<&str> = list.iter().map(String::as_str).collect();
            let picked: Vec<&BackupFile> =
                meta.files.iter().filter(|f| wanted.contains(f.stored.as_str())).collect();
            if picked.len() != wanted.len() {
                bail!("Some of the chosen files aren't in this backup. Nothing was restored.");
            }
            picked
        }
    };
    if selected.is_empty() {
        bail!("No files were chosen to restore.");
    }

    let existing: Vec<PathBuf> = selected
        .iter()
        .map(|f| PathBuf::from(&f.original))
        .filter(|p| p.is_file())
        .collect();
    let safety_backup = if existing.is_empty() {
        None
    } else {
        Some(create(root, game, &existing, save_roots, "pre-restore").context("safety backup before restore failed; nothing was restored")?.id)
    };

    for f in &selected {
        let src = dir.join(&f.stored);
        let dest = PathBuf::from(&f.original);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        copy_file(&src, &dest).with_context(|| format!("restoring {}", dest.display()))?;
    }

    let mismatched: Vec<String> = selected
        .iter()
        .filter(|f| !same_bytes(&dir.join(&f.stored), Path::new(&f.original)).unwrap_or(false))
        .map(|f| f.original.clone())
        .collect();
    let result = RestoreResult {
        restored_files: selected.len(),
        verified_files: selected.len() - mismatched.len(),
        mismatched,
        safety_backup,
    };
    add_history(
        root,
        game,
        RestoreRecord {
            at: chrono::Local::now().to_rfc3339(),
            backup_id: meta.id.clone(),
            backup_created: meta.created.clone(),
            files: result.restored_files,
            partial: result.restored_files < meta.files.len(),
            verified: result.mismatched.is_empty(),
            safety_backup: result.safety_backup.clone(),
        },
    )
    .context("the files were restored, but saving the restore history failed")?;
    Ok(result)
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
        let r = restore(&root, "Test: Game", &m.id, &[live.clone()], None).unwrap();
        assert_eq!(r.restored_files, 2);
        assert_eq!(r.verified_files, 2);
        assert!(r.mismatched.is_empty());
        assert!(r.safety_backup.is_some());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "two");
        let h = restore_history(&root, "Test: Game");
        assert_eq!(h.len(), 1);
        assert!(h[0].verified && !h[0].partial && h[0].backup_id == m.id);

        // Restore only one file: the other one is left exactly as it is.
        std::fs::write(&a, "changed again").unwrap();
        std::fs::write(&b, "changed again").unwrap();
        let only = vec!["files/live/sub/b.sav".to_string()];
        let r = restore(&root, "Test: Game", &m.id, &[live.clone()], Some(&only)).unwrap();
        assert_eq!((r.restored_files, r.verified_files), (1, 1));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "changed again");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "two");
        let safety = list(&root, "Test: Game").into_iter().find(|x| Some(&x.id) == r.safety_backup.as_ref()).unwrap();
        assert_eq!(safety.files.len(), 1, "safety backup holds only the overwritten file");
        assert!(restore_history(&root, "Test: Game")[0].partial);

        // A selection with a file that isn't in the backup restores nothing.
        let bad = vec!["files/live/nope.sav".to_string()];
        assert!(restore(&root, "Test: Game", &m.id, &[], Some(&bad)).is_err());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "changed again");
        assert_eq!(contents(&root, "Test: Game", &m.id).unwrap().len(), 2);

        // A fresh backup of the restored files counts as unchanged until a file changes.
        create(&root, "Test: Game", &[a.clone(), b.clone()], &[live.clone()], "manual").unwrap();
        assert!(unchanged_since_latest(&root, "Test: Game", &[a.clone(), b.clone()]));
        assert!(!unchanged_since_latest(&root, "Test: Game", &[a.clone()]));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&b, "new progress").unwrap();
        assert!(!unchanged_since_latest(&root, "Test: Game", &[a.clone(), b.clone()]));
        // original + 2 safety backups + the fresh one
        assert_eq!(list(&root, "Test: Game").len(), 4);
        assert_eq!(summarize_all(&root)["Test: Game"].count, 4);

        let _ = std::fs::remove_dir_all(&tmp); // test's own temp folder
    }
}

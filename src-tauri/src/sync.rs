//! Syncs the backup folder with a GitHub repo, using a built-in Git library
//! (libgit2), so Git doesn't need to be installed.
//!
//! Each PC only ever adds new timestamped backup folders, so merging the
//! histories of several PCs is conflict-free in practice.

use anyhow::{Context, bail};
use git2::{
    AutotagOption, Cred, FetchOptions, IndexAddOption, PushOptions, RemoteCallbacks, Repository,
    ResetType, Signature, StatusOptions, build::CheckoutBuilder,
};
use serde::Serialize;
use std::path::Path;

/// GitHub rejects files larger than 100 MB.
const GITHUB_FILE_LIMIT: u64 = 100 * 1024 * 1024;

/// How to authenticate to GitHub.
pub enum Auth {
    /// OAuth token from "Connect GitHub" (stored in Windows Credential Manager).
    Token(String),
    /// Whatever the PC's own Git setup provides (Git Credential Manager), for
    /// folders that were linked by hand before the app could sign in.
    System,
}

fn callbacks(auth: &Auth) -> RemoteCallbacks<'_> {
    let mut cb = RemoteCallbacks::new();
    let mut tries = 0;
    cb.credentials(move |url, username, _allowed| {
        // libgit2 keeps asking while credentials are rejected; give up instead.
        tries += 1;
        if tries > 2 {
            return Err(git2::Error::from_str(
                "GitHub rejected the sign-in. Reconnect GitHub in Settings.",
            ));
        }
        match auth {
            Auth::Token(t) => Cred::userpass_plaintext("x-access-token", t),
            Auth::System => {
                let cfg = git2::Config::open_default()?;
                Cred::credential_helper(&cfg, url, username)
            }
        }
    });
    cb
}

fn fetch(repo: &Repository, auth: &Auth) -> anyhow::Result<()> {
    let mut remote = repo.find_remote("origin").context("the backup folder has no 'origin' remote")?;
    let mut fo = FetchOptions::new();
    fo.remote_callbacks(callbacks(auth));
    fo.download_tags(AutotagOption::None);
    remote
        .fetch(&["+refs/heads/*:refs/remotes/origin/*"], Some(&mut fo), None)
        .context("downloading from GitHub")?;
    Ok(())
}

fn open(root: &Path) -> anyhow::Result<Repository> {
    let repo = Repository::open(root)
        .with_context(|| format!("{} is not linked to GitHub yet", root.display()))?;
    // Backups mirror save folders whose paths can exceed 260 characters.
    repo.config()?.set_bool("core.longpaths", true)?;
    Ok(repo)
}

fn same_repo_url(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches('/').trim_end_matches(".git").to_lowercase();
    norm(a) == norm(b)
}

fn count_backups(root: &Path) -> usize {
    crate::backup::summarize_all(root).values().map(|s| s.count).sum()
}

const GITATTRIBUTES: &str =
    "# Save files are binary data: never convert line endings or diff them.\n* -text -diff\n";

/// Result of linking the backup folder to a repo.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkResult {
    /// Backups that came down from GitHub (made on other PCs).
    pub downloaded_backups: usize,
}

/// Makes `root` a clone of `clone_url` without touching backups already in it.
/// Backups that exist only on GitHub are downloaded into the folder.
pub fn link(root: &Path, clone_url: &str, branch: &str, auth: &Auth) -> anyhow::Result<LinkResult> {
    std::fs::create_dir_all(root)?;
    let before = count_backups(root);

    let repo = if root.join(".git").exists() {
        let repo = open(root)?;
        match repo.find_remote("origin").ok().and_then(|r| r.url().ok().map(String::from)) {
            Some(url) if same_repo_url(&url, clone_url) => {}
            Some(url) => bail!(
                "The backup folder is already linked to a different repo ({url}). \
                 Choose another backup folder in Settings first."
            ),
            None => {
                repo.remote("origin", clone_url)?;
            }
        }
        repo
    } else {
        let repo = Repository::init(root)?;
        repo.config()?.set_bool("core.longpaths", true)?;
        repo.remote("origin", clone_url)?;
        repo.set_head(&format!("refs/heads/{branch}"))?;
        repo
    };

    fetch(&repo, auth)?;

    // A brand-new local repo takes the GitHub history as its own. The index is
    // pointed at it (so local backups show up as new files to upload) and only
    // files missing locally are written: existing files are never overwritten.
    let unborn = repo.head().is_err();
    if unborn
        && let Ok(remote_ref) = repo.find_reference(&format!("refs/remotes/origin/{branch}"))
    {
        let commit = remote_ref.peel_to_commit()?;
        repo.reference(&format!("refs/heads/{branch}"), commit.id(), true, "link to GitHub")?;
        repo.set_head(&format!("refs/heads/{branch}"))?;
        repo.reset(commit.as_object(), ResetType::Mixed, None)?;
        repo.checkout_head(Some(CheckoutBuilder::new().safe().recreate_missing(true)))?;
    }

    let attrs = root.join(".gitattributes");
    if !attrs.exists() {
        std::fs::write(attrs, GITATTRIBUTES)?;
    }

    Ok(LinkResult { downloaded_backups: count_backups(root).saturating_sub(before) })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub is_repo: bool,
    pub remote: Option<String>,
    /// Things waiting to be uploaded: new and removed backups plus other
    /// changed files (pending_backups + pending_removed + pending_other).
    pub pending_changes: usize,
    /// Backup folders (`<game>/<timestamp>/`) not on GitHub yet.
    pub pending_backups: usize,
    /// Backup folders removed here (cleanup) but still on GitHub.
    pub pending_removed: usize,
    /// Other changed files, e.g. a game's restore history.
    pub pending_other: usize,
}

pub fn status(root: &Path) -> SyncStatus {
    let Ok(repo) = Repository::open(root) else {
        return SyncStatus { is_repo: false, remote: None, pending_changes: 0, pending_backups: 0, pending_removed: 0, pending_other: 0 };
    };
    let remote = repo.find_remote("origin").ok().and_then(|r| r.url().ok().map(String::from));
    let mut opts = StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    // Git reports every file; group files inside `<game>/<timestamp>/` into one backup.
    let mut backups = std::collections::HashSet::new();
    let mut removed = std::collections::HashSet::new();
    let mut other = 0;
    if let Ok(statuses) = repo.statuses(Some(&mut opts)) {
        for s in statuses.iter() {
            let path = s.path().unwrap_or_default();
            let parts: Vec<&str> = path.split('/').collect();
            let gone = s.status().intersects(git2::Status::WT_DELETED | git2::Status::INDEX_DELETED);
            if parts.len() >= 3 && gone {
                removed.insert(format!("{}/{}", parts[0], parts[1]));
            } else if parts.len() >= 3 {
                backups.insert(format!("{}/{}", parts[0], parts[1]));
            } else {
                other += 1;
            }
        }
    }
    SyncStatus {
        is_repo: true,
        remote,
        pending_changes: backups.len() + removed.len() + other,
        pending_backups: backups.len(),
        pending_removed: removed.len(),
        pending_other: other,
    }
}

fn current_branch(repo: &Repository) -> String {
    // Works for an unborn HEAD too (no commits yet).
    repo.find_reference("HEAD")
        .ok()
        .and_then(|h| h.symbolic_target().ok().flatten().map(String::from))
        .and_then(|t| t.strip_prefix("refs/heads/").map(String::from))
        .unwrap_or_else(|| "main".into())
}

/// Which of `paths` (relative to the backup folder, `/` separators) are on
/// GitHub, as of the last sync. None if the folder isn't linked to a remote.
pub fn on_remote(root: &Path, paths: &[String]) -> Option<std::collections::HashSet<String>> {
    let repo = Repository::open(root).ok()?;
    repo.find_remote("origin").ok()?;
    let mut found = std::collections::HashSet::new();
    let tree = repo
        .find_reference(&format!("refs/remotes/origin/{}", current_branch(&repo)))
        .ok()
        .and_then(|r| r.peel_to_tree().ok());
    if let Some(tree) = tree {
        for p in paths {
            if tree.get_path(Path::new(p)).is_ok() {
                found.insert(p.clone());
            }
        }
    }
    Some(found)
}

/// Commits new backups, merges in backups pushed from other PCs, and pushes.
/// `signature` is used for commits; None falls back to the PC's Git identity.
pub fn sync(root: &Path, auth: &Auth, signature: Option<Signature<'static>>) -> anyhow::Result<String> {
    let repo = open(root)?;
    if repo.find_remote("origin").is_err() {
        bail!("The backup folder has no 'origin' remote to push to.");
    }
    let sig = match signature {
        Some(s) => s,
        None => repo
            .signature()
            .context("no name/email to commit with: connect GitHub in Settings")?
            .to_owned(),
    };

    let too_big: Vec<String> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git")
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter(|e| e.metadata().is_ok_and(|m| m.len() >= GITHUB_FILE_LIMIT))
        .map(|e| e.path().display().to_string())
        .collect();
    if !too_big.is_empty() {
        bail!(
            "These files are 100 MB or larger and GitHub will reject them, so nothing was synced:\n{}",
            too_big.join("\n")
        );
    }

    let branch = current_branch(&repo);
    let local_ref = format!("refs/heads/{branch}");

    // 1. Commit everything new in the backup folder.
    let mut index = repo.index()?;
    index.add_all(["*"].iter(), IndexAddOption::DEFAULT, None)?;
    index.update_all(["*"].iter(), None)?;
    index.write()?;
    let tree = repo.find_tree(index.write_tree()?)?;
    let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
    let committed = match &parent {
        Some(p) if p.tree_id() == tree.id() => false,
        _ => {
            let msg = format!("Backups {}", chrono::Local::now().format("%Y-%m-%d %H:%M"));
            let parents: Vec<&git2::Commit> = parent.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, &msg, &tree, &parents)?;
            true
        }
    };

    // 2. Bring in backups pushed from other PCs.
    fetch(&repo, auth)?;
    let mut downloaded = false;
    if let Ok(theirs_ref) = repo.find_reference(&format!("refs/remotes/origin/{branch}")) {
        let theirs = repo.reference_to_annotated_commit(&theirs_ref)?;
        let (analysis, _) = repo.merge_analysis(&[&theirs])?;
        if analysis.is_fast_forward() || analysis.is_unborn() {
            let target = repo.find_commit(theirs.id())?;
            repo.checkout_tree(target.as_object(), Some(CheckoutBuilder::new().safe().recreate_missing(true)))?;
            repo.reference(&local_ref, target.id(), true, "fast-forward from GitHub")?;
            repo.set_head(&local_ref)?;
            downloaded = true;
        } else if analysis.is_normal() {
            let ours = repo.head()?.peel_to_commit()?;
            let their_commit = repo.find_commit(theirs.id())?;
            let mut merged = repo.merge_commits(&ours, &their_commit, None)?;
            if merged.has_conflicts() {
                let paths: Vec<String> = merged
                    .conflicts()?
                    .flatten()
                    .filter_map(|c| c.our.or(c.their))
                    .map(|e| String::from_utf8_lossy(&e.path).into_owned())
                    .collect();
                bail!(
                    "These files changed both here and on another PC, so nothing was synced:\n{}",
                    paths.join("\n")
                );
            }
            let merged_tree = repo.find_tree(merged.write_tree_to(&repo)?)?;
            repo.commit(
                Some("HEAD"),
                &sig,
                &sig,
                "Merge backups from another PC",
                &merged_tree,
                &[&ours, &their_commit],
            )?;
            // Point the index at the merge result, then write the other PC's files.
            let head = repo.head()?.peel_to_commit()?;
            repo.reset(head.as_object(), ResetType::Mixed, None)?;
            repo.checkout_head(Some(CheckoutBuilder::new().safe().recreate_missing(true)))?;
            downloaded = true;
        }
    }

    // 3. Upload.
    let mut remote = repo.find_remote("origin")?;
    let mut po = PushOptions::new();
    po.remote_callbacks(callbacks(auth));
    remote
        .push(&[format!("{local_ref}:{local_ref}")], Some(&mut po))
        .context("uploading to GitHub")?;

    Ok(match (committed, downloaded) {
        (true, true) => "New backups uploaded, and backups from another PC downloaded.".into(),
        (true, false) => "New backups uploaded to GitHub.".into(),
        (false, true) => "Downloaded backups from another PC. Nothing new to upload.".into(),
        (false, false) => "Everything is already up to date on GitHub.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    fn sig() -> Option<Signature<'static>> {
        Some(Signature::now("Tester", "tester@example.invalid").unwrap())
    }

    /// Read-only: fetches a real linked backup folder with the PC's Git sign-in.
    /// SFM_REPO=<backup folder> cargo test real_fetch -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_fetch() {
        let root = std::path::PathBuf::from(std::env::var("SFM_REPO").unwrap());
        let repo = open(&root).unwrap();
        fetch(&repo, &Auth::System).unwrap();
        let st = status(&root);
        println!("fetched OK; remote {:?}; pending {}", st.remote, st.pending_changes);
    }

    /// Two PCs share one remote: PC A has backups before linking, PC B links
    /// later; both sync and end up with each other's backups.
    #[test]
    fn two_pcs_share_backups() {
        let tmp = std::env::temp_dir().join(format!("sfm-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp); // leftovers of this test only
        let remote = tmp.join("remote.git");
        Repository::init_bare(&remote).unwrap();
        let url = format!("file:///{}", remote.to_string_lossy().replace('\\', "/"));
        let auth = Auth::System;

        // PC A: backups exist before linking; linking an empty remote keeps them.
        let a = tmp.join("pc-a");
        write(&a.join("GameA/2026-01-01_00-00-00/backup.json"), "{}");
        let r = link(&a, &url, "main", &auth).unwrap();
        assert_eq!(r.downloaded_backups, 0);
        assert!(a.join("GameA/2026-01-01_00-00-00/backup.json").exists());
        sync(&a, &auth, sig()).unwrap();

        // PC B: has its own backup, links, and gets PC A's backup without losing its own.
        let b = tmp.join("pc-b");
        write(&b.join("GameB/2026-01-02_00-00-00/files/x/save.dat"), "b");
        link(&b, &url, "main", &auth).unwrap();
        assert!(b.join("GameA/2026-01-01_00-00-00/backup.json").exists());
        assert!(b.join("GameB/2026-01-02_00-00-00/files/x/save.dat").exists());
        sync(&b, &auth, sig()).unwrap();

        // PC A makes another backup; its sync merges in PC B's.
        write(&a.join("GameA/2026-01-03_00-00-00/backup.json"), "{}");
        let msg = sync(&a, &auth, sig()).unwrap();
        assert!(msg.contains("downloaded"), "{msg}");
        assert_eq!(std::fs::read_to_string(a.join("GameB/2026-01-02_00-00-00/files/x/save.dat")).unwrap(), "b");

        // PC B syncs again and gets PC A's newest backup.
        sync(&b, &auth, sig()).unwrap();
        assert!(b.join("GameA/2026-01-03_00-00-00/backup.json").exists());
        assert_eq!(status(&b).pending_changes, 0);

        // One new backup with several files counts as one backup, not one per file.
        for f in ["backup.json", "files/x/1.sav", "files/x/2.sav", "files/y/3.sav"] {
            write(&b.join("GameC/2026-01-04_00-00-00").join(f), "c");
        }
        write(&b.join("GameC/restore-history.json"), "[]");
        let st = status(&b);
        assert_eq!((st.pending_backups, st.pending_other, st.pending_changes), (1, 1, 2));
        let c = vec!["GameC/2026-01-04_00-00-00/backup.json".to_string()];
        assert!(on_remote(&b, &c).unwrap().is_empty(), "not on GitHub before syncing");
        assert!(on_remote(&tmp.join("not-a-repo"), &c).is_none());

        // A backup removed by cleanup counts as one removal, and syncing removes
        // it on GitHub and then on the other PC too.
        sync(&b, &auth, sig()).unwrap();
        assert_eq!(on_remote(&b, &c).unwrap().len(), 1, "on GitHub after syncing");
        std::fs::remove_dir_all(b.join("GameC/2026-01-04_00-00-00")).unwrap();
        let st = status(&b);
        assert_eq!((st.pending_backups, st.pending_removed, st.pending_changes), (0, 1, 1));
        sync(&b, &auth, sig()).unwrap();
        sync(&a, &auth, sig()).unwrap();
        assert!(!a.join("GameC/2026-01-04_00-00-00").exists());
        assert!(a.join("GameC/restore-history.json").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

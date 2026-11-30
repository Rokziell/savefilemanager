//! Pushes the backup folder (a git clone of the private saves repo) to GitHub.

use anyhow::{Context, bail};
use serde::Serialize;
use std::path::Path;
use std::process::Command;

/// GitHub rejects files larger than 100 MB.
const GITHUB_FILE_LIMIT: u64 = 100 * 1024 * 1024;

fn git(root: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.output().context("running git (is Git installed?)")
}

fn git_ok(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = git(root, args)?;
    if !out.status.success() {
        bail!(
            "git {} failed:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub is_repo: bool,
    pub remote: Option<String>,
    pub pending_changes: usize,
}

pub fn status(root: &Path) -> SyncStatus {
    if !root.join(".git").exists() {
        return SyncStatus { is_repo: false, remote: None, pending_changes: 0 };
    }
    let remote = git_ok(root, &["remote", "get-url", "origin"]).ok();
    let pending = git_ok(root, &["status", "--porcelain"])
        .map(|s| s.lines().filter(|l| !l.is_empty()).count())
        .unwrap_or(0);
    SyncStatus { is_repo: true, remote, pending_changes: pending }
}

/// Commits everything in the backup folder and pushes it.
pub fn sync(root: &Path) -> anyhow::Result<String> {
    let st = status(root);
    if !st.is_repo {
        bail!("{} is not a git repository. Set up GitHub sync first.", root.display());
    }
    if st.remote.is_none() {
        bail!("The backup folder has no 'origin' remote to push to.");
    }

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

    // Backups mirror original paths, and some (e.g. Game Pass saves under
    // AppData\Local\Packages) exceed Windows' 260-char limit, which Git for
    // Windows refuses ("Filename too long") unless long paths are enabled.
    git_ok(root, &["config", "core.longpaths", "true"])?;
    git_ok(root, &["add", "-A"])?;
    let staged = git(root, &["diff", "--cached", "--quiet"])?;
    let committed = if staged.status.success() {
        false // nothing staged
    } else {
        let msg = format!("Backups {}", chrono::Local::now().format("%Y-%m-%d %H:%M"));
        git_ok(root, &["commit", "-m", &msg])?;
        true
    };
    git_ok(root, &["push", "-u", "origin", "HEAD"])?;
    Ok(if committed {
        "Backups committed and pushed to GitHub.".into()
    } else {
        "Nothing new to commit; GitHub is up to date.".into()
    })
}

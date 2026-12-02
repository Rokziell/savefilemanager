//! Removes old backups according to the cleanup rule the user turned on, either
//! as the default for every game or per game (see `config::CleanupConfig`).
//!
//! What is kept, per game:
//! - the newest backup, always (whatever the rule says);
//! - the newest `keep_latest` regular backups;
//! - the newest regular backup of each of the last `keep_weekly` calendar weeks
//!   (Monday to Sunday, this week included);
//! - "Before restore" safety backups younger than `keep_safety_days` days.
//!
//! Everything else is removed. Backups whose date can't be read are always kept.
//! Folders without a readable backup.json are never touched.
//!
//! Each planned removal says whether the backup is already on GitHub, so the
//! app can offer to sync first: removing a backup that was never uploaded
//! loses it for good.

use crate::backup::{self, BackupMeta};
use crate::config::{CleanupConfig, CleanupRule};
use chrono::{DateTime, Datelike, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// A backup the rule would remove.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CleanupItem {
    pub game: String,
    pub id: String,
    pub created: String,
    pub reason: String,
    pub total_size: u64,
    /// Whether the backup is on GitHub (as of the last sync).
    /// None: the backup folder isn't linked to GitHub.
    #[serde(default)]
    pub on_github: Option<bool>,
}

/// Ids of the backups `rule` removes. `backups` must be newest first, as
/// `backup::list` returns them.
pub fn plan_game(backups: &[BackupMeta], rule: CleanupRule, now: DateTime<Local>) -> Vec<String> {
    let monday = |d: DateTime<Local>| d.date_naive() - chrono::Days::new(d.weekday().num_days_from_monday() as u64);
    let this_week = monday(now);
    let mut keep: HashSet<&str> = HashSet::new();
    let mut regular = 0u32;
    let mut weeks_seen = HashSet::new();

    if let Some(newest) = backups.first() {
        keep.insert(&newest.id);
    }
    for b in backups {
        let Ok(created) = DateTime::parse_from_rfc3339(&b.created) else {
            keep.insert(&b.id);
            continue;
        };
        let created = created.with_timezone(&Local);
        if b.reason == "pre-restore" {
            if (now - created).num_days() < rule.keep_safety_days as i64 {
                keep.insert(&b.id);
            }
            continue;
        }
        if regular < rule.keep_latest.max(1) {
            keep.insert(&b.id);
        }
        regular += 1;
        let week = monday(created);
        let weeks_ago = (this_week - week).num_days().div_euclid(7);
        if weeks_ago < rule.keep_weekly as i64 && weeks_seen.insert(week) {
            keep.insert(&b.id); // the newest backup of that week
        }
    }
    backups.iter().filter(|b| !keep.contains(b.id.as_str())).map(|b| b.id.clone()).collect()
}

/// Every backup the cleanup settings would remove, over all games.
pub fn plan(root: &Path, cfg: &CleanupConfig, now: DateTime<Local>) -> Vec<CleanupItem> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else { return out };
    for e in rd.flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) || e.file_name() == ".git" {
            continue;
        }
        let backups = backup::list_dir(&e.path());
        let Some(game) = backups.first().map(|b| b.game.clone()) else { continue };
        let Some(rule) = cfg.rule_for(&game) else { continue };
        let remove: HashSet<String> = plan_game(&backups, rule, now).into_iter().collect();
        out.extend(backups.into_iter().filter(|b| remove.contains(&b.id)).map(|b| CleanupItem {
            game: b.game,
            id: b.id,
            created: b.created,
            reason: b.reason,
            total_size: b.total_size,
            on_github: None,
        }));
    }
    let key = |i: &CleanupItem| format!("{}/{}/{}", backup::safe_name(&i.game), i.id, backup::META_FILE);
    let paths: Vec<String> = out.iter().map(key).collect();
    if let Some(uploaded) = crate::sync::on_remote(root, &paths) {
        for i in &mut out {
            i.on_github = Some(uploaded.contains(&key(i)));
        }
    }
    out
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanupResult {
    pub removed: usize,
    pub freed: u64,
    pub failed: Vec<String>,
}

/// Removes the backups the settings plan to remove. With `only`, removes just
/// those of them that are also in `only` (the list the user confirmed), so
/// nothing is removed that the user wasn't shown. With `require_on_github`,
/// backups that aren't on GitHub are kept and reported as failed.
pub fn apply(
    root: &Path,
    cfg: &CleanupConfig,
    only: Option<&[CleanupItem]>,
    game: Option<&str>,
    require_on_github: bool,
) -> CleanupResult {
    let mut result = CleanupResult::default();
    for item in plan(root, cfg, Local::now()) {
        if game.is_some_and(|g| g != item.game) {
            continue;
        }
        if only.is_some_and(|only| !only.iter().any(|o| o.game == item.game && o.id == item.id)) {
            continue;
        }
        if require_on_github && item.on_github == Some(false) {
            result.failed.push(format!("{} {}: not on GitHub yet, so it was kept", item.game, item.id));
            continue;
        }
        match remove_backup(root, &item) {
            Ok(()) => {
                result.removed += 1;
                result.freed += item.total_size;
            }
            Err(e) => result.failed.push(format!("{} {}: {e:#}", item.game, item.id)),
        }
    }
    result
}

/// Deletes one backup folder, after checking it really is that backup.
fn remove_backup(root: &Path, item: &CleanupItem) -> anyhow::Result<()> {
    let id = &item.id;
    if id.is_empty() || id.contains(['/', '\\', ':']) || id.starts_with('.') {
        anyhow::bail!("unexpected backup id");
    }
    let dir = backup::game_dir(root, &item.game).join(id);
    let text = std::fs::read_to_string(dir.join(backup::META_FILE))?;
    let meta: BackupMeta = serde_json::from_str(&text)?;
    if meta.id != *id || meta.game != item.game {
        anyhow::bail!("folder doesn't hold the expected backup");
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GameCleanup;
    use chrono::TimeZone;

    fn meta(id: &str, created: DateTime<Local>, reason: &str) -> BackupMeta {
        BackupMeta {
            game: "G".into(),
            id: id.into(),
            created: created.to_rfc3339(),
            reason: reason.into(),
            total_size: 1,
            files: vec![],
        }
    }

    #[test]
    fn rule_keeps_latest_weekly_and_recent_safety() {
        // Wednesday 2 Dec 2026, noon.
        let now = Local.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap();
        let ago = |days: i64, h: i64| now - chrono::Duration::days(days) - chrono::Duration::hours(h);
        let backups = vec![
            meta("b0", ago(0, 1), "manual"),
            meta("s0", ago(0, 2), "pre-restore"), // 2 hours old: kept
            meta("b1", ago(0, 3), "manual"),
            meta("b2", ago(1, 0), "manual"),      // Tuesday, same week as b0
            meta("b3", ago(3, 0), "manual"),      // Sunday: last week's newest
            meta("b4", ago(4, 0), "manual"),      // Saturday, last week: removed
            meta("s1", ago(40, 0), "pre-restore"), // 40 days old: removed
            meta("b5", ago(60, 0), "manual"),     // 9 weeks ago: outside 8 weeks
        ];
        let rule = CleanupRule { keep_latest: 2, keep_weekly: 8, keep_safety_days: 30 };
        assert_eq!(plan_game(&backups, rule, now), vec!["b2", "b4", "s1", "b5"]);

        // keep_latest 0 still keeps the newest; weekly 0 keeps no extra weeks.
        let none = CleanupRule { keep_latest: 0, keep_weekly: 0, keep_safety_days: 0 };
        assert_eq!(plan_game(&backups, none, now), vec!["s0", "b1", "b2", "b3", "b4", "s1", "b5"]);

        // The newest backup is kept even when it is an old safety backup.
        let only_safety = vec![meta("s", ago(90, 0), "pre-restore")];
        assert!(plan_game(&only_safety, rule, now).is_empty());
    }

    /// Dry run on a real backup folder (removes nothing):
    /// SFM_ROOT=<backup folder> cargo test plan_real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn plan_real() {
        let root = std::env::var("SFM_ROOT").expect("set SFM_ROOT");
        let cfg = CleanupConfig { enabled: true, ..Default::default() };
        let items = plan(Path::new(&root), &cfg, Local::now());
        for i in &items {
            println!("{} | {} | {} | {} MB | on GitHub: {:?}", i.game, i.id, i.reason, i.total_size / 1_000_000, i.on_github);
        }
        let total: u64 = items.iter().map(|i| i.total_size).sum();
        println!("{} backups, {} MB", items.len(), total / 1_000_000);
    }

    #[test]
    fn per_game_settings() {
        let mut cfg = CleanupConfig::default();
        assert_eq!(cfg.rule_for("A"), None, "off by default");
        cfg.enabled = true;
        assert_eq!(cfg.rule_for("A"), Some(CleanupRule::default()));
        cfg.games.insert("A".into(), GameCleanup::Off);
        let custom = CleanupRule { keep_latest: 3, keep_weekly: 0, keep_safety_days: 7 };
        cfg.games.insert("B".into(), GameCleanup::Custom(custom));
        assert_eq!(cfg.rule_for("A"), None);
        assert_eq!(cfg.rule_for("B"), Some(custom));
        cfg.enabled = false;
        assert_eq!(cfg.rule_for("B"), Some(custom), "a game's own rule works with the default off");
        assert_eq!(cfg.rule_for("C"), None);
    }

    #[test]
    fn apply_removes_only_confirmed_backups() {
        let tmp = std::env::temp_dir().join(format!("sfm-cleanup-{}", std::process::id()));
        let live = tmp.join("live");
        let root = tmp.join("backups");
        std::fs::create_dir_all(&live).unwrap();
        let f = live.join("a.sav");
        std::fs::write(&f, "x").unwrap();
        let mut ids = vec![];
        for _ in 0..4 {
            ids.push(backup::create(&root, "Game", &[f.clone()], &[live.clone()], "manual").unwrap().id);
        }
        // A stray folder without backup.json is never touched.
        let stray = backup::game_dir(&root, "Game").join("repaired");
        std::fs::create_dir_all(&stray).unwrap();

        let mut cfg = CleanupConfig::default();
        cfg.games.insert(
            "Game".into(),
            GameCleanup::Custom(CleanupRule { keep_latest: 1, keep_weekly: 0, keep_safety_days: 0 }),
        );
        let planned = plan(&root, &cfg, Local::now());
        assert_eq!(planned.len(), 3);

        // Only the confirmed one goes.
        let r = apply(&root, &cfg, Some(&planned[..1]), None, false);
        assert_eq!((r.removed, r.failed.len()), (1, 0));
        assert_eq!(backup::list(&root, "Game").len(), 3);

        assert_eq!(planned[0].on_github, None, "not linked to GitHub");
        let r = apply(&root, &cfg, None, Some("Game"), false);
        assert_eq!(r.removed, 2);
        let left = backup::list(&root, "Game");
        assert_eq!(left.len(), 1);
        assert_eq!(&left[0].id, ids.last().unwrap(), "the newest backup stays");
        assert!(stray.exists());

        // Linked to a remote that doesn't have these backups: they show as not
        // on GitHub, and "require on GitHub" keeps them.
        for _ in 0..2 {
            backup::create(&root, "Game", &[f.clone()], &[live.clone()], "manual").unwrap();
        }
        let repo = git2::Repository::init(&root).unwrap();
        repo.remote("origin", "https://example.invalid/none.git").unwrap();
        let planned = plan(&root, &cfg, Local::now());
        assert_eq!(planned.len(), 2);
        assert!(planned.iter().all(|i| i.on_github == Some(false)));
        let r = apply(&root, &cfg, Some(&planned), None, true);
        assert_eq!((r.removed, r.failed.len()), (0, 2));
        assert_eq!(backup::list(&root, "Game").len(), 3);

        let _ = std::fs::remove_dir_all(&tmp); // test's own temp folder
    }
}

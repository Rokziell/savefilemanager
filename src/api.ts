import { invoke } from "@tauri-apps/api/core";

export interface CustomGame {
  name: string;
  paths: string[];
}

export interface Config {
  backupRoot: string;
  extraGameRoots: string[];
  customGames: CustomGame[];
  excludePatterns: string[];
  github: GitHubLink | null;
  githubPromptDismissed: boolean;
  cleanup: CleanupConfig;
}

export interface CleanupRule {
  /** The newest N regular backups are always kept. */
  keepLatest: number;
  /** Also keep the newest backup of each of the last N calendar weeks. */
  keepWeekly: number;
  /** "Before restore" safety backups are kept for N days. */
  keepSafetyDays: number;
}

/** A game's own setting; games without one follow the default. */
export type GameCleanup = { mode: "off" } | ({ mode: "custom" } & CleanupRule);

export interface CleanupConfig {
  /** The default rule applies to games without their own setting. */
  enabled: boolean;
  rule: CleanupRule;
  games: Record<string, GameCleanup>;
}

/** A backup the cleanup rule would remove. */
export interface CleanupItem {
  game: string;
  id: string;
  created: string;
  reason: string;
  totalSize: number;
  /** On GitHub as of the last sync; null when GitHub sync isn't set up. */
  onGithub: boolean | null;
}

export interface CleanupResult {
  removed: number;
  freed: number;
  failed: string[];
}

export interface GitHubLink {
  login: string;
  userId: number;
  repo: string | null;
  repoUrl: string | null;
}

export interface DeviceCode {
  deviceCode: string;
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

export interface RepoInfo {
  fullName: string;
  cloneUrl: string;
  htmlUrl: string;
  defaultBranch: string;
  private: boolean;
  created: boolean;
}

export type GameSource = "manifest" | "custom" | "backup-only";

export interface GameInfo {
  name: string;
  source: GameSource;
  steamId: number | null;
  /** Launchers whose cloud also syncs these saves, e.g. ["gog", "steam"]. */
  cloud: string[];
  savePaths: string[];
  fileCount: number;
  totalSize: number;
  lastModified: string | null;
  backupCount: number;
  lastBackup: string | null;
}

export interface BackupInfo {
  id: string;
  created: string;
  reason: "manual" | "pre-restore" | string;
  totalSize: number;
  fileCount: number;
}

export interface ContentEntry {
  /** Path inside the backup ("files/..."); also identifies the file when restoring. */
  stored: string;
  original: string;
  size: number;
  modified: string | null;
}

export interface RestoreRecord {
  at: string;
  backupId: string;
  backupCreated: string;
  files: number;
  partial: boolean;
  verified: boolean;
  safetyBackup: string | null;
}

export interface RestoreResult {
  restoredFiles: number;
  verifiedFiles: number;
  /** Original paths of restored files that don't match the backup. */
  mismatched: string[];
  safetyBackup: string | null;
}

export interface SyncStatus {
  isRepo: boolean;
  remote: string | null;
  pendingChanges: number;
  pendingBackups: number;
  /** Backups removed by cleanup, still to be removed on GitHub. */
  pendingRemoved: number;
  pendingOther: number;
  /** A GitHub sign-in is saved on this PC. */
  connected: boolean;
  github: GitHubLink | null;
  promptDismissed: boolean;
}

export const api = {
  getConfig: () => invoke<Config>("get_config"),
  setConfig: (config: Config) => invoke<void>("set_config", { config }),
  scanGames: () => invoke<GameInfo[]>("scan_games"),
  listGames: () => invoke<GameInfo[]>("list_games"),
  updateManifest: () => invoke<number>("update_manifest"),
  backupGame: (name: string) =>
    invoke<{
      fileCount: number;
      totalSize: number;
      cleanedUp: number;
      freed: number;
      cleanupWaiting: CleanupItem[];
    }>(
      "backup_game",
      { name },
    ),
  backupAll: () =>
    invoke<{
      backedUp: number;
      unchanged: number;
      failed: string[];
      cleanedUp: number;
      freed: number;
      cleanupWaiting: CleanupItem[];
    }>(
      "backup_all",
    ),
  listBackups: (name: string) => invoke<BackupInfo[]>("list_backups", { name }),
  /** `files`: stored paths to restore; omit to restore the whole backup. */
  restoreBackup: (name: string, id: string, files?: string[]) =>
    invoke<RestoreResult>("restore_backup", { name, id, files: files ?? null }),
  backupContents: (name: string, id: string) =>
    invoke<ContentEntry[]>("backup_contents", { name, id }),
  restoreHistory: (name: string) => invoke<RestoreRecord[]>("restore_history", { name }),
  /** What these settings would remove now; nothing is removed. */
  cleanupPreview: (cleanup: CleanupConfig) => invoke<CleanupItem[]>("cleanup_preview", { cleanup }),
  /**
   * Saves the settings and removes the confirmed backups. With
   * `requireOnGithub`, backups still not on GitHub are kept.
   */
  cleanupSave: (cleanup: CleanupConfig, confirmed: CleanupItem[], requireOnGithub = false) =>
    invoke<CleanupResult>("cleanup_save", { cleanup, confirmed, requireOnGithub }),
  /** Removes confirmed backups with the saved settings (held-back automatic cleanup). */
  cleanupRun: (confirmed: CleanupItem[], requireOnGithub: boolean) =>
    invoke<CleanupResult>("cleanup_run", { confirmed, requireOnGithub }),
  defaultExcludes: () => invoke<string[]>("default_excludes"),
  syncStatus: () => invoke<SyncStatus>("sync_status"),
  syncNow: () => invoke<string>("sync_now"),
  githubLoginStart: () => invoke<DeviceCode>("github_login_start"),
  githubLoginFinish: (code: DeviceCode) =>
    invoke<{ login: string; id: number }>("github_login_finish", { code }),
  githubLoginCancel: () => invoke<void>("github_login_cancel"),
  /** Whether the saved GitHub sign-in still works. */
  githubCheck: () => invoke<"ok" | "expired" | "none" | "offline">("github_check"),
  githubSetupRepo: () =>
    invoke<{ repo: RepoInfo; downloadedBackups: number }>("github_setup_repo"),
  githubDisconnect: () => invoke<void>("github_disconnect"),
  githubPromptDismiss: () => invoke<void>("github_prompt_dismiss"),
  openFolder: (path: string) => invoke<void>("open_folder", { path }),
};

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`;
}

export function formatDate(iso: string | null): string {
  if (!iso) return "never";
  return new Date(iso).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

export function timeAgo(iso: string | null): string {
  if (!iso) return "never";
  const s = (Date.now() - new Date(iso).getTime()) / 1000;
  if (s < 60) return "just now";
  const min = s / 60;
  if (min < 60) return `${Math.floor(min)} min ago`;
  const h = min / 60;
  if (h < 24) return `${Math.floor(h)} h ago`;
  const d = h / 24;
  if (d < 30) return `${Math.floor(d)} d ago`;
  const mo = d / 30;
  if (mo < 12) return `${Math.floor(mo)} mo ago`;
  return `${Math.floor(mo / 12)} y ago`;
}

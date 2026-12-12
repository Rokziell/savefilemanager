import { useCallback, useEffect, useMemo, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import {
  api,
  BackupInfo,
  CleanupConfig,
  CleanupItem,
  Config,
  formatDate,
  formatSize,
  GameInfo,
  RestoreRecord,
  SyncStatus,
  timeAgo,
} from "./api";
import Settings from "./Settings";
import RestoreDialog from "./RestoreDialog";
import GitHubConnect from "./GitHubConnect";
import { CleanupConfirm, GameCleanupSection } from "./Cleanup";
import { getVersion } from "@tauri-apps/api/app";
import type { Update } from "@tauri-apps/plugin-updater";
import { findUpdate, installUpdate } from "./updates";
import "./App.css";

type Filter = "all" | "never" | "outdated" | "backup-only";
type Toast = { msg: string; kind: "ok" | "error" } | null;

/** True if the saves changed after the newest backup (or there is no backup). */
function needsBackup(g: GameInfo): boolean {
  if (g.source === "backup-only") return false;
  if (!g.lastBackup) return true;
  return !!g.lastModified && new Date(g.lastModified) > new Date(g.lastBackup);
}

const SOURCE_LABEL: Record<string, string> = {
  manifest: "Detected",
  custom: "Added by hand",
  "backup-only": "Not on this PC",
};

export default function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [games, setGames] = useState<GameInfo[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [backups, setBackups] = useState<BackupInfo[]>([]);
  const [history, setHistory] = useState<RestoreRecord[]>([]);
  const [restoring, setRestoring] = useState<BackupInfo | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [busy, setBusy] = useState<string | null>(null);
  const [toast, setToast] = useState<Toast>(null);
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [connect, setConnect] = useState<null | "full" | "repo" | "reconnect">(null);
  /** The saved GitHub sign-in was rejected by GitHub (or went missing). */
  const [signinExpired, setSigninExpired] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  const [update, setUpdate] = useState<Update | null>(null);
  const [updateHidden, setUpdateHidden] = useState(false);
  /** null = not installing; NaN = installing, size unknown; 0..1 = progress */
  const [updateProgress, setUpdateProgress] = useState<number | null>(null);
  /**
   * Backups waiting for the user to confirm their removal: from new cleanup
   * settings, or held back from the automatic cleanup (not on GitHub yet).
   */
  const [cleanupAsk, setCleanupAsk] = useState<
    | { kind: "settings"; cleanup: CleanupConfig; items: CleanupItem[]; resolve: (saved: boolean) => void }
    | { kind: "auto"; items: CleanupItem[] }
    | null
  >(null);
  const [cleanupBusy, setCleanupBusy] = useState<string | null>(null);

  useEffect(() => {
    getVersion().then(setAppVersion).catch(() => {});
    // Quiet check on startup: being offline shouldn't bother anyone.
    findUpdate().then(setUpdate).catch(() => {});
  }, []);

  const checkForUpdates = async () => {
    try {
      const u = await findUpdate();
      setUpdate(u);
      setUpdateHidden(false);
      if (!u) notify(`You have the latest version (${appVersion}).`);
    } catch (e) {
      notify(`Couldn't check for updates: ${e}`, "error");
    }
  };

  const doUpdate = async () => {
    if (!update) return;
    setUpdateProgress(NaN);
    try {
      await installUpdate(update, (f) => setUpdateProgress(f ?? NaN));
    } catch (e) {
      setUpdateProgress(null);
      notify(`Update failed: ${e}`, "error");
    }
  };

  const showPrompt = !!sync && !sync.isRepo && !sync.connected && !sync.promptDismissed;

  const openConnect = () => setConnect(sync?.connected && !sync.isRepo ? "repo" : "full");

  /** Asks GitHub whether the saved sign-in still works (quiet when offline). */
  const checkSignin = useCallback(async () => {
    const s = await api.githubCheck().catch(() => "offline" as const);
    if (s !== "offline") setSigninExpired(s === "expired");
    return s;
  }, []);

  const notify = useCallback((msg: string, kind: "ok" | "error" = "ok") => {
    setToast({ msg, kind });
    if (kind === "ok") setTimeout(() => setToast((t) => (t?.msg === msg ? null : t)), 5000);
  }, []);

  const run = useCallback(
    async <T,>(label: string, fn: () => Promise<T>): Promise<T | undefined> => {
      setBusy(label);
      try {
        return await fn();
      } catch (e) {
        notify(String(e), "error");
        return undefined;
      } finally {
        setBusy(null);
      }
    },
    [notify],
  );

  const refreshSync = useCallback(() => api.syncStatus().then(setSync).catch(() => {}), []);

  const scan = useCallback(async () => {
    const list = await run("Scanning for save files… (first run downloads the save database)", api.scanGames);
    if (list) setGames(list);
    refreshSync();
  }, [run, refreshSync]);

  const reloadList = useCallback(async () => {
    setGames(await api.listGames());
    refreshSync();
  }, [refreshSync]);

  useEffect(() => {
    api.getConfig().then(setConfig);
    scan();
  }, [scan]);

  useEffect(() => {
    checkSignin();
  }, [checkSignin]);

  // Saves change while you play, so look again (quietly) whenever the user
  // comes back to the app window.
  useEffect(() => {
    let last = Date.now();
    const onFocus = () => {
      if (busy || Date.now() - last < 5000) return;
      last = Date.now();
      api
        .scanGames()
        .then(setGames)
        .catch(() => {});
      refreshSync();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [busy, refreshSync]);

  useEffect(() => {
    if (selected) {
      api.listBackups(selected).then(setBackups);
      api.restoreHistory(selected).then(setHistory);
    } else {
      setBackups([]);
      setHistory([]);
    }
  }, [selected, games]);

  const counts = useMemo(
    () => ({
      all: games.length,
      never: games.filter((g) => g.source !== "backup-only" && g.backupCount === 0).length,
      outdated: games.filter(needsBackup).length,
      "backup-only": games.filter((g) => g.source === "backup-only").length,
    }),
    [games],
  );

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return games.filter((g) => {
      if (q && !g.name.toLowerCase().includes(q)) return false;
      switch (filter) {
        case "never":
          return g.source !== "backup-only" && g.backupCount === 0;
        case "outdated":
          return needsBackup(g);
        case "backup-only":
          return g.source === "backup-only";
        default:
          return true;
      }
    });
  }, [games, query, filter]);

  const game = games.find((g) => g.name === selected) ?? null;

  const cleanedNote = (n: number, freed: number) =>
    n > 0 ? ` Removed ${n} old ${n === 1 ? "backup" : "backups"} (${formatSize(freed)}).` : "";

  const backupOne = async (name: string) => {
    const b = await run(`Backing up ${name}…`, () => api.backupGame(name));
    if (b) {
      notify(
        `Backed up ${name}: ${b.fileCount} files, ${formatSize(b.totalSize)}.` +
          cleanedNote(b.cleanedUp, b.freed),
      );
      await reloadList();
      if (b.cleanupWaiting.length) setCleanupAsk({ kind: "auto", items: b.cleanupWaiting });
    }
  };

  /**
   * Saves new cleanup settings. If they would remove backups right away, the
   * user sees the list first; resolves false if they cancel (nothing saved).
   */
  const saveCleanup = async (cleanup: CleanupConfig): Promise<boolean> => {
    try {
      const items = await api.cleanupPreview(cleanup);
      if (items.length === 0) {
        await api.cleanupSave(cleanup, []);
        setConfig((c) => (c ? { ...c, cleanup } : c));
        notify("Cleanup setting saved. No backups need removing right now.");
        return true;
      }
      return await new Promise<boolean>((resolve) =>
        setCleanupAsk({ kind: "settings", cleanup, items, resolve }),
      );
    } catch (e) {
      notify(String(e), "error");
      return false;
    }
  };

  /** The user confirmed the removal, optionally syncing with GitHub first. */
  const confirmCleanup = async (syncFirst: boolean) => {
    if (!cleanupAsk) return;
    if (syncFirst) {
      setCleanupBusy("Syncing with GitHub…");
      try {
        await api.syncNow();
      } catch (e) {
        // Nothing removed; the dialog stays open so the user can decide again.
        notify(`Sync failed, so no backups were removed:\n${String(e)}`, "error");
        setCleanupBusy(null);
        refreshSync();
        return;
      }
    }
    setCleanupBusy("Removing old backups…");
    try {
      const r =
        cleanupAsk.kind === "settings"
          ? await api.cleanupSave(cleanupAsk.cleanup, cleanupAsk.items, syncFirst)
          : await api.cleanupRun(cleanupAsk.items, syncFirst);
      if (cleanupAsk.kind === "settings") {
        const cleanup = cleanupAsk.cleanup;
        setConfig((c) => (c ? { ...c, cleanup } : c));
        cleanupAsk.resolve(true);
      }
      notify(
        (cleanupAsk.kind === "settings" ? "Cleanup setting saved." : "") +
          (syncFirst ? " Synced with GitHub." : "") +
          (cleanedNote(r.removed, r.freed) || " No backups removed.") +
          (r.failed.length ? ` ${r.failed.length} kept:\n${r.failed.join("\n")}` : ""),
        r.failed.length ? "error" : "ok",
      );
    } catch (e) {
      notify(String(e), "error");
      if (cleanupAsk.kind === "settings") cleanupAsk.resolve(false);
    } finally {
      setCleanupBusy(null);
      setCleanupAsk(null);
      await reloadList();
      refreshSync();
    }
  };

  const backupAll = async () => {
    const ok = await ask(
      `Back up the ${counts.outdated} games whose saves changed since their last backup (or that were never backed up)?\n\n` +
        `Games that haven't changed are skipped.`,
      {
      title: "Back up all",
      kind: "info",
    });
    if (!ok) return;
    const r = await run("Backing up every game…", api.backupAll);
    if (r) {
      const summary =
        `Backed up ${r.backedUp} games` +
        (r.unchanged ? `, skipped ${r.unchanged} unchanged since their last backup` : "") +
        "." +
        cleanedNote(r.cleanedUp, r.freed);
      if (r.cleanupWaiting.length) setCleanupAsk({ kind: "auto", items: r.cleanupWaiting });
      notify(
        r.failed.length
          ? `${summary} ${r.failed.length} failed:\n${r.failed.join("\n")}`
          : summary,
        r.failed.length ? "error" : "ok",
      );
      await reloadList();
    }
  };

  /** Opens the "choose what to restore" window for a backup. */
  const restore = (b: BackupInfo) => setRestoring(b);

  const syncNow = async () => {
    if (signinExpired) {
      setConnect("reconnect");
      return;
    }
    const msg = await run("Syncing backups with GitHub…", api.syncNow);
    if (msg) notify(msg);
    else if ((await checkSignin()) === "expired") {
      notify("GitHub didn't accept the sign-in, so nothing was uploaded. Sign in again to sync.", "error");
    }
    // A sync can download backups made on other PCs.
    await reloadList();
  };

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <img src="/icon.svg" alt="" width={28} height={28} />
          <div>
            <h1>SaveFileManager</h1>
            {config && (
              <button className="link mono" onClick={() => api.openFolder(config.backupRoot)}>
                {config.backupRoot}
              </button>
            )}
          </div>
        </div>
        <div className="actions">
          <button onClick={scan} disabled={!!busy}>
            Rescan
          </button>
          <button onClick={backupAll} disabled={!!busy || counts.all === 0}>
            Back up all
          </button>
          {sync?.isRepo ? (
            <button
              onClick={syncNow}
              disabled={!!busy}
              title={
                sync.pendingChanges === 0
                  ? "Everything is uploaded"
                  : [
                      sync.pendingBackups > 0 &&
                        `${sync.pendingBackups} new ${sync.pendingBackups === 1 ? "backup" : "backups"}`,
                      sync.pendingRemoved > 0 &&
                        `${sync.pendingRemoved} removed ${sync.pendingRemoved === 1 ? "backup" : "backups"}`,
                      sync.pendingOther > 0 &&
                        `${sync.pendingOther} other ${sync.pendingOther === 1 ? "change" : "changes"}`,
                    ]
                      .filter(Boolean)
                      .join(" and ") + " to upload"
              }
            >
              Sync to GitHub
              {sync.pendingChanges > 0 && <span className="badge">{sync.pendingChanges}</span>}
            </button>
          ) : (
            <button onClick={openConnect} disabled={!!busy || !sync}>
              Connect GitHub
            </button>
          )}
          <button className="ghost" onClick={() => setSettingsOpen(true)} disabled={!config}>
            Settings
          </button>
        </div>
      </header>

      {update && !updateHidden && (
        <div className="prompt-banner update-banner">
          {updateProgress === null ? (
            <>
              <span>
                <strong>SaveFileManager {update.version} is available.</strong> You have{" "}
                {appVersion}. The app restarts after updating.
              </span>
              <button className="primary small" onClick={doUpdate} disabled={!!busy}>
                Update now
              </button>
              <button className="ghost small" onClick={() => setUpdateHidden(true)}>
                Later
              </button>
            </>
          ) : (
            <>
              <span className="spinner" />
              <span>
                Updating to {update.version}…
                {Number.isNaN(updateProgress) ? "" : ` ${Math.round(updateProgress * 100)}%`}
              </span>
            </>
          )}
        </div>
      )}

      {signinExpired && sync?.isRepo && !connect && (
        <div className="prompt-banner">
          <span>
            <strong>GitHub sign-in expired.</strong> Your backups are safe on this PC
            {sync.pendingChanges > 0 ? " and waiting to upload" : ""}. Sign in again to keep
            syncing.
          </span>
          <button className="primary small" onClick={() => setConnect("reconnect")} disabled={!!busy}>
            Sign in again
          </button>
        </div>
      )}

      {showPrompt && (
        <div className="prompt-banner">
          <span>
            <strong>Keep your saves safe off this PC.</strong> Connect GitHub and every backup is
            also stored in a private repo on your account, ready to restore on any PC.
          </span>
          <button className="primary small" onClick={() => setConnect("full")}>
            Connect GitHub
          </button>
          <button
            className="ghost small"
            onClick={async () => {
              await api.githubPromptDismiss().catch(() => {});
              refreshSync();
            }}
          >
            Not now
          </button>
        </div>
      )}

      <div className="body">
        <aside className="sidebar">
          <input
            className="search"
            placeholder={`Search ${games.length} games…`}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <div className="filters">
            {(
              [
                ["all", "All"],
                ["outdated", "Needs backup"],
                ["never", "Never backed up"],
                ["backup-only", "Not on this PC"],
              ] as [Filter, string][]
            ).map(([f, label]) => (
              <button
                key={f}
                className={`chip ${filter === f ? "active" : ""}`}
                onClick={() => setFilter(f)}
              >
                {label} <span className="count">{counts[f]}</span>
              </button>
            ))}
          </div>
          <ul className="game-list">
            {visible.map((g) => (
              <li key={g.name}>
                <button
                  className={`game-row ${selected === g.name ? "selected" : ""}`}
                  onClick={() => setSelected(g.name)}
                >
                  <span className={`dot ${g.source === "backup-only" ? "gone" : needsBackup(g) ? "stale" : "fresh"}`} />
                  <span className="game-name">{g.name}</span>
                  <span className="game-meta">
                    {g.source === "backup-only" ? `${g.backupCount} backups` : formatSize(g.totalSize)}
                  </span>
                </button>
              </li>
            ))}
            {visible.length === 0 && !busy && <li className="empty">No games match.</li>}
          </ul>
        </aside>

        <main className="detail">
          {!game ? (
            <div className="placeholder">
              <h2>{games.length ? "Pick a game" : busy ? "Scanning…" : "No saves found yet"}</h2>
              <p>
                {games.length
                  ? `${counts.all} games with saves found. ${counts.outdated} need a backup.`
                  : "Rescan, or add games by hand in Settings."}
              </p>
            </div>
          ) : (
            <>
              <div className="detail-head">
                <div>
                  <h2>{game.name}</h2>
                  <div className="tags">
                    <span className="tag">{SOURCE_LABEL[game.source]}</span>
                    {game.steamId && <span className="tag">Steam {game.steamId}</span>}
                    {needsBackup(game) && <span className="tag warn">Needs backup</span>}
                  </div>
                </div>
                {game.source !== "backup-only" && (
                  <button className="primary" onClick={() => backupOne(game.name)} disabled={!!busy}>
                    Back up now
                  </button>
                )}
              </div>

              {game.source !== "backup-only" && (
                <div className="stats">
                  <div>
                    <span className="stat-label">Files</span>
                    <span className="stat-value">{game.fileCount}</span>
                  </div>
                  <div>
                    <span className="stat-label">Size</span>
                    <span className="stat-value">{formatSize(game.totalSize)}</span>
                  </div>
                  <div>
                    <span className="stat-label">Last played</span>
                    <span className="stat-value" title={formatDate(game.lastModified)}>
                      {timeAgo(game.lastModified)}
                    </span>
                  </div>
                  <div>
                    <span className="stat-label">Last backup</span>
                    <span className="stat-value" title={formatDate(game.lastBackup)}>
                      {timeAgo(game.lastBackup)}
                    </span>
                  </div>
                </div>
              )}

              {game.savePaths.length > 0 && (
                <section>
                  <h3>Save locations</h3>
                  <ul className="paths">
                    {game.savePaths.map((p) => (
                      <li key={p}>
                        <button className="link mono" onClick={() => api.openFolder(p)} title="Open in Explorer">
                          {p}
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              )}

              <section>
                <h3>Backups</h3>
                {backups.length === 0 ? (
                  <p className="dim">No backups yet.</p>
                ) : (
                  <table className="backups">
                    <thead>
                      <tr>
                        <th>Date</th>
                        <th>Type</th>
                        <th>Files</th>
                        <th>Size</th>
                        <th />
                      </tr>
                    </thead>
                    <tbody>
                      {backups.map((b) => (
                        <tr key={b.id}>
                          <td>{formatDate(b.created)}</td>
                          <td>
                            <span className={`tag ${b.reason === "pre-restore" ? "muted" : ""}`}>
                              {b.reason === "pre-restore" ? "Before restore" : "Backup"}
                            </span>
                          </td>
                          <td>{b.fileCount}</td>
                          <td>{formatSize(b.totalSize)}</td>
                          <td className="right">
                            <button className="small" onClick={() => restore(b)} disabled={!!busy}>
                              Restore
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </section>

              {config && backups.length > 0 && (
                <GameCleanupSection game={game.name} cleanup={config.cleanup} onSave={saveCleanup} />
              )}

              {history.length > 0 && (
                <section>
                  <h3>Restore history</h3>
                  <ul className="history">
                    {history.slice(0, 5).map((h) => (
                      <li key={h.at}>
                        <span>{formatDate(h.at)}</span>
                        <span>
                          Restored the {formatDate(h.backupCreated)} backup ·{" "}
                          {h.partial ? `${h.files} chosen files` : `all ${h.files} files`}
                        </span>
                        <span className={`tag ${h.verified ? "ok" : "warn"}`}>
                          {h.verified ? "✓ Verified" : "⚠ Didn't match"}
                        </span>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
            </>
          )}
        </main>
      </div>

      {(busy || toast) && (
        <div className={`statusbar ${toast?.kind === "error" && !busy ? "error" : ""}`}>
          {busy ? (
            <>
              <span className="spinner" /> {busy}
            </>
          ) : (
            <>
              <span className="toast-msg">{toast?.msg}</span>
              <button className="ghost small" onClick={() => setToast(null)}>
                Dismiss
              </button>
            </>
          )}
        </div>
      )}

      {settingsOpen && config && (
        <Settings
          config={config}
          sync={sync}
          appVersion={appVersion}
          onCheckUpdates={checkForUpdates}
          onSaveCleanup={saveCleanup}
          onConnectGitHub={openConnect}
          onDisconnected={() => {
            notify("Disconnected from GitHub. Your repo and backups are unchanged.");
            refreshSync();
          }}
          notify={notify}
          onClose={() => setSettingsOpen(false)}
          onSaved={(c) => {
            setConfig(c);
            setSettingsOpen(false);
            scan();
          }}
        />
      )}

      {restoring && game && (
        <RestoreDialog
          game={game.name}
          cloud={game.cloud}
          backup={restoring}
          onClose={(restored) => {
            setRestoring(null);
            if (restored) scan();
          }}
        />
      )}

      {cleanupAsk && (
        <CleanupConfirm
          items={cleanupAsk.items}
          auto={cleanupAsk.kind === "auto"}
          busy={cleanupBusy}
          onRemove={confirmCleanup}
          onCancel={() => {
            if (cleanupAsk.kind === "settings") cleanupAsk.resolve(false);
            setCleanupAsk(null);
          }}
        />
      )}

      {connect && (
        <GitHubConnect
          repoOnly={connect === "repo"}
          reconnect={connect === "reconnect"}
          onClose={async (changed) => {
            const wasReconnect = connect === "reconnect";
            setConnect(null);
            const s = await checkSignin();
            if (wasReconnect && changed && s === "ok") {
              // Upload what was made while signed out.
              const msg = await run("Syncing backups with GitHub…", api.syncNow);
              if (msg) notify(msg);
            }
            if (changed) {
              api.getConfig().then(setConfig);
              reloadList();
            }
            refreshSync();
          }}
        />
      )}
    </div>
  );
}

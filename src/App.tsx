import { useCallback, useEffect, useMemo, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import {
  api,
  BackupInfo,
  Config,
  formatDate,
  formatSize,
  GameInfo,
  SyncStatus,
  timeAgo,
} from "./api";
import Settings from "./Settings";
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
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [busy, setBusy] = useState<string | null>(null);
  const [toast, setToast] = useState<Toast>(null);
  const [sync, setSync] = useState<SyncStatus | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);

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
    if (selected) api.listBackups(selected).then(setBackups);
    else setBackups([]);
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

  const backupOne = async (name: string) => {
    const b = await run(`Backing up ${name}…`, () => api.backupGame(name));
    if (b) {
      notify(`Backed up ${name}: ${b.fileCount} files, ${formatSize(b.totalSize)}.`);
      await reloadList();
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
        ".";
      notify(
        r.failed.length
          ? `${summary} ${r.failed.length} failed:\n${r.failed.join("\n")}`
          : summary,
        r.failed.length ? "error" : "ok",
      );
      await reloadList();
    }
  };

  const restore = async (b: BackupInfo) => {
    if (!game) return;
    const ok = await ask(
      `Restore the backup of "${game.name}" from ${formatDate(b.created)}?\n\n` +
        `This copies ${b.fileCount} files back to their original locations, overwriting the current versions. ` +
        `A safety backup of the files being overwritten is made first.\n\nClose the game before restoring.`,
      { title: "Restore backup", kind: "warning", okLabel: "Restore", cancelLabel: "Cancel" },
    );
    if (!ok) return;
    const r = await run(`Restoring ${game.name}…`, () => api.restoreBackup(game.name, b.id));
    if (r) {
      notify(
        `Restored ${r.restoredFiles} files.` +
          (r.safetyBackup ? ` Previous files saved as backup ${r.safetyBackup}.` : ""),
      );
      await scan();
    }
  };

  const syncNow = async () => {
    const msg = await run("Syncing backups to GitHub…", api.syncNow);
    if (msg) notify(msg);
    refreshSync();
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
          <button
            onClick={syncNow}
            disabled={!!busy || !sync?.isRepo}
            title={sync?.isRepo ? sync.remote ?? "" : "The backup folder isn't a git repo yet"}
          >
            Sync to GitHub
            {sync?.isRepo && sync.pendingChanges > 0 && <span className="badge">{sync.pendingChanges}</span>}
          </button>
          <button className="ghost" onClick={() => setSettingsOpen(true)} disabled={!config}>
            Settings
          </button>
        </div>
      </header>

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
          notify={notify}
          onClose={() => setSettingsOpen(false)}
          onSaved={(c) => {
            setConfig(c);
            setSettingsOpen(false);
            scan();
          }}
        />
      )}
    </div>
  );
}

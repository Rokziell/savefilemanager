import { useEffect, useMemo, useRef, useState } from "react";
import { api, BackupInfo, ContentEntry, formatDate, formatSize, RestoreResult } from "./api";

/** A folder in the backup, built from the files' stored paths. */
interface Folder {
  name: string;
  path: string;
  folders: Folder[];
  files: ContentEntry[];
  /** Every file below this folder (stored paths). */
  all: string[];
  size: number;
  newest: string | null;
}

const LAUNCHER_CLOUD: Record<string, string> = {
  steam: "Steam Cloud",
  gog: "GOG Galaxy",
  epic: "Epic Games",
  origin: "EA app",
  uplay: "Ubisoft Connect",
};

function fileName(e: ContentEntry) {
  return e.stored.split("/").pop() ?? e.stored;
}

function buildTree(entries: ContentEntry[]): Folder {
  const root: Folder = { name: "", path: "", folders: [], files: [], all: [], size: 0, newest: null };
  for (const e of entries) {
    const parts = e.stored.replace(/^files\//, "").split("/");
    let node = root;
    for (const part of parts.slice(0, -1)) {
      let next = node.folders.find((f) => f.name === part);
      if (!next) {
        next = { name: part, path: `${node.path}/${part}`, folders: [], files: [], all: [], size: 0, newest: null };
        node.folders.push(next);
      }
      node = next;
    }
    node.files.push(e);
  }
  const finish = (n: Folder): Folder => {
    n.folders = n.folders.map(finish);
    // "A/B/C" instead of three nested folders that each hold only one folder.
    while (n.files.length === 0 && n.folders.length === 1 && n.path !== "") {
      const only = n.folders[0];
      n = { ...only, name: `${n.name}/${only.name}` };
    }
    n.all = [...n.files.map((f) => f.stored), ...n.folders.flatMap((f) => f.all)];
    n.size = n.files.reduce((s, f) => s + f.size, 0) + n.folders.reduce((s, f) => s + f.size, 0);
    const dates = [...n.files.map((f) => f.modified), ...n.folders.map((f) => f.newest)].filter(
      (d): d is string => !!d,
    );
    n.newest = dates.length ? dates.reduce((a, b) => (a > b ? a : b)) : null;
    // Newest saves first.
    n.folders.sort((a, b) => (b.newest ?? "").localeCompare(a.newest ?? ""));
    n.files.sort((a, b) => fileName(a).localeCompare(fileName(b)));
    return n;
  };
  return finish(root);
}

function Check({ state, onChange }: { state: "on" | "off" | "some"; onChange: () => void }) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.indeterminate = state === "some";
  }, [state]);
  return (
    <input
      ref={ref}
      type="checkbox"
      className="tree-check"
      checked={state === "on"}
      onChange={onChange}
      onClick={(e) => e.stopPropagation()}
    />
  );
}

interface Props {
  game: string;
  cloud: string[];
  backup: BackupInfo;
  onClose: (restored: boolean) => void;
}

export default function RestoreDialog({ game, cloud, backup, onClose }: Props) {
  const [entries, setEntries] = useState<ContentEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<RestoreResult | null>(null);

  useEffect(() => {
    api
      .backupContents(game, backup.id)
      .then((list) => {
        setEntries(list);
        setSelected(new Set(list.map((e) => e.stored)));
      })
      .catch((e) => setError(String(e)));
  }, [game, backup.id]);

  const tree = useMemo(() => (entries ? buildTree(entries) : null), [entries]);

  // Folders that contain other folders start open; single saves start closed.
  useEffect(() => {
    if (!tree) return;
    const o = new Set<string>();
    const walk = (n: Folder) => {
      if (n.folders.length) o.add(n.path);
      n.folders.forEach(walk);
    };
    walk(tree);
    setOpen(o);
  }, [tree]);

  const stateOf = (paths: string[]): "on" | "off" | "some" => {
    const n = paths.filter((p) => selected.has(p)).length;
    return n === 0 ? "off" : n === paths.length ? "on" : "some";
  };

  const toggle = (paths: string[]) => {
    const next = new Set(selected);
    if (stateOf(paths) === "on") paths.forEach((p) => next.delete(p));
    else paths.forEach((p) => next.add(p));
    setSelected(next);
  };

  const toggleOpen = (path: string) => {
    const next = new Set(open);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setOpen(next);
  };

  const chosen = entries?.filter((e) => selected.has(e.stored)) ?? [];
  const chosenSize = chosen.reduce((s, e) => s + e.size, 0);
  const everything = !!entries && chosen.length === entries.length;

  const restore = async () => {
    setBusy(true);
    setError(null);
    try {
      setResult(await api.restoreBackup(game, backup.id, everything ? undefined : chosen.map((e) => e.stored)));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const renderFolder = (n: Folder, depth: number) => (
    <li key={n.path}>
      <div className="tree-row" style={{ paddingLeft: depth * 18 }} onClick={() => toggleOpen(n.path)}>
        <span className="chevron">{open.has(n.path) ? "▾" : "▸"}</span>
        <Check state={stateOf(n.all)} onChange={() => toggle(n.all)} />
        <span className="tree-name" title={n.name}>
          📁 {n.name}
        </span>
        <span className="tree-meta">
          {n.all.length} {n.all.length === 1 ? "file" : "files"} · {formatSize(n.size)}
          {n.newest && ` · ${formatDate(n.newest)}`}
        </span>
      </div>
      {open.has(n.path) && (
        <ul>
          {n.folders.map((f) => renderFolder(f, depth + 1))}
          {n.files.map((f) => (
            <li key={f.stored}>
              <div
                className="tree-row file"
                style={{ paddingLeft: (depth + 1) * 18 + 18 }}
                onClick={() => toggle([f.stored])}
                title={f.original}
              >
                <Check state={selected.has(f.stored) ? "on" : "off"} onChange={() => toggle([f.stored])} />
                <span className="tree-name">{fileName(f)}</span>
                <span className="tree-meta">
                  {formatSize(f.size)}
                  {f.modified && ` · ${formatDate(f.modified)}`}
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}
    </li>
  );

  const clouds = cloud.map((c) => LAUNCHER_CLOUD[c] ?? c);

  return (
    <div className="modal-backdrop">
      <div className="modal restore" onClick={(e) => e.stopPropagation()}>
        <header className="modal-head">
          <div>
            <h2>Restore {game}</h2>
            <p className="hint">
              Backup from {formatDate(backup.created)}. Tick what you want back; everything else stays
              as it is now.
            </p>
          </div>
          <button className="ghost" onClick={() => onClose(!!result)} aria-label="Close">
            ✕
          </button>
        </header>

        {result ? (
          <div className="restore-result">
            {result.mismatched.length === 0 ? (
              <p className="connect-ok">
                ✓ Restored {result.restoredFiles} {result.restoredFiles === 1 ? "file" : "files"}, all
                verified: every file now matches the backup.
              </p>
            ) : (
              <>
                <p className="connect-error">
                  Restored {result.restoredFiles} files, but {result.mismatched.length} don't match the
                  backup (something may have changed them right away, e.g. the game or a cloud sync):
                  {"\n" + result.mismatched.join("\n")}
                </p>
              </>
            )}
            {result.safetyBackup && (
              <p className="hint">
                The files you had before are kept in the "Before restore" backup{" "}
                {result.safetyBackup}, in case you want them back.
              </p>
            )}
          </div>
        ) : (
          <>
            <div className="warnings">
              <p>⚠ Close the game before restoring, or it may overwrite the restored files.</p>
              {clouds.length > 0 && (
                <p>
                  ☁ This game's saves also sync with <strong>{clouds.join(" and ")}</strong>. When the game
                  starts, the launcher may replace restored files with its cloud copy. If it reports a
                  cloud conflict, choose the <strong>local</strong> files.
                </p>
              )}
            </div>

            {error && <p className="connect-error">{error}</p>}

            {!entries && !error && (
              <p className="connect-status">
                <span className="spinner" /> Reading backup…
              </p>
            )}

            {tree && (
              <>
                <div className="tree-tools">
                  <button className="small" onClick={() => setSelected(new Set(entries!.map((e) => e.stored)))}>
                    Select all
                  </button>
                  <button className="small" onClick={() => setSelected(new Set())}>
                    Select none
                  </button>
                </div>
                <ul className="tree">
                  {tree.folders.map((f) => renderFolder(f, 0))}
                  {tree.files.map((f) => (
                    <li key={f.stored}>
                      <div className="tree-row file" onClick={() => toggle([f.stored])} title={f.original}>
                        <Check state={selected.has(f.stored) ? "on" : "off"} onChange={() => toggle([f.stored])} />
                        <span className="tree-name">{fileName(f)}</span>
                        <span className="tree-meta">{formatSize(f.size)}</span>
                      </div>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </>
        )}

        <footer className="modal-foot">
          {result ? (
            <button className="primary" onClick={() => onClose(true)}>
              Done
            </button>
          ) : (
            <>
              <span className="foot-summary">
                {entries && `${chosen.length} of ${entries.length} files · ${formatSize(chosenSize)}`}
              </span>
              <button className="ghost" onClick={() => onClose(false)} disabled={busy}>
                Cancel
              </button>
              <button className="primary" onClick={restore} disabled={busy || chosen.length === 0}>
                {busy ? "Restoring…" : everything ? "Restore everything" : `Restore ${chosen.length} files`}
              </button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}

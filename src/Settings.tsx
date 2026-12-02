import { useState } from "react";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, CleanupConfig, Config, SyncStatus } from "./api";
import { describeRule, RuleEditor } from "./Cleanup";

interface Props {
  config: Config;
  sync: SyncStatus | null;
  appVersion: string;
  onCheckUpdates: () => Promise<void>;
  /** Previews, asks, saves. Resolves false if the user cancelled. */
  onSaveCleanup: (cleanup: CleanupConfig) => Promise<boolean>;
  onClose: () => void;
  onSaved: (config: Config) => void;
  onConnectGitHub: () => void;
  onDisconnected: () => void;
  notify: (msg: string, kind?: "ok" | "error") => void;
}

async function pickFolder(title: string): Promise<string | null> {
  const picked = await open({ directory: true, multiple: false, title });
  return typeof picked === "string" ? picked : null;
}

export default function Settings({
  config,
  sync,
  appVersion,
  onCheckUpdates,
  onSaveCleanup,
  onClose,
  onSaved,
  onConnectGitHub,
  onDisconnected,
  notify,
}: Props) {
  const [draft, setDraft] = useState<Config>(structuredClone(config));
  const [newGameName, setNewGameName] = useState("");
  const [newGamePath, setNewGamePath] = useState("");
  const [updating, setUpdating] = useState(false);
  const [checking, setChecking] = useState(false);

  const save = async () => {
    const cleaned = {
      ...draft,
      excludePatterns: draft.excludePatterns.map((p) => p.trim()).filter(Boolean),
    };
    try {
      // Cleanup settings first: if they would remove backups the user is asked,
      // and cancelling there leaves Settings open with nothing saved.
      if (JSON.stringify(draft.cleanup) !== JSON.stringify(config.cleanup)) {
        if (!(await onSaveCleanup(draft.cleanup))) return;
      }
      await api.setConfig(cleaned);
      onSaved(cleaned);
    } catch (e) {
      notify(String(e), "error");
    }
  };

  const addCustomGame = () => {
    const name = newGameName.trim();
    if (!name || !newGamePath) return;
    const existing = draft.customGames.find((g) => g.name === name);
    const customGames = existing
      ? draft.customGames.map((g) =>
          g.name === name ? { ...g, paths: [...new Set([...g.paths, newGamePath])] } : g,
        )
      : [...draft.customGames, { name, paths: [newGamePath] }];
    setDraft({ ...draft, customGames });
    setNewGameName("");
    setNewGamePath("");
  };

  const updateManifest = async () => {
    setUpdating(true);
    try {
      const n = await api.updateManifest();
      notify(`Save-location database updated: ${n.toLocaleString()} games.`);
    } catch (e) {
      notify(String(e), "error");
    } finally {
      setUpdating(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <header className="modal-head">
          <h2>Settings</h2>
          <button className="ghost" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </header>

        <section>
          <h3>Backup folder</h3>
          <p className="hint">
            Every backup is copied here. Make it a clone of your private saves repo to sync it to
            GitHub.
          </p>
          <div className="row">
            <input
              value={draft.backupRoot}
              onChange={(e) => setDraft({ ...draft, backupRoot: e.target.value })}
            />
            <button
              onClick={async () => {
                const p = await pickFolder("Choose backup folder");
                if (p) setDraft({ ...draft, backupRoot: p });
              }}
            >
              Browse…
            </button>
          </div>
        </section>

        <section>
          <h3>GitHub sync</h3>
          {sync?.connected && sync.github ? (
            <>
              <p className="hint">
                Signed in as <strong>@{sync.github.login}</strong>
                {sync.github.repo && sync.github.repoUrl && (
                  <>
                    {" "}
                    · backups go to{" "}
                    <button className="link" onClick={() => openUrl(sync.github!.repoUrl!)}>
                      {sync.github.repo}
                    </button>
                  </>
                )}
              </p>
              <div className="row">
                {!sync.github.repo && (
                  <button className="primary" onClick={onConnectGitHub}>
                    Set up repo
                  </button>
                )}
                <button
                  onClick={async () => {
                    const ok = await ask(
                      "Sign out of GitHub on this PC?\n\nYour game-saves repo and all backups stay as they are. You can connect again anytime.",
                      { title: "Disconnect GitHub", kind: "warning", okLabel: "Disconnect" },
                    );
                    if (!ok) return;
                    try {
                      await api.githubDisconnect();
                      onDisconnected();
                    } catch (e) {
                      notify(String(e), "error");
                    }
                  }}
                >
                  Disconnect
                </button>
              </div>
            </>
          ) : (
            <>
              <p className="hint">
                {sync?.isRepo
                  ? `The backup folder syncs to ${sync.remote ?? "a git remote"} using this PC's Git sign-in. Connect GitHub to sign in from the app instead.`
                  : "Keep a copy of every backup in a private repo on your GitHub account, and restore them on any PC."}
              </p>
              <button className="primary" onClick={onConnectGitHub}>
                Connect GitHub
              </button>
            </>
          )}
        </section>

        <section>
          <h3>Old backups</h3>
          <p className="hint">
            Remove old backups automatically after each new one. The newest backup of a game is
            always kept. Games can have their own setting (open the game, "Old backups").
          </p>
          <label className="check">
            <input
              type="checkbox"
              checked={draft.cleanup.enabled}
              onChange={(e) => setDraft({ ...draft, cleanup: { ...draft.cleanup, enabled: e.target.checked } })}
            />
            Automatically remove old backups
          </label>
          <RuleEditor
            rule={draft.cleanup.rule}
            disabled={!draft.cleanup.enabled}
            onChange={(rule) => setDraft({ ...draft, cleanup: { ...draft.cleanup, rule } })}
          />
          {Object.keys(draft.cleanup.games).length > 0 && (
            <>
              <p className="hint">Games with their own setting:</p>
              <ul className="plain-list">
                {Object.entries(draft.cleanup.games).map(([name, g]) => (
                  <li key={name}>
                    <div>
                      <strong>{name}</strong>
                      <div className="dim">
                        {g.mode === "off" ? "Keep every backup" : describeRule(g)}
                      </div>
                    </div>
                    <button
                      className="ghost small"
                      onClick={() => {
                        const games = { ...draft.cleanup.games };
                        delete games[name];
                        setDraft({ ...draft, cleanup: { ...draft.cleanup, games } });
                      }}
                    >
                      Use default
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </section>

        <section>
          <h3>Extra game install folders</h3>
          <p className="hint">
            Steam, Epic and GOG are found automatically. Add other folders that hold installed
            games (one game per subfolder), e.g. <code>C:\XboxGames</code> or <code>D:\Games</code>.
          </p>
          <ul className="plain-list">
            {draft.extraGameRoots.map((r) => (
              <li key={r}>
                <span className="mono">{r}</span>
                <button
                  className="ghost small"
                  onClick={() =>
                    setDraft({ ...draft, extraGameRoots: draft.extraGameRoots.filter((x) => x !== r) })
                  }
                >
                  Remove
                </button>
              </li>
            ))}
          </ul>
          <button
            onClick={async () => {
              const p = await pickFolder("Choose a folder that contains games");
              if (p && !draft.extraGameRoots.includes(p))
                setDraft({ ...draft, extraGameRoots: [...draft.extraGameRoots, p] });
            }}
          >
            Add folder…
          </button>
        </section>

        <section>
          <h3>Games added by hand</h3>
          <p className="hint">
            For games the scanner doesn't find, like emulators. Point to the folder with the
            saves.
          </p>
          <ul className="plain-list">
            {draft.customGames.map((g) => (
              <li key={g.name}>
                <div>
                  <strong>{g.name}</strong>
                  {g.paths.map((p) => (
                    <div key={p} className="mono dim">
                      {p}
                    </div>
                  ))}
                </div>
                <button
                  className="ghost small"
                  onClick={() =>
                    setDraft({
                      ...draft,
                      customGames: draft.customGames.filter((x) => x.name !== g.name),
                    })
                  }
                >
                  Remove
                </button>
              </li>
            ))}
          </ul>
          <div className="row">
            <input
              placeholder="Game name"
              value={newGameName}
              onChange={(e) => setNewGameName(e.target.value)}
            />
            <button
              onClick={async () => {
                const p = await pickFolder("Choose the save folder");
                if (p) setNewGamePath(p);
              }}
            >
              {newGamePath ? "Change folder…" : "Choose save folder…"}
            </button>
            <button className="primary" disabled={!newGameName.trim() || !newGamePath} onClick={addCustomGame}>
              Add
            </button>
          </div>
          {newGamePath && <div className="mono dim">{newGamePath}</div>}
        </section>

        <section>
          <h3>Skip these files</h3>
          <p className="hint">
            Logs, caches and crash dumps that aren't saves. One pattern per line, matched against
            the full path (<code>**</code> = any folders, <code>*</code> = any characters, case
            doesn't matter).
          </p>
          <textarea
            className="mono"
            rows={8}
            spellCheck={false}
            value={draft.excludePatterns.join("\n")}
            onChange={(e) => setDraft({ ...draft, excludePatterns: e.target.value.split("\n") })}
          />
          <button
            className="small"
            onClick={async () => setDraft({ ...draft, excludePatterns: await api.defaultExcludes() })}
          >
            Reset to defaults
          </button>
        </section>

        <section>
          <h3>Save-location database</h3>
          <p className="hint">
            Save locations come from the community-maintained Ludusavi manifest. Update it to pick
            up newly added games.
          </p>
          <button onClick={updateManifest} disabled={updating}>
            {updating ? "Updating…" : "Update database"}
          </button>
        </section>

        <section>
          <h3>App updates</h3>
          <p className="hint">
            You have version {appVersion || "…"}. The app checks for updates each time it starts.
          </p>
          <button
            disabled={checking}
            onClick={async () => {
              setChecking(true);
              await onCheckUpdates();
              setChecking(false);
            }}
          >
            {checking ? "Checking…" : "Check for updates"}
          </button>
        </section>

        <footer className="modal-foot">
          <button className="ghost" onClick={onClose}>
            Cancel
          </button>
          <button className="primary" onClick={save}>
            Save and rescan
          </button>
        </footer>
      </div>
    </div>
  );
}

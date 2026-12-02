import { useEffect, useState } from "react";
import { CleanupConfig, CleanupItem, CleanupRule, formatDate, formatSize } from "./api";

export const DEFAULT_RULE: CleanupRule = { keepLatest: 10, keepWeekly: 8, keepSafetyDays: 30 };

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** "Keep the newest 10, one a week for 8 weeks, safety backups 30 days". */
export function describeRule(r: CleanupRule): string {
  return [
    `keep the newest ${r.keepLatest}`,
    r.keepWeekly > 0 && `one a week for ${plural(r.keepWeekly, "week", "weeks")}`,
    `"Before restore" backups for ${plural(r.keepSafetyDays, "day", "days")}`,
  ]
    .filter(Boolean)
    .join(", ");
}

function NumberField({ value, min, onChange }: { value: number; min: number; onChange: (n: number) => void }) {
  return (
    <input
      type="number"
      className="num"
      min={min}
      max={999}
      value={value}
      onChange={(e) => {
        const n = Math.floor(Number(e.target.value));
        onChange(Number.isFinite(n) ? Math.min(999, Math.max(min, n)) : min);
      }}
    />
  );
}

export function RuleEditor({
  rule,
  onChange,
  disabled,
}: {
  rule: CleanupRule;
  onChange: (r: CleanupRule) => void;
  disabled?: boolean;
}) {
  return (
    <fieldset className="rule" disabled={disabled}>
      <label>
        Keep the newest <NumberField value={rule.keepLatest} min={1} onChange={(n) => onChange({ ...rule, keepLatest: n })} />{" "}
        backups
      </label>
      <label>
        Also keep one backup per week for the last{" "}
        <NumberField value={rule.keepWeekly} min={0} onChange={(n) => onChange({ ...rule, keepWeekly: n })} /> weeks
      </label>
      <label>
        Keep "Before restore" safety backups for{" "}
        <NumberField value={rule.keepSafetyDays} min={0} onChange={(n) => onChange({ ...rule, keepSafetyDays: n })} />{" "}
        days
      </label>
    </fieldset>
  );
}

/**
 * Lists the backups a cleanup would remove and asks before removing them.
 * Warns about backups that aren't on GitHub yet and offers to sync first.
 */
export function CleanupConfirm({
  items,
  auto,
  busy,
  onRemove,
  onCancel,
}: {
  items: CleanupItem[];
  /** Held back from the automatic cleanup after a backup (vs. a settings change). */
  auto: boolean;
  /** null = not busy; otherwise what is happening. */
  busy: string | null;
  onRemove: (syncFirst: boolean) => void;
  onCancel: () => void;
}) {
  const byGame = new Map<string, CleanupItem[]>();
  for (const i of items) byGame.set(i.game, [...(byGame.get(i.game) ?? []), i]);
  const total = items.reduce((s, i) => s + i.totalSize, 0);
  const notSynced = items.filter((i) => i.onGithub === false).length;
  const noGitHub = items.every((i) => i.onGithub === null);
  const n = plural(items.length, "backup", "backups");

  return (
    <div className="modal-backdrop">
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <header className="modal-head">
          <div>
            <h2>{auto ? `${plural(items.length, "old backup", "old backups")} waiting to be removed` : `Remove ${plural(items.length, "old backup", "old backups")}?`}</h2>
            <p className="hint">
              {auto
                ? "Your cleanup rule would remove these backups, but some aren't on GitHub yet, so nothing was removed. "
                : "With the new setting, these backups would be removed now. "}
              That frees about <strong>{formatSize(total)}</strong>. The newest backup of every game
              is always kept.
            </p>
          </div>
        </header>

        <div className="warnings">
          {notSynced > 0 && (
            <p>
              ⚠ <strong>{plural(notSynced, "backup isn't", "backups aren't")} on GitHub yet</strong>{" "}
              (marked below). Removing {notSynced === 1 ? "it" : "them"} now deletes{" "}
              {notSynced === 1 ? "it" : "them"} for good. Sync first to keep a copy on GitHub.
            </p>
          )}
          {noGitHub && (
            <p>
              ⚠ GitHub sync isn't set up, so these backups exist only on this PC. Removing them
              deletes them for good.
            </p>
          )}
          {!noGitHub && notSynced === 0 && (
            <p>
              ✓ All of them are on GitHub. The next sync removes them there too (Git history keeps
              them).
            </p>
          )}
        </div>

        <div className="cleanup-list">
          {[...byGame].map(([game, list]) => (
            <section key={game}>
              <h3>
                {game}{" "}
                <span className="dim">
                  · {plural(list.length, "backup", "backups")} ·{" "}
                  {formatSize(list.reduce((s, i) => s + i.totalSize, 0))}
                </span>
              </h3>
              <ul className="plain-list">
                {list.map((i) => (
                  <li key={i.id}>
                    <span>{formatDate(i.created)}</span>
                    <span className={`tag ${i.reason === "pre-restore" ? "muted" : ""}`}>
                      {i.reason === "pre-restore" ? "Before restore" : "Backup"}
                    </span>
                    <span className="dim">{formatSize(i.totalSize)}</span>
                    {i.onGithub === false && <span className="tag warn">Not on GitHub</span>}
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </div>

        <footer className="modal-foot">
          {busy && (
            <span className="foot-summary">
              <span className="spinner" /> {busy}
            </span>
          )}
          <button className="ghost" onClick={onCancel} disabled={!!busy}>
            {auto ? "Not now" : "Cancel"}
          </button>
          {notSynced > 0 ? (
            <>
              <button onClick={() => onRemove(false)} disabled={!!busy}>
                Remove without syncing
              </button>
              <button className="primary" onClick={() => onRemove(true)} disabled={!!busy}>
                Sync, then remove
              </button>
            </>
          ) : (
            <button className="primary" onClick={() => onRemove(false)} disabled={!!busy}>
              {auto ? `Remove ${n}` : `Save and remove ${n}`}
            </button>
          )}
        </footer>
      </div>
    </div>
  );
}

type Mode = "default" | "custom" | "off";

/** A game's own cleanup setting, in the game's detail view. */
export function GameCleanupSection({
  game,
  cleanup,
  onSave,
}: {
  game: string;
  cleanup: CleanupConfig;
  /** Previews, asks, saves. Resolves false if the user cancelled. */
  onSave: (cleanup: CleanupConfig) => Promise<boolean>;
}) {
  const own = cleanup.games[game];
  const savedMode: Mode = own ? own.mode : "default";
  const savedRule: CleanupRule =
    own?.mode === "custom"
      ? { keepLatest: own.keepLatest, keepWeekly: own.keepWeekly, keepSafetyDays: own.keepSafetyDays }
      : cleanup.rule;
  const [mode, setMode] = useState<Mode>(savedMode);
  const [rule, setRule] = useState<CleanupRule>(savedRule);
  const [saving, setSaving] = useState(false);

  const reset = () => {
    setMode(savedMode);
    setRule(savedRule);
  };
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(reset, [game, cleanup]);

  const changed =
    mode !== savedMode || (mode === "custom" && JSON.stringify(rule) !== JSON.stringify(savedRule));

  const save = async () => {
    const games = { ...cleanup.games };
    if (mode === "default") delete games[game];
    else if (mode === "off") games[game] = { mode: "off" };
    else games[game] = { mode: "custom", ...rule };
    setSaving(true);
    await onSave({ ...cleanup, games });
    setSaving(false);
  };

  return (
    <section>
      <h3>Old backups</h3>
      <div className="row">
        <select value={mode} onChange={(e) => setMode(e.target.value as Mode)}>
          <option value="default">Use the default setting</option>
          <option value="custom">Use a rule for this game</option>
          <option value="off">Keep every backup</option>
        </select>
        {changed && (
          <>
            <button className="primary small" onClick={save} disabled={saving}>
              {saving ? "Saving…" : "Save"}
            </button>
            <button className="ghost small" onClick={reset} disabled={saving}>
              Undo
            </button>
          </>
        )}
      </div>
      {mode === "default" && (
        <p className="hint">
          {cleanup.enabled
            ? `Default (from Settings): ${describeRule(cleanup.rule)}.`
            : "The default cleanup is off (Settings), so no backups of this game are removed."}
        </p>
      )}
      {mode === "off" && <p className="hint">Backups of this game are never removed automatically.</p>}
      {mode === "custom" && (
        <>
          <RuleEditor rule={rule} onChange={setRule} />
          <p className="hint">Applies to this game even when the default cleanup is off.</p>
        </>
      )}
    </section>
  );
}

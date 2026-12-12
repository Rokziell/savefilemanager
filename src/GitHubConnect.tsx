import { useEffect, useRef, useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, DeviceCode, RepoInfo } from "./api";

type Step =
  | { kind: "starting" }
  | { kind: "code"; code: DeviceCode }
  | { kind: "repo"; login: string }
  | { kind: "done"; repo: RepoInfo; downloaded: number }
  | { kind: "reconnected"; login: string; repo: string }
  | { kind: "error"; message: string };

interface Props {
  /** Skip sign-in and only set up the repo (already signed in). */
  repoOnly?: boolean;
  /** Sign in again after the sign-in expired; keeps the linked repo. */
  reconnect?: boolean;
  onClose: (changed: boolean) => void;
}

export default function GitHubConnect({ repoOnly, reconnect, onClose }: Props) {
  const [step, setStep] = useState<Step>({ kind: "starting" });
  const [copied, setCopied] = useState(false);
  const changed = useRef(false);
  const run = useRef(0);

  const setupRepo = async (login: string, id: number) => {
    setStep({ kind: "repo", login });
    const r = await api.githubSetupRepo();
    if (run.current === id) setStep({ kind: "done", repo: r.repo, downloaded: r.downloadedBackups });
  };

  const start = async () => {
    const id = ++run.current;
    setCopied(false);
    try {
      if (repoOnly) {
        setStep({ kind: "repo", login: "" });
        await setupRepo("", id);
        changed.current = true;
        return;
      }
      setStep({ kind: "starting" });
      const code = await api.githubLoginStart();
      if (run.current !== id) return;
      setStep({ kind: "code", code });
      openUrl(code.verificationUri).catch(() => {});
      const acct = await api.githubLoginFinish(code);
      changed.current = true;
      if (run.current !== id) return;
      if (reconnect) {
        // Same account: the repo link is kept, nothing else to set up.
        const repo = (await api.getConfig()).github?.repo;
        if (repo) {
          setStep({ kind: "reconnected", login: acct.login, repo });
          return;
        }
      }
      await setupRepo(acct.login, id);
    } catch (e) {
      if (run.current === id) setStep({ kind: "error", message: String(e) });
    }
  };

  useEffect(() => {
    start();
    return () => {
      run.current++;
      api.githubLoginCancel();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const close = () => {
    run.current++;
    api.githubLoginCancel();
    onClose(changed.current);
  };

  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
    } catch {
      /* clipboard unavailable: the code is on screen anyway */
    }
  };

  return (
    <div className="modal-backdrop">
      <div className="modal connect" onClick={(e) => e.stopPropagation()}>
        <header className="modal-head">
          <h2>{reconnect ? "Sign in to GitHub again" : "Back up to GitHub"}</h2>
          <button className="ghost" onClick={close} aria-label="Close">
            ✕
          </button>
        </header>

        {step.kind === "starting" && (
          <p className="connect-status">
            <span className="spinner" /> Contacting GitHub…
          </p>
        )}

        {step.kind === "code" && (
          <>
            <p>
              A GitHub page has opened in your browser. Sign in, enter this code, and click{" "}
              <strong>Authorize</strong>:
            </p>
            <div className="device-code">
              <span className="mono">{step.code.userCode}</span>
              <button className="small" onClick={() => copy(step.code.userCode)}>
                {copied ? "Copied" : "Copy"}
              </button>
            </div>
            <p className="hint">
              Page didn't open?{" "}
              <button className="link" onClick={() => openUrl(step.code.verificationUri)}>
                {step.code.verificationUri}
              </button>
            </p>
            <p className="connect-status">
              <span className="spinner" /> Waiting for you to authorize…
            </p>
            <p className="hint">
              SaveFileManager will create a private <code>game-saves</code> repo on your account and
              only uses it for your backups. You can revoke access anytime in GitHub → Settings →
              Applications.
            </p>
          </>
        )}

        {step.kind === "repo" && (
          <p className="connect-status">
            <span className="spinner" />
            {step.login ? `Signed in as @${step.login}. ` : ""}Setting up your private game-saves
            repo…
          </p>
        )}

        {step.kind === "done" && (
          <>
            <p className="connect-ok">
              ✓ Connected.{" "}
              {step.repo.created ? "Created" : "Linked to"} the private repo{" "}
              <button className="link" onClick={() => openUrl(step.repo.htmlUrl)}>
                {step.repo.fullName}
              </button>
              .
            </p>
            {step.downloaded > 0 && (
              <p>
                Downloaded {step.downloaded} backups made on other PCs. Games that aren't installed
                here are under <strong>Not on this PC</strong>.
              </p>
            )}
            <p className="hint">Use "Sync to GitHub" after backing up to upload your backups.</p>
          </>
        )}

        {step.kind === "reconnected" && (
          <p className="connect-ok">
            ✓ Signed in again as @{step.login}. Backups made in the meantime upload to{" "}
            {step.repo} now.
          </p>
        )}

        {step.kind === "error" && (
          <>
            <p className="connect-error">{step.message}</p>
          </>
        )}

        <footer className="modal-foot">
          {step.kind === "error" && (
            <button className="primary" onClick={start}>
              Try again
            </button>
          )}
          <button
            className={step.kind === "done" || step.kind === "reconnected" ? "primary" : "ghost"}
            onClick={close}
          >
            {step.kind === "done" || step.kind === "reconnected" ? "Done" : "Cancel"}
          </button>
        </footer>
      </div>
    </div>
  );
}

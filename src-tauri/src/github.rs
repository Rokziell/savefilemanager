//! GitHub sign-in (OAuth App, device flow) and repo setup.
//! https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps#device-flow
//!
//! OAuth Apps can only request the `repo` scope (access to all of the user's
//! repos); the app itself only ever uses the `game-saves` repo.

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Client ID of the SaveFileManager OAuth App (with Device Flow enabled).
/// Client IDs are public; device flow needs no client secret.
const CLIENT_ID: &str = "Ov23li2GRJhIGFeAksVq";

/// Name of the repo created on the user's account.
pub const REPO_NAME: &str = "game-saves";

const KEYRING_SERVICE: &str = "SaveFileManager";
const KEYRING_USER: &str = "github-token";

/// reqwest's blocking client must not run on Tauri's async worker threads
/// (its internal runtime panics there), so every request runs on its own thread.
fn on_thread<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    std::thread::spawn(f)
        .join()
        .map_err(|_| anyhow::anyhow!("GitHub request thread crashed"))?
}

fn client() -> anyhow::Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("SaveFileManager")
        .timeout(Duration::from_secs(30))
        .build()?)
}

fn client_id() -> anyhow::Result<&'static str> {
    if CLIENT_ID.is_empty() {
        bail!("GitHub sign-in isn't set up in this version of the app (no OAuth client ID).");
    }
    Ok(CLIENT_ID)
}

// ---------- Token storage (Windows Credential Manager) ----------

fn entry() -> anyhow::Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?)
}

pub fn saved_token() -> Option<String> {
    entry().ok()?.get_password().ok()
}

/// True if a GitHub sign-in is saved on this PC.
pub fn is_connected() -> bool {
    saved_token().is_some()
}

fn save_token(token: &str) -> anyhow::Result<()> {
    entry()?.set_password(token).context("saving the GitHub sign-in to Windows Credential Manager")
}

pub fn forget_token() -> anyhow::Result<()> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

// ---------- Device flow ----------

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCode {
    #[serde(alias = "device_code")]
    pub device_code: String,
    #[serde(alias = "user_code")]
    pub user_code: String,
    #[serde(alias = "verification_uri")]
    pub verification_uri: String,
    #[serde(alias = "expires_in")]
    pub expires_in: u64,
    pub interval: u64,
}

pub fn start_login() -> anyhow::Result<DeviceCode> {
    let id = client_id()?;
    on_thread(move || {
        let res = client()?
            .post("https://github.com/login/device/code")
            .header("Accept", "application/json")
            .form(&[("client_id", id), ("scope", "repo")])
            .send()
            .context("contacting GitHub")?
            .error_for_status()?;
        Ok(res.json::<DeviceCode>()?)
    })
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

/// Set to cancel a login that is waiting for the user.
pub static CANCEL_LOGIN: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub login: String,
    pub id: u64,
}

impl Account {
    /// GitHub's private commit email for this account, so commits are
    /// attributed to the user without exposing their real email.
    pub fn noreply_email(&self) -> String {
        format!("{}+{}@users.noreply.github.com", self.id, self.login)
    }
}

/// Waits until the user authorizes the code in their browser, then saves the token.
pub fn finish_login(code: DeviceCode) -> anyhow::Result<Account> {
    let id = client_id()?;
    CANCEL_LOGIN.store(false, Ordering::SeqCst);
    let token = on_thread(move || {
        let http = client()?;
        let deadline = Instant::now() + Duration::from_secs(code.expires_in);
        let mut interval = code.interval.max(5);
        loop {
            // Sleep in small steps so a cancel is noticed quickly.
            let wake = Instant::now() + Duration::from_secs(interval);
            while Instant::now() < wake {
                if CANCEL_LOGIN.load(Ordering::SeqCst) {
                    bail!("Sign-in cancelled.");
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            if Instant::now() > deadline {
                bail!("The code expired. Try connecting again.");
            }
            let r: TokenResponse = http
                .post("https://github.com/login/oauth/access_token")
                .header("Accept", "application/json")
                .form(&[
                    ("client_id", id),
                    ("device_code", code.device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ])
                .send()?
                .json()?;
            if let Some(t) = r.access_token {
                return Ok(t);
            }
            match r.error.as_deref() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval = r.interval.unwrap_or(interval + 5),
                Some("access_denied") => bail!("Access was denied on GitHub."),
                Some("expired_token") => bail!("The code expired. Try connecting again."),
                Some(other) => bail!(
                    "GitHub sign-in failed: {}",
                    r.error_description.unwrap_or_else(|| other.to_string())
                ),
                None => bail!("Unexpected answer from GitHub."),
            }
        }
    })?;
    let account = account(&token)?;
    save_token(&token)?;
    Ok(account)
}

// ---------- REST API ----------

fn api_get(token: &str, path: &str) -> anyhow::Result<reqwest::blocking::Response> {
    Ok(client()?
        .get(format!("https://api.github.com{path}"))
        .bearer_auth(token)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()?)
}

/// Ok(false) if GitHub rejects the token (expired or cancelled);
/// Err if GitHub couldn't be reached (e.g. offline).
pub fn token_works(token: &str) -> anyhow::Result<bool> {
    let token = token.to_string();
    on_thread(move || {
        let res = api_get(&token, "/user")?;
        if res.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(false);
        }
        res.error_for_status()?;
        Ok(true)
    })
}

pub fn account(token: &str) -> anyhow::Result<Account> {
    let token = token.to_string();
    on_thread(move || {
        #[derive(Deserialize)]
        struct User {
            login: String,
            id: u64,
        }
        let res = api_get(&token, "/user")?;
        if res.status() == reqwest::StatusCode::UNAUTHORIZED {
            bail!("The GitHub sign-in is no longer valid. Connect GitHub again.");
        }
        let u: User = res.error_for_status()?.json()?;
        Ok(Account { login: u.login, id: u.id })
    })
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    #[serde(alias = "full_name")]
    pub full_name: String,
    #[serde(alias = "clone_url")]
    pub clone_url: String,
    #[serde(alias = "html_url")]
    pub html_url: String,
    #[serde(alias = "default_branch")]
    pub default_branch: String,
    pub private: bool,
    /// Set by us: true if the repo was just created.
    #[serde(default)]
    pub created: bool,
}

/// Finds `<login>/game-saves`, or creates it as a private repo.
pub fn find_or_create_repo(token: &str, login: &str) -> anyhow::Result<RepoInfo> {
    let (token, login) = (token.to_string(), login.to_string());
    on_thread(move || {
        let res = api_get(&token, &format!("/repos/{login}/{REPO_NAME}"))?;
        if res.status().is_success() {
            let repo: RepoInfo = res.json()?;
            if !repo.private {
                bail!(
                    "Your {} repo is public. Save files can contain account IDs, so make it \
                     private on GitHub (Settings → Danger Zone → Change visibility) and try again.",
                    repo.full_name
                );
            }
            return Ok(repo);
        }
        if res.status() != reqwest::StatusCode::NOT_FOUND {
            res.error_for_status()?;
            bail!("Unexpected answer from GitHub.");
        }
        let res = client()?
            .post("https://api.github.com/user/repos")
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .json(&serde_json::json!({
                "name": REPO_NAME,
                "private": true,
                "description": "Game save backups from SaveFileManager",
                "auto_init": true,
            }))
            .send()?
            .error_for_status()
            .context("creating the game-saves repo on GitHub")?;
        let mut repo: RepoInfo = res.json()?;
        repo.created = true;
        Ok(repo)
    })
}

#[cfg(test)]
mod tests {
    /// Checks the saved sign-in against GitHub (prints only the result, never the token):
    /// cargo test check_saved_token -- --ignored --nocapture
    #[test]
    #[ignore]
    fn check_saved_token() {
        let Some(t) = super::saved_token() else {
            println!("RESULT: no token saved");
            return;
        };
        println!("RESULT: token saved, {} chars, prefix {}", t.len(), &t[..4.min(t.len())]);
        match super::token_works(&t) {
            Ok(ok) => println!("RESULT: works: {ok}"),
            Err(e) => println!("RESULT: rejected: {e:#}"),
        }
    }
}

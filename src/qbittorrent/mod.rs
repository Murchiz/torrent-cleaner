//! qBittorrent 5.x Web API. Only the loopback port is configurable.
pub mod credentials;
mod layout;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use ureq::{Agent, RequestBuilder, http::HeaderValue};

use crate::integrity::PieceState;
use crate::torrent::{Torrent, parse_torrent};
use credentials::{Credentials, Login};
use layout::Layout;

#[derive(Clone, Deserialize)]
pub struct Entry {
    pub hash: String,
    #[serde(default)]
    infohash_v1: String,
    pub name: String,
    pub state: String,
    pub progress: f64,
    pub save_path: PathBuf,
    #[serde(default)]
    download_path: PathBuf,
    pub content_path: PathBuf,
    #[serde(default)]
    root_path: PathBuf,
}

impl Entry {
    pub fn matches(&self, hash: &str) -> bool {
        self.hash.eq_ignore_ascii_case(hash)
            && (self.infohash_v1.is_empty() || self.infohash_v1.eq_ignore_ascii_case(hash))
    }

    fn stopped(&self) -> bool {
        matches!(self.state.as_str(), "stoppedDL" | "stoppedUP")
    }

    pub fn status(&self) -> &str {
        match self.state.as_str() {
            "stoppedDL" | "stoppedUP" => "Stopped",
            "checkingResumeData" | "checkingUP" | "checkingDL" => "Checking",
            "queuedUP" | "queuedDL" => "Queued",
            "forcedUP" | "stalledUP" | "uploading" => "Seeding",
            "forcedDL" | "downloading" => "Downloading",
            "stalledDL" => "Stalled",
            "missingFiles" => "Missing files",
            "metaDL" | "forcedMetaDL" => "Fetching metadata",
            other => other,
        }
    }
}

pub struct Import {
    pub torrent: Torrent,
    pub folder: PathBuf,
    pub dedicated: bool,
    pub entry: Entry,
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
    origin: String,
    auth: Auth,
    pub version: String,
}

#[derive(Clone)]
enum Auth {
    Cookie(HeaderValue),
    Bearer(HeaderValue),
}

fn check_status(response: &ureq::http::Response<ureq::Body>) -> Result<()> {
    match response.status().as_u16() {
        200..=299 => Ok(()),
        401 => bail!(
            "HTTP 401: qBittorrent did not accept the credentials or session. Check the selected sign-in method."
        ),
        403 => bail!(
            "HTTP 403: check for a changed API key, expired session or temporary IP ban in qBittorrent’s Web UI log."
        ),
        404 => bail!("Torrent or API endpoint not found. Refresh the library."),
        code => bail!("qBittorrent returned HTTP {code}"),
    }
}

impl Client {
    pub fn connect(login: &Login) -> Result<Self> {
        let port = login.port;
        ensure!(port != 0, "Enter a port from 1 to 65535");
        let origin = format!("http://127.0.0.1:{port}");
        let agent: Agent = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into();
        let auth = match &login.auth {
            Credentials::ApiKey { api_key } => {
                let key = api_key.trim();
                ensure!(
                    !key.is_empty() && key.bytes().all(|c| c.is_ascii_graphic()),
                    "Paste just the API key, without the Bearer prefix"
                );
                let mut value = HeaderValue::from_str(&format!("Bearer {key}"))?;
                value.set_sensitive(true);
                Auth::Bearer(value)
            }
            Credentials::Password { user, password } => {
                ensure!(
                    !user.trim().is_empty() && !password.is_empty(),
                    "Enter your Web UI username and password"
                );
                let mut response = agent
                    .post(format!("{origin}/api/v2/auth/login"))
                    .header("Origin", &origin)
                    .send_form([("username", user), ("password", password)])
                    .context("Cannot connect to the local qBittorrent Web UI")?;
                check_status(&response)?;
                // 5.3 returns 204 with a cookie; older versions can return 200
                // even for a failed login, with "Fails." in the body.
                if response.status().as_u16() != 204 {
                    let body = response
                        .body_mut()
                        .with_config()
                        .limit(4096)
                        .read_to_string()?;
                    ensure!(
                        matches!(body.trim(), "" | "Ok."),
                        "qBittorrent login failed"
                    );
                }
                let cookie_name = format!("QBT_SID_{port}");
                let mut cookie = response.headers().get_all("set-cookie").iter()
                    .filter_map(|v| v.to_str().ok()?.split(';').next())
                    .find(|pair| pair.split_once('=').is_some_and(|(name, value)| {
                        (name == cookie_name || name == "SID") && !value.is_empty()
                    }))
                    .map(HeaderValue::from_str).transpose()?
                    .context("qBittorrent did not return a session cookie. Check the Web UI port or use an API key.")?;
                cookie.set_sensitive(true);
                Auth::Cookie(cookie)
            }
        };
        let mut client = Self {
            agent,
            origin,
            auth,
            version: String::new(),
        };
        let version = String::from_utf8(client.get("app/version")?)?;
        let api = String::from_utf8(client.get("app/webapiVersion")?)?;
        ensure!(
            version.trim().trim_start_matches('v').starts_with("5.") && api.starts_with("2."),
            "Requires qBittorrent 5.x with Web API v2"
        );
        client.version = format!("{} · API {}", version.trim(), api.trim());
        Ok(client)
    }

    fn authorize<B>(&self, request: RequestBuilder<B>) -> RequestBuilder<B> {
        let request = request.header("Origin", &self.origin);
        match &self.auth {
            Auth::Cookie(value) => request.header("Cookie", value.clone()),
            Auth::Bearer(value) => request.header("Authorization", value.clone()),
        }
    }

    fn get(&self, endpoint: &str) -> Result<Vec<u8>> {
        let mut response = self
            .authorize(self.agent.get(format!("{}/api/v2/{endpoint}", self.origin)))
            .call()?;
        check_status(&response)?;
        Ok(response
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_vec()?)
    }

    fn json<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T> {
        serde_json::from_slice(&self.get(endpoint)?).context("Invalid qBittorrent API response")
    }

    fn post(&self, endpoint: &str, form: &[(&str, &str)]) -> Result<()> {
        let response = self
            .authorize(
                self.agent
                    .post(format!("{}/api/v2/{endpoint}", self.origin)),
            )
            .send_form(form.iter().copied())?;
        check_status(&response)
    }

    pub fn logout(&self) {
        // qBittorrent forbids the entire auth/ scope for API keys.
        if matches!(self.auth, Auth::Cookie(_)) {
            let _ = self.post("auth/logout", &[]);
        }
    }

    pub fn library(&self) -> Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = self.json("torrents/info")?;
        entries.sort_by_cached_key(|e| e.name.to_lowercase());
        Ok(entries)
    }

    fn entry(&self, hash: &str) -> Result<Entry> {
        ensure!(
            hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Expected one v1 info hash"
        );
        let mut rows: Vec<Entry> = self.json(&format!("torrents/info?hashes={hash}"))?;
        ensure!(
            rows.len() == 1 && rows[0].matches(hash),
            "No matching v1 torrent. Refresh the library."
        );
        Ok(rows.remove(0))
    }

    fn layout(&self, entry: &Entry, torrent: &Torrent) -> Result<Layout> {
        let files = self.json(&format!("torrents/files?hash={}", entry.hash))?;
        Layout::resolve(entry, torrent, files)
    }

    pub fn import(&self, hash: &str) -> Result<Import> {
        let entry = self.entry(hash)?;
        let data = self.get(&format!("torrents/export?hash={hash}"))?;
        let mut torrent = parse_torrent(&data)
            .context("Cannot read exported metadata. A v1 torrent is required.")?;
        ensure!(
            entry.matches(&torrent.info_hash),
            "Exported metadata does not match the selected torrent"
        );
        let layout = self.layout(&entry, &torrent)?;
        for (file, path) in torrent.info.files.iter_mut().zip(layout.paths) {
            file.path = path;
        }
        Ok(Import {
            torrent,
            entry,
            folder: layout.folder,
            dedicated: layout.dedicated,
        })
    }

    fn validate(&self, torrent: &Torrent, folder: &Path) -> Result<Entry> {
        let entry = self.entry(&torrent.info_hash)?;
        let layout = self.layout(&entry, torrent)?;
        ensure!(
            layout.folder == folder
                && layout
                    .paths
                    .iter()
                    .eq(torrent.info.files.iter().map(|f| &f.path)),
            "Folder or filenames differ. Reopen this torrent from qBittorrent."
        );
        Ok(entry)
    }

    pub fn allow_cleanup(&self, torrent: &Torrent, folder: &Path, imported: bool) -> Result<()> {
        let mut matched = false;
        for entry in self.library()? {
            if entry.matches(&torrent.info_hash) {
                let current = self.validate(torrent, folder)?;
                ensure!(
                    current.stopped()
                        && current.root_path == folder
                        && torrent.info.files.len() > 1,
                    "Cleanup requires a stopped torrent with a dedicated folder"
                );
                matched = true;
            } else {
                let path = if entry.content_path.as_os_str().is_empty() {
                    &entry.save_path
                } else {
                    &entry.content_path
                };
                ensure!(
                    !layout::overlaps(folder, path),
                    "Another qBittorrent torrent uses this folder. Cleanup blocked."
                );
            }
        }
        ensure!(
            !imported || matched,
            "Torrent disappeared from qBittorrent. Cleanup blocked."
        );
        Ok(())
    }

    pub fn pieces(&self, torrent: &Torrent, folder: &Path) -> Result<Vec<PieceState>> {
        self.validate(torrent, folder)?;
        let values: Vec<u8> =
            self.json(&format!("torrents/pieceStates?hash={}", torrent.info_hash))?;
        ensure!(
            values.len() == torrent.piece_count(),
            "Piece count differs from the torrent metadata"
        );
        values
            .into_iter()
            .map(|value| {
                Ok(match value {
                    0 => PieceState::Unavailable,
                    1 => PieceState::Downloading,
                    2 => PieceState::Valid,
                    _ => bail!("Unknown qBittorrent piece state"),
                })
            })
            .collect()
    }

    /// qBittorrent 5 stops after a recheck only if the torrent was stopped
    /// beforehand. Never assume an HTTP 200 means verification has finished.
    pub fn recheck(
        &self,
        torrent: &Torrent,
        folder: &Path,
        cancel: &AtomicBool,
        progress: impl Fn(&str, f64),
    ) -> Result<Vec<PieceState>> {
        let entry = self.validate(torrent, folder)?;
        // missingFiles masks the stopped flag. Check the stopped filter rather
        // than assuming an errored torrent cannot automatically resume.
        let stopped = if entry.state == "missingFiles" {
            let rows: Vec<Entry> = self.json(&format!(
                "torrents/info?filter=stopped&hashes={}",
                entry.hash
            ))?;
            rows.len() == 1 && rows[0].matches(&entry.hash)
        } else {
            entry.stopped()
        };
        ensure!(
            stopped,
            "Stop this torrent in qBittorrent before rechecking it."
        );
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        self.post("torrents/recheck", &[("hashes", &entry.hash)])?;
        let start = Instant::now();
        let mut checking = false;
        loop {
            ensure!(
                !cancel.load(Ordering::Relaxed),
                "Monitoring cancelled. Check qBittorrent for status."
            );
            let current = self.entry(&entry.hash)?;
            ensure!(
                current.content_path == entry.content_path,
                "Torrent moved during recheck"
            );
            match current.state.as_str() {
                "checkingDL" | "checkingUP" | "checkingResumeData" => {
                    checking = true;
                    progress("Rechecking in qBittorrent", current.progress);
                }
                "stoppedDL" | "stoppedUP" if checking => return self.pieces(torrent, folder),
                "stoppedDL" | "stoppedUP" | "missingFiles" => ensure!(
                    start.elapsed() < Duration::from_secs(10),
                    "Could not confirm recheck. Reopen the torrent for a snapshot. No start sent."
                ),
                state => bail!("Unexpected state: {state}. Check qBittorrent."),
            }
            ensure!(
                start.elapsed() < Duration::from_secs(86400),
                "Recheck monitoring timed out"
            );
            std::thread::sleep(Duration::from_millis(if checking { 800 } else { 150 }));
        }
    }

    /// Starting is always a separate, explicitly confirmed action.
    pub fn repair(
        &self,
        torrent: &Torrent,
        folder: &Path,
        cancel: &AtomicBool,
        progress: impl Fn(&str, f64),
    ) -> Result<Vec<PieceState>> {
        let entry = self.validate(torrent, folder)?;
        ensure!(
            entry.state == "stoppedDL",
            "Only an incomplete, stopped torrent can be started"
        );
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        self.post("torrents/start", &[("hashes", &entry.hash)])?;
        let start = Instant::now();
        while !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1));
            let current = self.entry(&entry.hash)?;
            progress(current.status(), current.progress);
            if current.progress >= 1.
                || (current.stopped() && start.elapsed() > Duration::from_secs(5))
            {
                break;
            }
            ensure!(
                !matches!(current.state.as_str(), "error" | "missingFiles" | "unknown"),
                "Repair interrupted. Check qBittorrent."
            );
            ensure!(
                start.elapsed() < Duration::from_secs(86400),
                "Monitoring timed out. Check qBittorrent."
            );
        }
        self.pieces(torrent, folder)
    }
}

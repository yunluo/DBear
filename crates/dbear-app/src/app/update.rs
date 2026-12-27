//! Online update check (DBeaver's `DBeaverVersionChecker` / `VersionUpdateDialog`).
//!
//! Queries the latest GitHub release of the configured repository and compares its tag with this
//! build's version. 选项 → 更新 can point the check at GitHub or at the `gh.gitcafe.ink` mirror;
//! a mirror's REST API lives on `api.<host>` and its `/releases/latest` page redirects to the
//! release tag just like GitHub's. Anonymous GitHub API quota is small (and shared by all mirror
//! visitors), so when the API call fails the redirect supplies the version alone.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::Digest as _;
use tokio::sync::mpsc;

use super::http_io;
use super::*;

/// This build's version, from the workspace `Cargo.toml`.
pub(super) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The alternate GitHub mirror offered in 选项 → 更新.
pub(super) const MIRROR_UPDATE_REPO_URL: &str = "https://gh.gitcafe.ink/yunluo/DBear";

/// The largest update archive accepted (the release ZIP is about 15 MB).
const MAX_UPDATE_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
/// The largest total size the update archive may expand to.
const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
/// The most entries an update archive may hold.
const MAX_ARCHIVE_ENTRIES: usize = 4096;
/// Body idle guard for update transfers: a download that delivers no bytes for this long fails
/// with a visible error instead of hanging the dialog's Checking/Downloading state forever.
const UPDATE_BODY_IDLE_TIMEOUT_SECS: u64 = 60;

/// The PowerShell helper that replaces the executable once DBear exits and restarts it.
#[cfg(target_os = "windows")]
const UPDATE_HELPER_SCRIPT: &str = include_str!("update_windows.ps1");

/// The latest release reported by the update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UpdateInfo {
    /// The release tag as published (e.g. `v0.1.35`).
    pub(super) tag: String,
    /// The release page (rewritten to the selected mirror host when one is in use).
    pub(super) release_url: String,
    /// The Windows release archive (`DBear-<version>-windows-x64.zip`), rewritten to the mirror
    /// host when one is selected. Derived from the release workflow's naming when the API omitted
    /// its assets (the redirect fallback).
    pub(super) zip_url: String,
    /// The archive's file name (used for the local download path).
    pub(super) zip_name: String,
    /// Release notes from the GitHub API (empty when the redirect fallback supplied the tag).
    pub(super) notes: String,
    /// Publication timestamp from the API (`2026-12-26T08:59:31Z`), empty in the fallback.
    pub(super) published_at: String,
}

/// What one check concluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdateOutcome {
    UpToDate { latest: String },
    Available(Arc<UpdateInfo>),
}

/// The state of the latest check, shared by the dialog and the Options → 更新 page.
#[derive(Clone, Debug, Default)]
pub(super) enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate {
        latest: String,
    },
    Available(Arc<UpdateInfo>),
    Failed(String),
}

/// What started a check, deciding whether an available release opens the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdateTrigger {
    /// Help → 检查更新... / the dialog's 重试: the dialog shows the result.
    Dialog,
    /// Options → 更新's 立即检查更新: the page shows the result inline.
    Options,
    /// The startup check: only a newer, non-ignored release opens the dialog.
    Startup,
}

/// The update dialog's open state.
#[derive(Clone, Debug, Default)]
pub(super) struct UpdateDialogState {
    /// The startup check opened the dialog, so it offers 忽略此版本.
    pub(super) auto: bool,
    /// The 忽略此版本 check box is ticked; applied when the dialog closes.
    pub(super) ignore: bool,
}

/// The 升级... flow: download and prepare the release ZIP, then wait for 立即重启.
#[derive(Clone, Debug, Default)]
pub(super) enum UpdateDownload {
    #[default]
    Idle,
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
        /// Help → 检查更新's dialog started it; reopen the dialog when it completes.
        from_dialog: bool,
    },
    /// The archive was downloaded, extracted and validated; 立即重启 applies it.
    Ready {
        version: String,
        archive: PathBuf,
        payload: PathBuf,
        staging: PathBuf,
        install_dir: PathBuf,
        launcher: String,
    },
    Failed {
        version: String,
        error: String,
    },
    /// The update helper is starting and the app is quitting.
    Restarting {
        version: String,
    },
}

impl UpdateDownload {
    /// The release tag this download belongs to, if any.
    pub(super) fn version(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::Downloading { version, .. }
            | Self::Ready { version, .. }
            | Self::Failed { version, .. }
            | Self::Restarting { version } => Some(version),
        }
    }
}

/// A parsed repository page URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoRef {
    scheme: String,
    host: String,
    port: u16,
    /// Host plus a non-default port (`example.com:8080`), for building URLs.
    host_header: String,
    owner: String,
    repo: String,
}

impl RepoRef {
    fn base_url(&self) -> String {
        format!(
            "{}://{}/{}/{}",
            self.scheme, self.host_header, self.owner, self.repo
        )
    }

    fn is_github(&self) -> bool {
        matches!(
            self.host.to_ascii_lowercase().as_str(),
            "github.com" | "www.github.com"
        )
    }
}

/// Parse `scheme://host/owner/repo` (a trailing slash, query or `.git` suffix is accepted).
fn parse_repo(repo_url: &str) -> Result<RepoRef, String> {
    let url = http_io::parse_url(repo_url.trim())?;
    let path = url.path.split(['?', '#']).next().unwrap_or(&url.path);
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let (Some(owner), Some(repo), None) = (segments.next(), segments.next(), segments.next())
    else {
        return Err("the repository URL must name an owner and a repository".to_string());
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty() || repo.is_empty() {
        return Err("the repository URL must name an owner and a repository".to_string());
    }
    Ok(RepoRef {
        scheme: if url.https { "https" } else { "http" }.to_string(),
        host: url.host,
        port: url.port,
        host_header: url.host_header,
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

/// The GitHub REST endpoint holding the latest release. GitHub serves it on `api.github.com`;
/// the mirror serves the same paths on `api.<host>` (see `github-proxy`).
fn api_url(repo: &RepoRef) -> String {
    let lower = repo.host.to_ascii_lowercase();
    if repo.is_github() {
        format!(
            "https://api.github.com/repos/{}/{}/releases/latest",
            repo.owner, repo.repo
        )
    } else if lower.starts_with("api.") {
        format!(
            "{}://{}/repos/{}/{}/releases/latest",
            repo.scheme, repo.host_header, repo.owner, repo.repo
        )
    } else {
        let api_host = if repo.host_header == repo.host {
            format!("api.{}", repo.host)
        } else {
            format!("api.{}:{}", repo.host, repo.port)
        };
        format!(
            "{}://{}/repos/{}/{}/releases/latest",
            repo.scheme, api_host, repo.owner, repo.repo
        )
    }
}

/// Point a `github.com` link at the selected mirror host, so links opened while mirror mode is
/// on stay on the mirror.
fn rewrite_link(link: &str, repo: &RepoRef) -> String {
    if repo.is_github() {
        return link.to_string();
    }
    for prefix in ["https://github.com/", "http://github.com/"] {
        if let Some(rest) = link.strip_prefix(prefix) {
            return format!("{}://{}/{}", repo.scheme, repo.host_header, rest);
        }
    }
    link.to_string()
}

/// Strip HTML comments (the release workflow starts its body with `<!-- dbear:changelog -->`).
fn clean_release_notes(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        match after.find("-->") {
            Some(end) => rest = &after[end + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// The bare version of a release tag (`v0.1.35` -> `0.1.35`).
fn tag_version(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
}

/// The archive the release workflow publishes (`DBear-<version>-windows-x64.zip`) on the selected
/// repository host.
fn conventional_zip(repo: &RepoRef, tag: &str) -> (String, String) {
    let name = format!("DBear-{}-windows-x64.zip", tag_version(tag));
    let url = rewrite_link(
        &format!("{}/releases/download/{tag}/{name}", repo.base_url()),
        repo,
    );
    (name, url)
}

/// Pick the release's Windows ZIP asset, falling back to any ZIP asset. `None` lets the caller use
/// the conventional archive name.
fn release_asset(value: &Value, repo: &RepoRef) -> Option<(String, String)> {
    let assets = value.get("assets")?.as_array()?;
    let mut any_zip = None;
    for asset in assets {
        let Some(url) = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        else {
            continue;
        };
        let name = asset
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())?;
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".zip") {
            continue;
        }
        if lower.contains("windows") {
            return Some((name.to_string(), rewrite_link(url, repo)));
        }
        if any_zip.is_none() {
            any_zip = Some((name.to_string(), rewrite_link(url, repo)));
        }
    }
    any_zip
}

fn outcome_for(tag: &str, current_version: &str, info: UpdateInfo) -> UpdateOutcome {
    if compare_versions(tag, current_version) == Ordering::Greater {
        UpdateOutcome::Available(Arc::new(info))
    } else {
        UpdateOutcome::UpToDate {
            latest: tag.to_string(),
        }
    }
}

/// Read a GitHub `releases/latest` JSON payload.
fn parse_release(
    repo: &RepoRef,
    body: &str,
    current_version: &str,
) -> Result<UpdateOutcome, String> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| format!("the release response is not valid JSON: {error}"))?;
    let tag = value
        .get("tag_name")
        .and_then(Value::as_str)
        .or_else(|| value.get("name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| "the release response has no version tag".to_string())?;
    let release_url = value
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .map(|url| rewrite_link(url, repo))
        .unwrap_or_else(|| format!("{}/releases/tag/{tag}", repo.base_url()));
    let (zip_name, zip_url) =
        release_asset(&value, repo).unwrap_or_else(|| conventional_zip(repo, tag));
    let notes = value
        .get("body")
        .and_then(Value::as_str)
        .map(clean_release_notes)
        .unwrap_or_default();
    let published_at = value
        .get("published_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let info = UpdateInfo {
        tag: tag.to_string(),
        release_url,
        zip_url,
        zip_name,
        notes,
        published_at,
    };
    Ok(outcome_for(tag, current_version, info))
}

/// The tag named by a `/releases/tag/<tag>` redirect target.
fn tag_from_release_location(location: &str) -> Option<String> {
    let location = location.trim();
    let without_query = location.split(['?', '#']).next().unwrap_or(location);
    let (_, tag) = without_query.split_once("/releases/tag/")?;
    let tag = tag.trim_matches('/');
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// Turn a redirect target into an absolute release page on the selected host.
fn release_url_from_location(repo: &RepoRef, location: &str) -> String {
    let location = location.trim();
    let absolute = if location.starts_with("https://") || location.starts_with("http://") {
        location.to_string()
    } else if location.starts_with('/') {
        format!("{}://{}{}", repo.scheme, repo.host_header, location)
    } else {
        format!("{}://{}/{}", repo.scheme, repo.host_header, location)
    };
    rewrite_link(&absolute, repo)
}

/// Ask the configured repository for its latest release.
pub(super) async fn check_update(
    repo_url: &str,
    current_version: &str,
) -> Result<UpdateOutcome, String> {
    let repo = parse_repo(repo_url)?;
    let api = http_io::parse_url(&api_url(&repo))?;
    let headers = [
        ("User-Agent", format!("DBear/{current_version}")),
        ("Accept", "application/vnd.github+json".to_string()),
        ("X-GitHub-Api-Version", "2022-11-28".to_string()),
    ];
    let response = http_io::request(
        "GET",
        &api,
        &headers,
        b"",
        Duration::from_secs(10),
        Duration::from_secs(15),
    )
    .await
    .map(|response| response.with_body_idle_timeout(UPDATE_BODY_IDLE_TIMEOUT_SECS));
    let mut api_error = match response {
        Ok(response) if response.is_success() => match response.text(512 * 1024).await {
            Ok(body) => match parse_release(&repo, &body, current_version) {
                Ok(outcome) => return Ok(outcome),
                Err(error) => format!("the release response could not be read: {error}"),
            },
            Err(error) => error,
        },
        Ok(response) => {
            let status = response.status;
            let body = response.text(8 * 1024).await.unwrap_or_default();
            let detail = body.split_whitespace().collect::<Vec<_>>().join(" ");
            let detail: String = detail.chars().take(200).collect();
            if detail.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {detail}")
            }
        }
        Err(error) => error,
    };
    // Fall back to the `/releases/latest` redirect: it still yields the version tag when the
    // anonymous API quota is exhausted (4xx/403) or the API host is unreachable.
    match release_from_redirect(&repo, current_version).await {
        Ok(outcome) => Ok(outcome),
        Err(fallback_error) => {
            api_error.push_str("; ");
            api_error.push_str(&fallback_error);
            Err(api_error)
        }
    }
}

async fn release_from_redirect(
    repo: &RepoRef,
    current_version: &str,
) -> Result<UpdateOutcome, String> {
    let latest = http_io::parse_url(&format!("{}/releases/latest", repo.base_url()))?;
    let headers = [
        ("User-Agent", format!("DBear/{current_version}")),
        ("Accept", "text/html".to_string()),
    ];
    let response = http_io::request(
        "GET",
        &latest,
        &headers,
        b"",
        Duration::from_secs(10),
        Duration::from_secs(15),
    )
    .await?
    .with_body_idle_timeout(UPDATE_BODY_IDLE_TIMEOUT_SECS);
    if !(300..400).contains(&response.status) {
        return Err(format!(
            "the release page returned HTTP {} instead of redirecting",
            response.status
        ));
    }
    let location = response
        .location
        .as_deref()
        .ok_or_else(|| "the release page redirect has no Location header".to_string())?;
    let tag = tag_from_release_location(location)
        .ok_or_else(|| "the release page redirect names no tag".to_string())?;
    let release_url = release_url_from_location(repo, location);
    let (zip_name, zip_url) = conventional_zip(repo, &tag);
    let info = UpdateInfo {
        tag: tag.clone(),
        release_url,
        zip_url,
        zip_name,
        notes: String::new(),
        published_at: String::new(),
    };
    Ok(outcome_for(&tag, current_version, info))
}

/// Compare two release versions (`v0.1.35`, `0.1.34`, optional `-pre` / `+build` suffixes).
pub(super) fn compare_versions(a: &str, b: &str) -> Ordering {
    let (a_core, a_pre) = split_version(a);
    let (b_core, b_pre) = split_version(b);
    let a_parts = version_parts(a_core);
    let b_parts = version_parts(b_core);
    let len = a_parts.len().max(b_parts.len());
    for index in 0..len {
        let order = a_parts
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&b_parts.get(index).copied().unwrap_or(0));
        if order != Ordering::Equal {
            return order;
        }
    }
    match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(a_pre), Some(b_pre)) => compare_prerelease(a_pre, b_pre),
    }
}

fn split_version(version: &str) -> (&str, Option<&str>) {
    let trimmed = version.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let trimmed = trimmed.split('+').next().unwrap_or(trimmed);
    match trimmed.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (trimmed, None),
    }
}

fn version_parts(core: &str) -> Vec<u64> {
    core.split('.')
        .map(|part| part.trim().parse::<u64>().unwrap_or(0))
        .collect()
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let a_parts: Vec<&str> = a.split('.').collect();
    let b_parts: Vec<&str> = b.split('.').collect();
    for (a_part, b_part) in a_parts.iter().zip(b_parts.iter()) {
        let order = match (a_part.parse::<u64>(), b_part.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => a_part.cmp(b_part),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a_parts.len().cmp(&b_parts.len())
}

/// Resolve a redirect `Location` against the request URL.
fn resolve_redirect(base: &http_io::ParsedUrl, location: &str) -> String {
    let location = location.trim();
    if location.starts_with("http://") || location.starts_with("https://") {
        return location.to_string();
    }
    let scheme = if base.https { "https" } else { "http" };
    if let Some(rest) = location.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    if location.starts_with('/') {
        return format!("{scheme}://{}{}", base.host_header, location);
    }
    if let Some(query) = location.strip_prefix('?') {
        let path = base.path.split('?').next().unwrap_or(&base.path);
        return format!("{scheme}://{}{}?{query}", base.host_header, path);
    }
    let directory = base.path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    format!("{scheme}://{}{directory}/{location}", base.host_header)
}

/// Send a GET request and follow up to eight redirects (GitHub's release downloads redirect to a
/// signed asset CDN; the mirror follows them itself and answers 200). Every response's body
/// carries an idle guard: a transfer that stops delivering bytes fails with an error the update
/// UI can show, instead of pinning Checking/Downloading forever.
async fn request_following_redirects(
    url: &str,
    headers: &[(&str, String)],
    connect_timeout: Duration,
    response_timeout: Duration,
) -> Result<http_io::HttpResponse, String> {
    let mut current = url.trim().to_string();
    for _ in 0..8 {
        let parsed = http_io::parse_url(&current)?;
        let response = http_io::request(
            "GET",
            &parsed,
            headers,
            b"",
            connect_timeout,
            response_timeout,
        )
        .await?
        .with_body_idle_timeout(UPDATE_BODY_IDLE_TIMEOUT_SECS);
        if (300..400).contains(&response.status) {
            if let Some(location) = response
                .location
                .as_deref()
                .map(str::trim)
                .filter(|location| !location.is_empty())
            {
                current = resolve_redirect(&parsed, location);
                continue;
            }
            return Err(format!(
                "HTTP {} without a Location header",
                response.status
            ));
        }
        return Ok(response);
    }
    Err("too many redirects while downloading the update".to_string())
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}

/// The folder holding downloaded update archives and their staging areas.
fn updates_root() -> PathBuf {
    std::env::temp_dir().join("dbear-updates")
}

/// A safe file name for the downloaded archive (only the final path component survives).
fn archive_file_name(zip_name: &str, tag: &str) -> String {
    let fallback = format!("DBear-{}-windows-x64.zip", tag_version(tag));
    let candidate = zip_name.trim();
    let candidate = candidate.rsplit(['/', '\\']).next().unwrap_or(candidate);
    let safe: String = candidate
        .chars()
        .filter(|ch| {
            !matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !ch.is_control()
        })
        .collect();
    let safe = safe.trim_matches(|ch: char| ch == '.' || ch == ' ').trim();
    if safe.is_empty() {
        fallback
    } else {
        safe.to_string()
    }
}

/// The running executable's folder and file name (the launcher replaced on restart).
fn current_installation() -> Result<(PathBuf, String), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot locate the running executable: {error}"))?;
    let directory = exe
        .parent()
        .ok_or_else(|| "the running executable has no installation folder".to_string())?
        .to_path_buf();
    if directory.parent().is_none() {
        return Err("cannot update an installation in a filesystem root".to_string());
    }
    let launcher = exe
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| "the running executable has an invalid file name".to_string())?
        .to_string();
    Ok((directory, launcher))
}

/// A downloaded and validated update ready to be applied on restart.
#[derive(Debug, Clone)]
struct PreparedUpdate {
    archive: PathBuf,
    payload: PathBuf,
    staging: PathBuf,
    install_dir: PathBuf,
    launcher: String,
}

/// Extract `archive` into a staging folder next to it, validate its layout (a `DBear.exe` at the
/// archive root) and verify that the installation folder is writable. Runs before the restart is
/// offered, so a bad archive or a read-only install is reported while the UI is still open.
fn prepare_update(
    archive: &Path,
    install_dir: &Path,
    launcher: &str,
) -> Result<PreparedUpdate, String> {
    if launcher.is_empty() || launcher.contains(['/', '\\']) || launcher == "." || launcher == ".."
    {
        return Err("the installation launcher name is invalid".to_string());
    }
    if !install_dir.is_dir() {
        return Err(format!(
            "the installation folder does not exist: {}",
            install_dir.display()
        ));
    }
    let parent = archive
        .parent()
        .ok_or_else(|| "the update archive has no parent folder".to_string())?;
    let staging = parent.join(format!("staging-{}-{}", std::process::id(), now_nanos()));
    let payload = staging.join("payload");
    std::fs::create_dir_all(&payload)
        .map_err(|error| format!("cannot create the update staging folder: {error}"))?;
    let extract = (|| -> Result<(), String> {
        let file = std::fs::File::open(archive)
            .map_err(|error| format!("cannot open the update archive: {error}"))?;
        let mut zip = zip::ZipArchive::new(file)
            .map_err(|error| format!("the update archive is not a valid ZIP file: {error}"))?;
        if zip.len() == 0 || zip.len() > MAX_ARCHIVE_ENTRIES {
            return Err("the update archive has an unexpected number of entries".to_string());
        }
        let mut extracted: u64 = 0;
        for index in 0..zip.len() {
            let mut entry = zip
                .by_index(index)
                .map_err(|error| format!("cannot read the update archive: {error}"))?;
            let Some(relative) = entry.enclosed_name() else {
                let name = entry
                    .name()
                    .map(|name| name.into_owned())
                    .unwrap_or_default();
                return Err(format!(
                    "the update archive contains an unsafe path: {name}"
                ));
            };
            if relative.as_os_str().is_empty() {
                continue;
            }
            let target = payload.join(&relative);
            if entry.is_dir() {
                std::fs::create_dir_all(&target)
                    .map_err(|error| format!("cannot extract the update archive: {error}"))?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot extract the update archive: {error}"))?;
            }
            let mut out = std::fs::File::create(&target)
                .map_err(|error| format!("cannot extract the update archive: {error}"))?;
            let copied = std::io::copy(&mut entry, &mut out)
                .map_err(|error| format!("cannot extract the update archive: {error}"))?;
            extracted = extracted.saturating_add(copied);
            if extracted > MAX_EXTRACTED_BYTES {
                return Err("the update archive expands beyond the size limit".to_string());
            }
        }
        Ok(())
    })();
    if let Err(error) = extract {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    let default_exe = payload.join("DBear.exe");
    if !default_exe.is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("the update archive does not contain DBear.exe".to_string());
    }
    if !launcher.eq_ignore_ascii_case("DBear.exe") {
        let renamed = payload.join(launcher);
        if renamed.exists() {
            let _ = std::fs::remove_file(&renamed);
        }
        if let Err(error) = std::fs::rename(&default_exe, &renamed) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("cannot prepare the update executable: {error}"));
        }
    }
    let probe = install_dir.join(format!(
        ".dbear-update-probe-{}-{}",
        std::process::id(),
        now_nanos()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!(
                "the installation folder is not writable ({}): {error}",
                install_dir.display()
            ));
        }
    }
    Ok(PreparedUpdate {
        archive: archive.to_path_buf(),
        payload,
        staging,
        install_dir: install_dir.to_path_buf(),
        launcher: launcher.to_string(),
    })
}

/// Download the release ZIP and prepare it for the restart.
async fn download_and_prepare(
    url: String,
    archive: PathBuf,
    current_version: String,
    on_progress: impl FnMut(u64, Option<u64>) + Send + 'static,
) -> Result<PreparedUpdate, String> {
    let headers = [
        ("User-Agent", format!("DBear/{current_version}")),
        ("Accept", "application/octet-stream".to_string()),
    ];
    let response = request_following_redirects(
        &url,
        &headers,
        Duration::from_secs(15),
        Duration::from_secs(60),
    )
    .await?;
    if !response.is_success() {
        let status = response.status;
        let body = response.text(4096).await.unwrap_or_default();
        let detail = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let detail: String = detail.chars().take(200).collect();
        return Err(if detail.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {detail}")
        });
    }
    let bytes = response
        .bytes_with_progress(MAX_UPDATE_ARCHIVE_BYTES, on_progress)
        .await?;
    if bytes.is_empty() {
        return Err("the downloaded update archive is empty".to_string());
    }
    // Integrity: when the release ships a `checksums.txt` next to the archive, the downloaded
    // ZIP must match its SHA-256 line — a mirror that re-serves a different archive is rejected
    // before anything is extracted or executed. Releases without the file skip the check (the
    // archive layout checks in `prepare_update` still apply).
    let archive_name = archive
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(expected) = fetch_expected_checksum(&url, &headers, &archive_name).await {
        let digest = sha2::Sha256::digest(&bytes);
        let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        if !expected.eq_ignore_ascii_case(&actual) {
            return Err(format!(
                "the downloaded archive failed its SHA-256 check (expected {expected}, got {actual})"
            ));
        }
    }
    if let Some(parent) = archive.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create the update folder: {error}"))?;
    }
    std::fs::write(&archive, &bytes)
        .map_err(|error| format!("cannot save the update archive: {error}"))?;
    let (install_dir, launcher) = current_installation()?;
    let archive_for_task = archive.clone();
    let install_for_task = install_dir.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_update(&archive_for_task, &install_for_task, &launcher)
    })
    .await
    .map_err(|error| format!("the update preparation task failed: {error}"))??;
    Ok(prepared)
}

/// The expected SHA-256 for `archive_name` from the release's `checksums.txt`, when the release
/// ships one (earlier releases do not; `None` skips the check). The file sits next to the
/// archive in the release's download folder and follows the same mirrors/redirects.
async fn fetch_expected_checksum(
    zip_url: &str,
    headers: &[(&str, String)],
    archive_name: &str,
) -> Option<String> {
    if archive_name.is_empty() {
        return None;
    }
    let (base, _) = zip_url.rsplit_once('/')?;
    let checksum_url = format!("{base}/checksums.txt");
    let response = request_following_redirects(
        &checksum_url,
        headers,
        Duration::from_secs(15),
        Duration::from_secs(60),
    )
    .await
    .ok()?;
    if !response.is_success() {
        return None;
    }
    let body = response.text(64 * 1024).await.ok()?;
    checksum_line_for(&body, archive_name)
}

/// The expected hash for `archive_name` in a `sha256sum` listing (`<64 hex chars>` whitespace
/// `<name>`, an indicator `*` marks binary mode), lowercased. `None` when no line names the
/// archive or the hash is not 64 hex characters.
fn checksum_line_for(body: &str, archive_name: &str) -> Option<String> {
    for line in body.lines() {
        let Some((hash, name)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let hash = hash.trim();
        let name = name.trim().trim_start_matches('*');
        if name.eq_ignore_ascii_case(archive_name)
            && hash.len() == 64
            && hash.chars().all(|character| character.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Start the detached PowerShell helper that replaces the application files after this process
/// exits and launches the new executable with `DBEAR_RESTARTED` (so the single-instance mutex
/// retries instead of exiting immediately).
#[cfg(target_os = "windows")]
fn spawn_update_helper(prepared: &PreparedUpdate) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let system_root = std::env::var_os("SystemRoot")
        .ok_or_else(|| "cannot locate Windows PowerShell".to_string())?;
    let powershell = PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if !powershell.is_file() {
        return Err(format!(
            "Windows PowerShell is not available: {}",
            powershell.display()
        ));
    }
    let script = prepared.staging.join("update-windows.ps1");
    std::fs::write(&script, UPDATE_HELPER_SCRIPT)
        .map_err(|error| format!("cannot write the update script: {error}"))?;
    let log_path = prepared.staging.join("update.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("cannot open the update log: {error}"))?;
    let log_err = log
        .try_clone()
        .map_err(|error| format!("cannot open the update log: {error}"))?;
    let mut command = Command::new(&powershell);
    command
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(&script)
        .current_dir(&prepared.staging)
        .env("DBEAR_UPDATE_PAYLOAD", &prepared.payload)
        .env("DBEAR_UPDATE_HOME", &prepared.install_dir)
        .env("DBEAR_UPDATE_LAUNCHER", &prepared.launcher)
        .env("DBEAR_UPDATE_PID", std::process::id().to_string())
        .env("DBEAR_UPDATE_ARCHIVE", &prepared.archive)
        .env(
            "DBEAR_UPDATE_MSG_TITLE",
            t!("update.helper.title").to_string(),
        )
        .env(
            "DBEAR_UPDATE_MSG_FAILED",
            t!("update.helper.failed").to_string(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .creation_flags(CREATE_NO_WINDOW);
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("cannot start the update helper: {error}"))
}

enum DownloadEvent {
    Progress { received: u64, total: Option<u64> },
    Done(Result<PreparedUpdate, String>),
}

impl AppView {
    /// Help → 检查更新...: open the update dialog and check the configured repository.
    pub(super) fn check_for_updates(&mut self, cx: &mut Context<'_, Self>) {
        let repo_url = self.update_repo_url.clone();
        self.start_update_check(UpdateTrigger::Dialog, repo_url, cx);
    }

    /// Start a check for `repo_url`; `trigger` decides whether an available release opens the
    /// dialog (see [`UpdateTrigger`]). A newer check supersedes an older in-flight one.
    pub(super) fn start_update_check(
        &mut self,
        trigger: UpdateTrigger,
        repo_url: String,
        cx: &mut Context<'_, Self>,
    ) {
        if trigger == UpdateTrigger::Dialog && self.update_dialog.is_none() {
            self.update_dialog = Some(UpdateDialogState::default());
        }
        self.update_check_generation = self.update_check_generation.wrapping_add(1);
        let generation = self.update_check_generation;
        self.update_phase = UpdatePhase::Checking;
        cx.notify();
        let runtime = self.runtime.clone();
        let current_version = APP_VERSION.to_string();
        cx.spawn(async move |this, cx| {
            let result = runtime
                .spawn(async move { check_update(&repo_url, &current_version).await })
                .await;
            let result = match result {
                Ok(result) => result,
                Err(error) => Err(format!("the update check task failed: {error}")),
            };
            let _ = this.update(cx, |app, cx| {
                if app.update_check_generation != generation {
                    return;
                }
                match result {
                    Ok(UpdateOutcome::UpToDate { latest }) => {
                        app.update_phase = UpdatePhase::UpToDate { latest };
                    }
                    Ok(UpdateOutcome::Available(info)) => {
                        app.update_phase = UpdatePhase::Available(info.clone());
                        if app.update_download.version().is_some_and(|downloaded| {
                            !downloaded.eq_ignore_ascii_case(info.tag.trim())
                        }) {
                            app.update_download = UpdateDownload::Idle;
                            // Invalidate an in-flight download of the superseded version:
                            // without this its late Done result would resurrect a Ready
                            // state the new release just discarded, and the 升级 button
                            // would stay silently swallowed by the Ready guard.
                            app.update_download_generation =
                                app.update_download_generation.wrapping_add(1);
                        }
                        let ignored = app
                            .update_ignored_version
                            .eq_ignore_ascii_case(info.tag.trim());
                        if trigger == UpdateTrigger::Startup
                            && app.update_dialog.is_none()
                            && !ignored
                        {
                            app.update_dialog = Some(UpdateDialogState {
                                auto: true,
                                ignore: false,
                            });
                        }
                    }
                    Err(error) => {
                        app.update_phase = UpdatePhase::Failed(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The open update dialog's 重试 button: check again, keeping the dialog's mode.
    pub(super) fn retry_update_check(&mut self, cx: &mut Context<'_, Self>) {
        let repo_url = self.update_repo_url.clone();
        self.start_update_check(UpdateTrigger::Dialog, repo_url, cx);
    }

    /// Close the update dialog; a ticked 忽略此版本 remembers the tag so the startup check stays
    /// quiet about it (DBeaver's `suppressUpdateCheck.<version>`).
    pub(super) fn close_update_dialog(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.update_dialog.take()
            && dialog.ignore
            && let UpdatePhase::Available(info) = &self.update_phase
        {
            self.update_ignored_version = info.tag.clone();
            self.schedule_settings_save(cx);
        }
        cx.notify();
    }

    /// Toggle the update dialog's 忽略此版本 check box.
    pub(super) fn toggle_update_ignore(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(dialog) = self.update_dialog.as_mut() {
            dialog.ignore = !dialog.ignore;
            cx.notify();
        }
    }

    /// Options → 更新's 立即检查更新: check the staged repository and show the result on the page.
    pub(super) fn check_for_updates_from_options(&mut self, cx: &mut Context<'_, Self>) {
        let repo_url = self.options_update_repo_url.clone();
        self.start_update_check(UpdateTrigger::Options, repo_url, cx);
    }

    /// 关于 → 检查更新: jump to the 更新 page and check the staged repository.
    pub(super) fn open_update_page_and_check(&mut self, cx: &mut Context<'_, Self>) {
        self.options_section = OptionsSection::Update;
        self.check_for_updates_from_options(cx);
    }

    /// The download flow state when it belongs to the release `version`.
    pub(super) fn update_download_for(&self, version: &str) -> Option<&UpdateDownload> {
        (self.update_download.version() == Some(version)).then_some(&self.update_download)
    }

    /// 升级...: download the release ZIP and prepare it, then offer 立即重启.
    pub(super) fn start_update_download(&mut self, from_dialog: bool, cx: &mut Context<'_, Self>) {
        let UpdatePhase::Available(info) = &self.update_phase else {
            return;
        };
        if matches!(
            self.update_download,
            UpdateDownload::Downloading { .. }
                | UpdateDownload::Ready { .. }
                | UpdateDownload::Restarting { .. }
        ) {
            return;
        }
        let version = info.tag.clone();
        let zip_url = info.zip_url.clone();
        let zip_name = info.zip_name.clone();
        if from_dialog && self.update_dialog.is_none() {
            self.update_dialog = Some(UpdateDialogState::default());
        }
        self.update_download_generation = self.update_download_generation.wrapping_add(1);
        let generation = self.update_download_generation;
        self.update_download = UpdateDownload::Downloading {
            version: version.clone(),
            received: 0,
            total: None,
            from_dialog,
        };
        cx.notify();
        let runtime = self.runtime.clone();
        let archive = updates_root().join(archive_file_name(&zip_name, &version));
        let current_version = APP_VERSION.to_string();
        let progress_version = version.clone();
        cx.spawn(async move |this, cx| {
            let (event_tx, mut event_rx) = mpsc::unbounded_channel::<DownloadEvent>();
            let progress_tx = event_tx.clone();
            runtime.spawn(async move {
                let mut last_sent = 0u64;
                let result = download_and_prepare(
                    zip_url,
                    archive,
                    current_version,
                    move |received, total| {
                        if received == 0
                            || received.saturating_sub(last_sent) >= 128 * 1024
                            || total.is_some_and(|total| received >= total)
                        {
                            last_sent = received;
                            let _ = progress_tx.send(DownloadEvent::Progress { received, total });
                        }
                    },
                )
                .await;
                let _ = event_tx.send(DownloadEvent::Done(result));
            });
            while let Some(event) = event_rx.recv().await {
                match event {
                    DownloadEvent::Progress { received, total } => {
                        let sent = this.update(cx, |app, cx| {
                            if app.update_download_generation != generation {
                                return;
                            }
                            if let UpdateDownload::Downloading {
                                version: active,
                                received: current,
                                total: current_total,
                                ..
                            } = &mut app.update_download
                                && *active == progress_version
                            {
                                *current = received;
                                *current_total = total;
                                cx.notify();
                            }
                        });
                        if sent.is_err() {
                            break;
                        }
                    }
                    DownloadEvent::Done(result) => {
                        let _ = this.update(cx, |app, cx| {
                            app.finish_update_download(generation, version.clone(), result, cx)
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn finish_update_download(
        &mut self,
        generation: u64,
        version: String,
        result: Result<PreparedUpdate, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.update_download_generation != generation {
            return;
        }
        let from_dialog = matches!(
            &self.update_download,
            UpdateDownload::Downloading {
                from_dialog: true,
                ..
            }
        );
        match result {
            Ok(prepared) => {
                self.update_download = UpdateDownload::Ready {
                    version,
                    archive: prepared.archive,
                    payload: prepared.payload,
                    staging: prepared.staging,
                    install_dir: prepared.install_dir,
                    launcher: prepared.launcher,
                };
            }
            Err(error) => {
                self.update_download = UpdateDownload::Failed { version, error };
            }
        }
        if from_dialog && self.update_dialog.is_none() {
            self.update_dialog = Some(UpdateDialogState::default());
        }
        cx.notify();
    }

    /// 立即重启: start the update helper and quit so it can replace the executable, then launch
    /// the new version.
    pub(super) fn restart_to_apply_update(&mut self, cx: &mut Context<'_, Self>) {
        let UpdateDownload::Ready {
            version,
            archive,
            payload,
            staging,
            install_dir,
            launcher,
        } = self.update_download.clone()
        else {
            return;
        };
        #[cfg(target_os = "windows")]
        {
            let prepared = PreparedUpdate {
                archive,
                payload,
                staging,
                install_dir,
                launcher,
            };
            match spawn_update_helper(&prepared) {
                Ok(()) => {
                    self.update_download = UpdateDownload::Restarting { version };
                    cx.notify();
                    cx.quit();
                }
                Err(error) => {
                    self.update_download = UpdateDownload::Failed { version, error };
                    cx.notify();
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (version, archive, payload, staging, install_dir, launcher);
            self.update_download = UpdateDownload::Idle;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(url: &str) -> RepoRef {
        parse_repo(url).expect("repository URL")
    }

    #[test]
    fn release_api_url_uses_github_and_the_mirror_api_host() {
        let github = repo(dbear_config::DEFAULT_UPDATE_REPO_URL);
        assert_eq!(
            api_url(&github),
            "https://api.github.com/repos/yunluo/DBear/releases/latest"
        );
        let mirror = repo(MIRROR_UPDATE_REPO_URL);
        assert_eq!(
            api_url(&mirror),
            "https://api.gh.gitcafe.ink/repos/yunluo/DBear/releases/latest"
        );
        assert_eq!(mirror.base_url(), MIRROR_UPDATE_REPO_URL);
        let api_repo = repo("https://api.example.com/owner/repo");
        assert_eq!(
            api_url(&api_repo),
            "https://api.example.com/repos/owner/repo/releases/latest"
        );
        let local = repo("http://127.0.0.1:8765/yunluo/DBear");
        assert_eq!(local.base_url(), "http://127.0.0.1:8765/yunluo/DBear");
        assert_eq!(
            api_url(&local),
            "http://api.127.0.0.1:8765/repos/yunluo/DBear/releases/latest"
        );
    }

    #[test]
    fn versions_compare_like_semver() {
        assert_eq!(compare_versions("v0.1.35", "0.1.34"), Ordering::Greater);
        assert_eq!(compare_versions("v0.1.34", "v0.1.34"), Ordering::Equal);
        assert_eq!(compare_versions("0.1.34", "0.1.35"), Ordering::Less);
        assert_eq!(compare_versions("v0.2", "0.1.99"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.0", "0.9.9"), Ordering::Greater);
        assert_eq!(compare_versions("v0.1.34-rc.1", "0.1.34"), Ordering::Less);
        assert_eq!(
            compare_versions("v0.1.35-beta.2", "v0.1.35-beta.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("v0.1.35", "v0.1.35-rc.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("v0.1.35+build.7", "v0.1.35"),
            Ordering::Equal
        );
    }

    #[test]
    fn parses_a_release_and_rewrites_mirror_links() {
        let body = r#"{
            "tag_name": "v0.1.35",
            "html_url": "https://github.com/yunluo/DBear/releases/tag/v0.1.35",
            "body": "<!-- dbear:changelog -->\n### Changelog\n\n- fixed a bug",
            "published_at": "2026-12-27T08:00:00Z",
            "assets": [
                { "name": "checksums.txt", "browser_download_url": "https://github.com/yunluo/DBear/releases/download/v0.1.35/checksums.txt" },
                { "name": "DBear-0.1.35-windows-x64.zip", "browser_download_url": "https://github.com/yunluo/DBear/releases/download/v0.1.35/DBear-0.1.35-windows-x64.zip" }
            ]
        }"#;
        let mirror = repo(MIRROR_UPDATE_REPO_URL);
        let UpdateOutcome::Available(info) =
            parse_release(&mirror, body, "0.1.34").expect("release")
        else {
            panic!("v0.1.35 must be newer than 0.1.34");
        };
        assert_eq!(info.tag, "v0.1.35");
        assert_eq!(
            info.release_url,
            "https://gh.gitcafe.ink/yunluo/DBear/releases/tag/v0.1.35"
        );
        assert_eq!(info.zip_name, "DBear-0.1.35-windows-x64.zip");
        assert_eq!(
            info.zip_url,
            "https://gh.gitcafe.ink/yunluo/DBear/releases/download/v0.1.35/DBear-0.1.35-windows-x64.zip"
        );
        assert_eq!(info.notes, "### Changelog\n\n- fixed a bug");
        assert_eq!(info.published_at, "2026-12-27T08:00:00Z");

        let github = repo(dbear_config::DEFAULT_UPDATE_REPO_URL);
        assert_eq!(
            parse_release(&github, body, "0.1.35").expect("release"),
            UpdateOutcome::UpToDate {
                latest: "v0.1.35".to_string()
            }
        );
    }

    #[test]
    fn release_redirect_names_the_tag_and_keeps_the_selected_host() {
        assert_eq!(
            tag_from_release_location("https://github.com/yunluo/DBear/releases/tag/v0.1.34"),
            Some("v0.1.34".to_string())
        );
        assert_eq!(
            tag_from_release_location(
                "https://gh.gitcafe.ink/yunluo/DBear/releases/tag/v0.1.35?x=1"
            ),
            Some("v0.1.35".to_string())
        );
        assert_eq!(
            tag_from_release_location("https://github.com/yunluo/DBear/releases"),
            None
        );

        let mirror = repo(MIRROR_UPDATE_REPO_URL);
        assert_eq!(
            release_url_from_location(
                &mirror,
                "https://github.com/yunluo/DBear/releases/tag/v0.1.35"
            ),
            "https://gh.gitcafe.ink/yunluo/DBear/releases/tag/v0.1.35"
        );
        assert_eq!(
            release_url_from_location(&mirror, "/yunluo/DBear/releases/tag/v0.1.35"),
            "https://gh.gitcafe.ink/yunluo/DBear/releases/tag/v0.1.35"
        );
    }

    #[test]
    fn malformed_repository_urls_are_rejected() {
        assert!(parse_repo("github.com/yunluo/DBear").is_err());
        assert!(parse_repo("https://github.com/yunluo").is_err());
        assert!(parse_repo("https://github.com/yunluo/DBear/extra").is_err());
        assert_eq!(repo("https://github.com/yunluo/DBear.git").repo, "DBear");
    }

    #[test]
    fn a_release_without_assets_derives_the_conventional_archive_name() {
        let body = r#"{ "tag_name": "v0.1.36",
            "html_url": "https://github.com/yunluo/DBear/releases/tag/v0.1.36",
            "assets": [] }"#;
        let mirror = repo(MIRROR_UPDATE_REPO_URL);
        let UpdateOutcome::Available(info) =
            parse_release(&mirror, body, "0.1.34").expect("release")
        else {
            panic!("v0.1.36 must be newer than 0.1.34");
        };
        assert_eq!(info.zip_name, "DBear-0.1.36-windows-x64.zip");
        assert_eq!(
            info.zip_url,
            "https://gh.gitcafe.ink/yunluo/DBear/releases/download/v0.1.36/DBear-0.1.36-windows-x64.zip"
        );
        assert_eq!(
            conventional_zip(&mirror, "v0.1.37"),
            (
                "DBear-0.1.37-windows-x64.zip".to_string(),
                "https://gh.gitcafe.ink/yunluo/DBear/releases/download/v0.1.37/DBear-0.1.37-windows-x64.zip"
                    .to_string()
            )
        );
    }

    #[test]
    fn redirects_resolve_against_the_request_url() {
        let https =
            http_io::parse_url("https://github.com/yunluo/DBear/releases/download/v0.1.35/x.zip")
                .expect("url");
        assert_eq!(
            resolve_redirect(
                &https,
                "https://release-assets.githubusercontent.com/a?sig=1"
            ),
            "https://release-assets.githubusercontent.com/a?sig=1"
        );
        assert_eq!(
            resolve_redirect(&https, "//cdn.example.com/asset.zip"),
            "https://cdn.example.com/asset.zip"
        );
        assert_eq!(
            resolve_redirect(&https, "/yunluo/DBear/releases/tag/v0.1.35"),
            "https://github.com/yunluo/DBear/releases/tag/v0.1.35"
        );
        assert_eq!(
            resolve_redirect(&https, "other.zip"),
            "https://github.com/yunluo/DBear/releases/download/v0.1.35/other.zip"
        );
        let plain =
            http_io::parse_url("http://127.0.0.1:8765/yunluo/DBear/releases/latest").expect("url");
        assert_eq!(
            resolve_redirect(&plain, "/yunluo/DBear/releases/tag/v0.1.35"),
            "http://127.0.0.1:8765/yunluo/DBear/releases/tag/v0.1.35"
        );
    }

    #[test]
    fn archive_file_names_stay_inside_the_update_folder() {
        assert_eq!(
            archive_file_name("DBear-0.1.35-windows-x64.zip", "v0.1.35"),
            "DBear-0.1.35-windows-x64.zip"
        );
        assert_eq!(archive_file_name("..\\..\\evil.zip", "v0.1.35"), "evil.zip");
        assert_eq!(
            archive_file_name("C:\\Windows\\system32\\x.zip", "v0.1.35"),
            "x.zip"
        );
        assert_eq!(
            archive_file_name("", "v0.1.35"),
            "DBear-0.1.35-windows-x64.zip"
        );
        assert_eq!(
            archive_file_name("..", "v0.1.35"),
            "DBear-0.1.35-windows-x64.zip"
        );
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dbear-update-test-{label}-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;
        let file = std::fs::File::create(path).expect("zip file");
        let mut writer = zip::ZipWriter::new(file);
        for (name, bytes) in entries {
            writer
                .start_file(
                    *name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Stored),
                )
                .expect("start entry");
            writer.write_all(bytes).expect("write entry");
        }
        writer.finish().expect("finish zip");
    }

    #[test]
    fn prepare_update_extracts_validates_and_maps_the_launcher_name() {
        let dir = temp_test_dir("prepare-ok");
        let archive = dir.join("update.zip");
        write_zip(
            &archive,
            &[("DBear.exe", b"new-binary"), ("README.txt", b"notes")],
        );
        let install = dir.join("install");
        std::fs::create_dir_all(&install).expect("install dir");

        let prepared = prepare_update(&archive, &install, "DBear.exe").expect("prepared");
        assert_eq!(
            std::fs::read(prepared.payload.join("DBear.exe")).expect("payload exe"),
            b"new-binary"
        );
        assert!(prepared.payload.join("README.txt").is_file());
        assert!(
            std::fs::read_dir(&install)
                .expect("read install")
                .next()
                .is_none(),
            "the write probe leaves no file behind"
        );

        let renamed = prepare_update(&archive, &install, "MyDBear.exe").expect("renamed");
        assert!(renamed.payload.join("MyDBear.exe").is_file());
        assert!(!renamed.payload.join("DBear.exe").exists());
        assert!(renamed.staging.is_dir());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_update_rejects_missing_executables_and_unsafe_paths() {
        let dir = temp_test_dir("prepare-bad");
        let install = dir.join("install");
        std::fs::create_dir_all(&install).expect("install dir");

        let missing = dir.join("missing.zip");
        write_zip(&missing, &[("README.txt", b"no exe")]);
        let error = prepare_update(&missing, &install, "DBear.exe").expect_err("missing exe");
        assert!(error.contains("DBear.exe"), "unexpected error: {error}");
        assert!(
            std::fs::read_dir(&dir)
                .expect("read dir")
                .filter_map(Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().starts_with("staging-")),
            "a rejected archive leaves no staging folder behind"
        );

        let unsafe_zip = dir.join("unsafe.zip");
        write_zip(
            &unsafe_zip,
            &[("DBear.exe", b"exe"), ("../evil.txt", b"escape")],
        );
        let error = prepare_update(&unsafe_zip, &install, "DBear.exe").expect_err("unsafe path");
        assert!(error.contains("unsafe path"), "unexpected error: {error}");
        assert!(!dir.join("evil.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_listing_finds_the_archive_line() {
        let hash = "a".repeat(64);
        let body = format!(
            "{hash}  DBear-0.1.36-windows-x64.zip\nb64ish  other.zip\n\n{hash} *dbear-0.1.36-windows-x64.zip\n"
        );
        assert_eq!(
            checksum_line_for(&body, "DBear-0.1.36-windows-x64.zip").as_deref(),
            Some(hash.as_str())
        );
        // Binary-mode indicator (`*`) and case differences still match; a short hash does not.
        assert_eq!(
            checksum_line_for(&body, "dbear-0.1.36-windows-x64.zip").as_deref(),
            Some(hash.as_str())
        );
        assert_eq!(checksum_line_for(&body, "other.zip"), None);
        assert_eq!(checksum_line_for("", "DBear-0.1.36-windows-x64.zip"), None);
    }
}

//! Online update check (DBeaver's `DBeaverVersionChecker` / `VersionUpdateDialog`).
//!
//! Queries the latest GitHub release of the configured repository and compares its tag with this
//! build's version. 选项 → 更新 can point the check at GitHub or at the `gh.gitcafe.ink` mirror;
//! a mirror's REST API lives on `api.<host>` and its `/releases/latest` page redirects to the
//! release tag just like GitHub's. Anonymous GitHub API quota is small (and shared by all mirror
//! visitors), so when the API call fails the redirect supplies the version alone.

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::http_io;
use super::*;

/// This build's version, from the workspace `Cargo.toml`.
pub(super) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The alternate GitHub mirror offered in 选项 → 更新.
pub(super) const MIRROR_UPDATE_REPO_URL: &str = "https://gh.gitcafe.ink/yunluo/DBear";

/// The latest release reported by the update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UpdateInfo {
    /// The release tag as published (e.g. `v0.1.35`).
    pub(super) tag: String,
    /// The release page (rewritten to the selected mirror host when one is in use).
    pub(super) release_url: String,
    /// The installer download link, or the release page when the release carries no asset.
    pub(super) download_url: String,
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

/// A parsed repository page URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoRef {
    scheme: String,
    host: String,
    owner: String,
    repo: String,
}

impl RepoRef {
    fn base_url(&self) -> String {
        format!(
            "{}://{}/{}/{}",
            self.scheme, self.host, self.owner, self.repo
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
            repo.scheme, repo.host, repo.owner, repo.repo
        )
    } else {
        format!(
            "{}://api.{}/repos/{}/{}/releases/latest",
            repo.scheme, repo.host, repo.owner, repo.repo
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
            return format!("{}://{}/{}", repo.scheme, repo.host, rest);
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

/// Pick the Windows installer asset (the release publishes `DBear-<version>-windows-x64.zip`),
/// or the first asset when none is named for Windows.
fn release_asset_url(value: &Value, repo: &RepoRef) -> Option<String> {
    let assets = value.get("assets")?.as_array()?;
    let mut first = None;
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
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.contains("windows") {
            return Some(rewrite_link(url, repo));
        }
        if first.is_none() {
            first = Some(rewrite_link(url, repo));
        }
    }
    first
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
    let download_url = release_asset_url(&value, repo).unwrap_or_else(|| release_url.clone());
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
        download_url,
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
        format!("{}://{}{}", repo.scheme, repo.host, location)
    } else {
        format!("{}://{}/{}", repo.scheme, repo.host, location)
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
    .await;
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
    .await?;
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
    let info = UpdateInfo {
        tag: tag.clone(),
        release_url: release_url.clone(),
        download_url: release_url,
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
        assert_eq!(
            info.download_url,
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
}

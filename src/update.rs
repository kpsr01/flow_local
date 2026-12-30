use serde::Deserialize;
use std::time::Duration;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE_URL: &str = "https://github.com/kpsr01/flow_local/releases";
const LATEST_MANIFEST_URL: &str =
    "https://github.com/kpsr01/flow_local/releases/latest/download/latest.json";
const GITHUB_LATEST_API_URL: &str =
    "https://api.github.com/repos/kpsr01/flow_local/releases/latest";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateCheckOutcome {
    UpToDate { latest: Option<String> },
    UpdateAvailable { version: String, url: String },
    Error(String),
}

#[derive(Deserialize)]
struct LatestManifest {
    version: String,
    url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: Option<String>,
}

pub fn check_for_updates() -> UpdateCheckOutcome {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(12))
        .build();

    // 1. Prefer signed/hashed latest.json manifest from pack.ps1 releases
    if let Ok(resp) = agent
        .get(LATEST_MANIFEST_URL)
        .set("User-Agent", "FlowLocal")
        .call()
        && let Ok(body) = resp.into_string()
        && let Ok(manifest) = serde_json::from_str::<LatestManifest>(&body)
    {
        return compare_versions(
            &manifest.version,
            manifest
                .url
                .unwrap_or_else(|| RELEASES_PAGE_URL.to_string()),
        );
    }

    // 2. Fallback to GitHub Releases API
    match agent
        .get(GITHUB_LATEST_API_URL)
        .set("User-Agent", "FlowLocal")
        .call()
    {
        Ok(resp) => match resp.into_string() {
            Ok(body) => match serde_json::from_str::<GitHubRelease>(&body) {
                Ok(rel) => compare_versions(
                    &rel.tag_name,
                    rel.html_url
                        .unwrap_or_else(|| RELEASES_PAGE_URL.to_string()),
                ),
                Err(e) => UpdateCheckOutcome::Error(format!("Invalid release metadata: {e}")),
            },
            Err(e) => UpdateCheckOutcome::Error(format!("Failed reading update info: {e}")),
        },
        Err(ureq::Error::Status(404, _)) => UpdateCheckOutcome::UpToDate { latest: None },
        Err(err) => UpdateCheckOutcome::Error(format!("Could not reach GitHub: {err}")),
    }
}

fn compare_versions(remote: &str, url: String) -> UpdateCheckOutcome {
    let clean_remote = remote.trim().trim_start_matches(['v', 'V']);
    let Some(remote_v) = parse_semver(clean_remote) else {
        return UpdateCheckOutcome::Error(format!("Unrecognized version tag: {remote}"));
    };
    let current_v = parse_semver(CURRENT_VERSION).unwrap_or((0, 0, 0));
    if remote_v > current_v {
        UpdateCheckOutcome::UpdateAvailable {
            version: clean_remote.to_string(),
            url,
        }
    } else {
        UpdateCheckOutcome::UpToDate {
            latest: Some(clean_remote.to_string()),
        }
    }
}

pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver() {
        assert_eq!(parse_semver("v2.2.0"), Some((2, 2, 0)));
        assert_eq!(parse_semver("2.10.3-rc1"), Some((2, 10, 3)));
        assert_eq!(parse_semver("invalid"), None);
        assert_eq!(
            compare_versions("v99.0.0", "https://example.com".into()),
            UpdateCheckOutcome::UpdateAvailable {
                version: "99.0.0".into(),
                url: "https://example.com".into(),
            }
        );
        assert_eq!(
            compare_versions("0.1.0", "https://example.com".into()),
            UpdateCheckOutcome::UpToDate {
                latest: Some("0.1.0".into()),
            }
        );
    }
}

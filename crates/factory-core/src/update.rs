use std::ffi::OsString;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{FactoryError, Result};

pub const DEFAULT_GITHUB_REPO: &str = "adafia/factory";
pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";
pub const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub repo: String,
    pub api_base: String,
    pub current_version: String,
    pub target_version: Option<String>,
    pub include_prereleases: bool,
    pub check_only: bool,
    pub force: bool,
    pub target_triple: Option<String>,
    pub exe_path: Option<PathBuf>,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        let repo = std::env::var("FACTORY_UPDATE_REPO")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string());
        Self {
            repo,
            api_base: DEFAULT_GITHUB_API_BASE.to_string(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            target_version: None,
            include_prereleases: false,
            check_only: false,
            force: false,
            target_triple: None,
            exe_path: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    Updated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateReport {
    pub status: UpdateStatus,
    pub current_version: String,
    pub target_version: String,
    pub tag_name: String,
    pub asset_name: Option<String>,
    pub exe_path: Option<PathBuf>,
    pub cleaned_old_binary: bool,
    pub pending_old_cleanup: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Returns the supported release target triple for the current OS and CPU architecture.
pub fn current_target_triple() -> Option<&'static str> {
    target_triple_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn target_triple_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

pub fn expected_asset_name(tag_name: &str, target_triple: &str) -> String {
    let ext = if target_triple.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("factory-{tag_name}-{target_triple}.{ext}")
}

fn expected_binary_name(target_triple: &str) -> &'static str {
    if target_triple.contains("windows") {
        "factory.exe"
    } else {
        "factory"
    }
}

/// Computes the sibling `.old` backup path for a binary (e.g. `factory.old` or `factory.exe.old`).
pub fn backup_path_for(exe_path: &Path) -> PathBuf {
    append_suffix(exe_path, ".old")
}

fn staging_path_for(exe_path: &Path) -> PathBuf {
    append_suffix(exe_path, ".new")
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

/// Removes any leftover `.old` (or `.new`) binary next to the currently running executable.
///
/// Called automatically at CLI startup so Windows self-updates clean up their renamed
/// previous executable on the next invocation.
pub fn cleanup_stale_old_binary() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    cleanup_stale_old_binary_for(&exe)
}

pub fn cleanup_stale_old_binary_for(exe_path: &Path) -> bool {
    let old_path = backup_path_for(exe_path);
    let new_path = staging_path_for(exe_path);
    let _ = std::fs::remove_file(&new_path);

    if old_path.exists() {
        std::fs::remove_file(&old_path).is_ok()
    } else {
        false
    }
}

/// Checks GitHub Releases and (unless `check_only`) downloads, verifies SHA-256,
/// atomically replaces the running `factory` binary, and cleans up the old version.
pub async fn run_update(options: UpdateOptions) -> Result<UpdateReport> {
    let exe_path = match &options.exe_path {
        Some(p) => p.clone(),
        None => std::env::current_exe().map_err(|e| {
            FactoryError::Update(format!("failed to locate current executable: {e}"))
        })?,
    };

    // Clean up any stale `.old` binary left over from a prior Windows update
    let pre_cleaned = cleanup_stale_old_binary_for(&exe_path);

    let current_ver = parse_semver(&options.current_version)?;
    let allow_prerelease = options.include_prereleases || !current_ver.pre.is_empty();
    let target_triple = match &options.target_triple {
        Some(t) => t.clone(),
        None => current_target_triple()
            .ok_or_else(|| {
                FactoryError::Update(format!(
                    "unsupported platform {}/{}; install from source with `cargo install --git https://github.com/{} factory-cli --force`",
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    options.repo
                ))
            })?
            .to_string(),
    };

    let client = build_http_client(&options.current_version)?;
    let release = fetch_target_release(&client, &options, allow_prerelease).await?;
    let target_ver = parse_semver(&release.tag_name)?;

    let should_update = if options.force || options.target_version.is_some() {
        options.force || target_ver != current_ver
    } else {
        target_ver > current_ver
    };

    if !should_update {
        return Ok(UpdateReport {
            status: UpdateStatus::UpToDate,
            current_version: current_ver.to_string(),
            target_version: target_ver.to_string(),
            tag_name: release.tag_name,
            asset_name: None,
            exe_path: Some(exe_path),
            cleaned_old_binary: pre_cleaned,
            pending_old_cleanup: None,
        });
    }

    let asset_name = expected_asset_name(&release.tag_name, &target_triple);
    if options.check_only {
        return Ok(UpdateReport {
            status: UpdateStatus::UpdateAvailable,
            current_version: current_ver.to_string(),
            target_version: target_ver.to_string(),
            tag_name: release.tag_name,
            asset_name: Some(asset_name),
            exe_path: Some(exe_path),
            cleaned_old_binary: pre_cleaned,
            pending_old_cleanup: None,
        });
    }

    let asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .ok_or_else(|| {
            FactoryError::Update(format!(
                "release `{}` does not contain asset `{asset_name}`",
                release.tag_name
            ))
        })?;

    let checksums_asset = release
        .assets
        .iter()
        .find(|a| a.name == CHECKSUMS_ASSET_NAME)
        .ok_or_else(|| {
            FactoryError::Update(format!(
                "release `{}` is missing `{CHECKSUMS_ASSET_NAME}`; refusing unverified binary download",
                release.tag_name
            ))
        })?;

    let checksums_text = download_text(&client, &checksums_asset.browser_download_url).await?;
    let expected_sha256 = find_checksum(&checksums_text, &asset_name).ok_or_else(|| {
        FactoryError::Update(format!(
            "`{CHECKSUMS_ASSET_NAME}` in release `{}` has no checksum entry for `{asset_name}`",
            release.tag_name
        ))
    })?;

    let archive_bytes = download_bytes(&client, &asset.browser_download_url).await?;
    verify_sha256(&archive_bytes, &expected_sha256, &asset_name)?;

    let bin_name = expected_binary_name(&target_triple);
    let binary_bytes = extract_binary(&archive_bytes, &asset_name, bin_name)?;
    let (cleaned_old_binary, pending_old_cleanup) = replace_binary(&exe_path, &binary_bytes)?;

    Ok(UpdateReport {
        status: UpdateStatus::Updated,
        current_version: current_ver.to_string(),
        target_version: target_ver.to_string(),
        tag_name: release.tag_name,
        asset_name: Some(asset_name),
        exe_path: Some(exe_path),
        cleaned_old_binary,
        pending_old_cleanup,
    })
}

fn build_http_client(current_version: &str) -> Result<reqwest::Client> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/vnd.github+json"),
    );

    if let Ok(token) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN")) {
        let trimmed = token.trim();
        if !trimmed.is_empty()
            && let Ok(val) = reqwest::header::HeaderValue::from_str(&format!("Bearer {trimmed}"))
        {
            headers.insert(reqwest::header::AUTHORIZATION, val);
        }
    }

    reqwest::Client::builder()
        .user_agent(format!("factory/{current_version}"))
        .default_headers(headers)
        .build()
        .map_err(|e| FactoryError::Update(format!("failed to initialize HTTP client: {e}")))
}

async fn fetch_target_release(
    client: &reqwest::Client,
    options: &UpdateOptions,
    allow_prerelease: bool,
) -> Result<GithubRelease> {
    let base = options.api_base.trim_end_matches('/');

    if let Some(requested) = &options.target_version {
        let tag = normalize_tag(requested);
        let url = format!("{base}/repos/{}/releases/tags/{tag}", options.repo);
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| FactoryError::Update(format!("failed to query `{url}`: {e}")))?;

        if !resp.status().is_success() {
            return Err(FactoryError::Update(format!(
                "release `{tag}` not found at `{url}` (HTTP {})",
                resp.status()
            )));
        }

        let release: GithubRelease = resp
            .json()
            .await
            .map_err(|e| FactoryError::Update(format!("invalid release JSON from `{url}`: {e}")))?;
        if release.draft {
            return Err(FactoryError::Update(format!(
                "release `{tag}` is still a draft"
            )));
        }
        return Ok(release);
    }

    let url = format!("{base}/repos/{}/releases?per_page=30", options.repo);
    let resp =
        client.get(&url).send().await.map_err(|e| {
            FactoryError::Update(format!("failed to query releases at `{url}`: {e}"))
        })?;

    if !resp.status().is_success() {
        return Err(FactoryError::Update(format!(
            "failed to list releases from `{url}` (HTTP {})",
            resp.status()
        )));
    }

    let releases: Vec<GithubRelease> = resp
        .json()
        .await
        .map_err(|e| FactoryError::Update(format!("invalid releases JSON from `{url}`: {e}")))?;

    select_latest_release(releases, allow_prerelease).ok_or_else(|| {
        if allow_prerelease {
            FactoryError::Update(format!(
                "no published releases found for `{}`",
                options.repo
            ))
        } else {
            FactoryError::Update(format!(
                "no stable releases found for `{}` (pass `--pre` to include pre-releases)",
                options.repo
            ))
        }
    })
}

fn select_latest_release(
    releases: Vec<GithubRelease>,
    allow_prerelease: bool,
) -> Option<GithubRelease> {
    releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let ver = parse_semver(&r.tag_name).ok()?;
            let is_pre = r.prerelease || !ver.pre.is_empty();
            if is_pre && !allow_prerelease {
                return None;
            }
            Some((ver, r))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

async fn download_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| FactoryError::Update(format!("failed to download `{url}`: {e}")))?;
    if !resp.status().is_success() {
        return Err(FactoryError::Update(format!(
            "download `{url}` failed (HTTP {})",
            resp.status()
        )));
    }
    resp.bytes().await.map(|b| b.to_vec()).map_err(|e| {
        FactoryError::Update(format!("failed reading response body from `{url}`: {e}"))
    })
}

async fn download_text(client: &reqwest::Client, url: &str) -> Result<String> {
    let bytes = download_bytes(client, url).await?;
    String::from_utf8(bytes)
        .map_err(|e| FactoryError::Update(format!("invalid UTF-8 in `{url}`: {e}")))
}

pub fn parse_semver(raw: &str) -> Result<Version> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    Version::parse(trimmed)
        .map_err(|e| FactoryError::Update(format!("invalid semantic version `{raw}`: {e}")))
}

fn normalize_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('v') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn find_checksum(checksums_text: &str, asset_name: &str) -> Option<String> {
    for line in checksums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == asset_name {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str, asset_name: &str) -> Result<()> {
    let actual = compute_sha256_hex(bytes);
    if actual != expected_hex.to_ascii_lowercase() {
        return Err(FactoryError::Update(format!(
            "SHA-256 mismatch for `{asset_name}`: expected {expected_hex}, got {actual}"
        )));
    }
    Ok(())
}

pub fn extract_binary(
    archive_bytes: &[u8],
    asset_name: &str,
    binary_name: &str,
) -> Result<Vec<u8>> {
    if asset_name.ends_with(".zip") {
        extract_from_zip(archive_bytes, binary_name)
    } else if asset_name.ends_with(".tar.gz") || asset_name.ends_with(".tgz") {
        extract_from_tar_gz(archive_bytes, binary_name)
    } else {
        Err(FactoryError::Update(format!(
            "unsupported archive format for `{asset_name}`"
        )))
    }
}

fn extract_from_tar_gz(archive_bytes: &[u8], binary_name: &str) -> Result<Vec<u8>> {
    let decoder = GzDecoder::new(Cursor::new(archive_bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| FactoryError::Update(format!("failed to read tar.gz archive: {e}")))?;

    for entry in entries {
        let mut entry =
            entry.map_err(|e| FactoryError::Update(format!("corrupt tar.gz entry: {e}")))?;
        let path = entry
            .path()
            .map_err(|e| FactoryError::Update(format!("invalid tar.gz entry path: {e}")))?;
        if path.file_name().and_then(|n| n.to_str()) == Some(binary_name) {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            return Ok(buf);
        }
    }

    Err(FactoryError::Update(format!(
        "archive did not contain `{binary_name}`"
    )))
}

fn extract_from_zip(archive_bytes: &[u8], binary_name: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|e| FactoryError::Update(format!("failed to read zip archive: {e}")))?;

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| FactoryError::Update(format!("corrupt zip entry #{i}: {e}")))?;
        let matches = file
            .enclosed_name()
            .and_then(|p| p.file_name().map(|n| n == binary_name))
            .unwrap_or(false);
        if matches {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            return Ok(buf);
        }
    }

    Err(FactoryError::Update(format!(
        "zip archive did not contain `{binary_name}`"
    )))
}

/// Atomically swaps `current_exe` with `new_bytes` and removes the old binary.
///
/// Returns `(cleaned_old_binary, pending_old_cleanup)`. On Unix the old binary is unlinked
/// immediately; on Windows if the OS holds an active lock on the renamed `.old` executable,
/// `pending_old_cleanup` reports its path so the next invocation cleans it up automatically.
pub fn replace_binary(current_exe: &Path, new_bytes: &[u8]) -> Result<(bool, Option<PathBuf>)> {
    let staging = staging_path_for(current_exe);
    let backup = backup_path_for(current_exe);

    if let Some(parent) = current_exe.parent() {
        std::fs::create_dir_all(parent)?;
    }

    std::fs::write(&staging, new_bytes)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))?;
    }

    // Clear any stale backup path before renaming current -> backup
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }

    let had_existing = current_exe.exists();
    if had_existing && let Err(e) = std::fs::rename(current_exe, &backup) {
        let _ = std::fs::remove_file(&staging);
        return Err(FactoryError::Update(format!(
            "failed to move current binary {} aside: {e}",
            current_exe.display()
        )));
    }

    if let Err(e) = std::fs::rename(&staging, current_exe) {
        // Roll back so the user is never left without a working binary
        if had_existing {
            let _ = std::fs::rename(&backup, current_exe);
        }
        let _ = std::fs::remove_file(&staging);
        return Err(FactoryError::Update(format!(
            "failed to install new binary at {}: {e}",
            current_exe.display()
        )));
    }

    if !had_existing {
        return Ok((false, None));
    }

    match std::fs::remove_file(&backup) {
        Ok(()) => Ok((true, None)),
        Err(_) => Ok((false, Some(backup))),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn make_tar_gz(filename: &str, content: &[u8]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, filename, content).unwrap();
        let encoder = tar.into_inner().unwrap();
        encoder.finish().unwrap()
    }

    fn make_zip(filename: &str, content: &[u8]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(filename, options).unwrap();
            zip.write_all(content).unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn selects_latest_release_respecting_prerelease_and_drafts() {
        let releases = vec![
            GithubRelease {
                tag_name: "v0.2.0".to_string(),
                draft: true,
                prerelease: false,
                assets: vec![],
            },
            GithubRelease {
                tag_name: "v0.1.0-alpha.2".to_string(),
                draft: false,
                prerelease: true,
                assets: vec![],
            },
            GithubRelease {
                tag_name: "v0.1.0-alpha.1".to_string(),
                draft: false,
                prerelease: true,
                assets: vec![],
            },
            GithubRelease {
                tag_name: "v0.0.9".to_string(),
                draft: false,
                prerelease: false,
                assets: vec![],
            },
        ];

        let stable = select_latest_release(releases.clone(), false).unwrap();
        assert_eq!(stable.tag_name, "v0.0.9");

        let with_pre = select_latest_release(releases, true).unwrap();
        assert_eq!(with_pre.tag_name, "v0.1.0-alpha.2");
    }

    #[test]
    fn checksum_lookup_and_verification() {
        let payload = b"factory-binary-bytes";
        let hash = compute_sha256_hex(payload);
        let sums = format!(
            "# comment\n{hash}  factory-v0.1.0-aarch64-apple-darwin.tar.gz\n0000  other.zip\n"
        );

        let found = find_checksum(&sums, "factory-v0.1.0-aarch64-apple-darwin.tar.gz").unwrap();
        assert_eq!(found, hash);
        assert!(verify_sha256(payload, &found, "test.tar.gz").is_ok());

        let err = verify_sha256(b"tampered", &found, "test.tar.gz").unwrap_err();
        assert!(matches!(err, FactoryError::Update(msg) if msg.contains("SHA-256 mismatch")));
    }

    #[test]
    fn extracts_binary_from_tar_gz_and_zip() {
        let tgz = make_tar_gz("factory-v0.1.0/factory", b"unix-bin");
        let extracted_unix = extract_binary(&tgz, "factory.tar.gz", "factory").unwrap();
        assert_eq!(extracted_unix, b"unix-bin");

        let zip_bytes = make_zip("factory-v0.1.0/factory.exe", b"win-bin");
        let extracted_win = extract_binary(&zip_bytes, "factory.zip", "factory.exe").unwrap();
        assert_eq!(extracted_win, b"win-bin");
    }

    #[test]
    fn replace_binary_swaps_and_cleans_up_old_version() {
        let dir = TempDir::new().unwrap();
        let exe = dir.path().join("factory");
        std::fs::write(&exe, b"old-version").unwrap();

        let (cleaned, pending) = replace_binary(&exe, b"new-version").unwrap();
        assert!(cleaned);
        assert!(pending.is_none());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new-version");
        assert!(!backup_path_for(&exe).exists());
        assert!(!staging_path_for(&exe).exists());

        // Simulate leftover `.old` (as happens on Windows while old exe was locked)
        let stale_old = backup_path_for(&exe);
        std::fs::write(&stale_old, b"locked-old-exe").unwrap();
        assert!(cleanup_stale_old_binary_for(&exe));
        assert!(!stale_old.exists());
    }

    #[tokio::test]
    async fn end_to_end_self_update_downloads_verifies_swaps_and_cleans_old() {
        let dir = TempDir::new().unwrap();
        let target_triple = if cfg!(windows) {
            "x86_64-pc-windows-msvc"
        } else {
            "aarch64-apple-darwin"
        };
        let bin_name = expected_binary_name(target_triple);
        let asset_name = expected_asset_name("v0.1.0-alpha.2", target_triple);

        let exe_path = dir.path().join(bin_name);
        std::fs::write(&exe_path, b"old-binary-v1").unwrap();

        let archive_bytes = if asset_name.ends_with(".zip") {
            make_zip(bin_name, b"new-binary-v2")
        } else {
            make_tar_gz(bin_name, b"new-binary-v2")
        };
        let sha = compute_sha256_hex(&archive_bytes);
        let checksums = format!("{sha}  {asset_name}\n").into_bytes();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let releases_json = serde_json::json!([
            {
                "tag_name": "v0.1.0-alpha.2",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {
                        "name": asset_name,
                        "browser_download_url": format!("{base_url}/downloads/{asset_name}")
                    },
                    {
                        "name": CHECKSUMS_ASSET_NAME,
                        "browser_download_url": format!("{base_url}/downloads/{CHECKSUMS_ASSET_NAME}")
                    }
                ]
            }
        ])
        .to_string()
        .into_bytes();

        let server_archive = archive_bytes.clone();
        let server_checksums = checksums.clone();
        let server_asset_path = format!("/downloads/{asset_name}");
        let server_sums_path = format!("/downloads/{CHECKSUMS_ASSET_NAME}");

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");

                let (status, content_type, body): (&str, &str, &[u8]) =
                    if path.starts_with("/repos/") {
                        ("200 OK", "application/json", &releases_json)
                    } else if path == server_asset_path {
                        ("200 OK", "application/octet-stream", &server_archive)
                    } else if path == server_sums_path {
                        ("200 OK", "text/plain", &server_checksums)
                    } else {
                        ("404 Not Found", "text/plain", b"not found")
                    };

                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(body).await;
            }
        });

        // 1. Check-only mode reports UpdateAvailable without modifying exe
        let check_report = run_update(UpdateOptions {
            repo: "adafia/factory".to_string(),
            api_base: base_url.clone(),
            current_version: "0.1.0-alpha.1".to_string(),
            target_version: None,
            include_prereleases: false, // auto-enabled because current is alpha!
            check_only: true,
            force: false,
            target_triple: Some(target_triple.to_string()),
            exe_path: Some(exe_path.clone()),
        })
        .await
        .unwrap();
        assert_eq!(check_report.status, UpdateStatus::UpdateAvailable);
        assert_eq!(check_report.target_version, "0.1.0-alpha.2");
        assert_eq!(std::fs::read(&exe_path).unwrap(), b"old-binary-v1");

        // 2. Full update downloads, verifies SHA-256, replaces binary, and cleans up `.old`
        let report = run_update(UpdateOptions {
            repo: "adafia/factory".to_string(),
            api_base: base_url,
            current_version: "0.1.0-alpha.1".to_string(),
            target_version: None,
            include_prereleases: false,
            check_only: false,
            force: false,
            target_triple: Some(target_triple.to_string()),
            exe_path: Some(exe_path.clone()),
        })
        .await
        .unwrap();
        assert_eq!(report.status, UpdateStatus::Updated);
        assert_eq!(report.target_version, "0.1.0-alpha.2");
        assert!(report.cleaned_old_binary);
        assert_eq!(std::fs::read(&exe_path).unwrap(), b"new-binary-v2");
        assert!(!backup_path_for(&exe_path).exists());

        server.await.unwrap();
    }
}

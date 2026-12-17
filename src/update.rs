use anyhow::{anyhow, bail, Context, Result};
use log::info;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs::File, io, os::windows::process::CommandExt, path::PathBuf, process::Command, sync::Arc};

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/joona/deskhopper/releases/latest";

/// Inno Setup flags: no UI, no message boxes, close the running app so the install can replace it.
const INSTALLER_ARGS: [&str; 3] = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/CLOSEAPPLICATIONS"];

const DETACHED_PROCESS: u32 = 0x0000_0008;

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    /// "sha256:<hex>", set by GitHub on every uploaded asset.
    pub digest: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub download_url: String,
    pub sha256: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The arch this binary was built for, as used in the installer asset name.
pub fn arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

pub fn asset_name(arch: &str) -> String {
    format!("deskhopper-setup-{arch}.exe")
}

fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut parts = v.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Returns the update when the release is newer than `current` and has an installer for `arch`.
pub fn update_from_release(release: &Release, current: &str, arch: &str) -> Result<Option<Update>> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let latest = parse_version(&release.tag_name)
        .ok_or_else(|| anyhow!("release tag {} is not vX.Y.Z", release.tag_name))?;
    let running = parse_version(current).ok_or_else(|| anyhow!("own version {current} is not X.Y.Z"))?;
    if latest <= running {
        return Ok(None);
    }
    let name = asset_name(arch);
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == name)
        .ok_or_else(|| anyhow!("release {} has no asset {name}", release.tag_name))?;
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .ok_or_else(|| anyhow!("asset {name} has no sha256 digest"))?;
    Ok(Some(Update {
        version: release.tag_name.trim_start_matches('v').to_string(),
        download_url: asset.browser_download_url.clone(),
        sha256: sha256.to_lowercase(),
    }))
}

fn agent() -> Result<ureq::Agent> {
    let tls = native_tls::TlsConnector::new().context("TLS init")?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .user_agent(concat!("deskhopper/", env!("CARGO_PKG_VERSION")))
        .build())
}

/// Returns the update when GitHub has a newer release, None when up to date or nothing is published.
pub fn check() -> Result<Option<Update>> {
    let resp = match agent()?.get(LATEST_RELEASE_URL).set("Accept", "application/vnd.github+json").call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(e) => return Err(e).context("fetch latest release"),
    };
    let release: Release = resp.into_json().context("parse latest release")?;
    update_from_release(&release, current_version(), arch())
}

/// Downloads and sha256-verifies the installer, starts it silently and exits. The installer restarts the app.
pub fn install(update: &Update) -> Result<()> {
    let path: PathBuf = std::env::temp_dir().join(format!("deskhopper-setup-{}.exe", update.version));
    let result = download_verified(update, &path);
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    result?;

    info!("Starting update installer {}", path.display());
    Command::new(&path)
        .args(INSTALLER_ARGS)
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .context("start installer")?;
    std::process::exit(0);
}

fn download_verified(update: &Update, path: &PathBuf) -> Result<()> {
    let resp = agent()?.get(&update.download_url).call().context("download installer")?;
    let mut file = File::create(path).context("create installer file")?;
    let mut hasher = HashingReader { inner: resp.into_reader(), hasher: Sha256::new() };
    io::copy(&mut hasher, &mut file).context("write installer")?;
    let actual = hex(&hasher.hasher.finalize());
    if actual != update.sha256 {
        bail!("sha256 mismatch: expected {}, got {actual}", update.sha256);
    }
    Ok(())
}

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R: io::Read> io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[(&str, Option<&str>)]) -> Release {
        Release {
            tag_name: tag.to_string(),
            draft: false,
            prerelease: false,
            assets: assets
                .iter()
                .map(|(name, digest)| Asset {
                    name: name.to_string(),
                    browser_download_url: format!("https://example.test/{name}"),
                    digest: digest.map(str::to_string),
                })
                .collect(),
        }
    }

    #[test]
    fn newer_release_with_asset_is_an_update() {
        let r = release("v0.2.0", &[("deskhopper-setup-arm64.exe", Some("sha256:ABC")), ("deskhopper-setup-x64.exe", Some("sha256:def"))]);
        let u = update_from_release(&r, "0.1.0", "arm64").unwrap().unwrap();
        assert_eq!(u.version, "0.2.0");
        assert_eq!(u.download_url, "https://example.test/deskhopper-setup-arm64.exe");
        assert_eq!(u.sha256, "abc");
    }

    #[test]
    fn same_or_older_release_is_no_update() {
        let r = release("v0.1.0", &[("deskhopper-setup-x64.exe", Some("sha256:def"))]);
        assert_eq!(update_from_release(&r, "0.1.0", "x64").unwrap(), None);
        assert_eq!(update_from_release(&r, "0.10.0", "x64").unwrap(), None);
    }

    #[test]
    fn versions_compare_numerically() {
        let r = release("v0.10.0", &[("deskhopper-setup-x64.exe", Some("sha256:def"))]);
        assert!(update_from_release(&r, "0.9.9", "x64").unwrap().is_some());
    }

    #[test]
    fn missing_asset_or_digest_is_an_error() {
        let r = release("v0.2.0", &[("deskhopper-setup-x64.exe", None)]);
        assert!(update_from_release(&r, "0.1.0", "x64").is_err());
        assert!(update_from_release(&r, "0.1.0", "arm64").is_err());
    }

    #[test]
    fn prerelease_is_skipped() {
        let mut r = release("v0.2.0", &[("deskhopper-setup-x64.exe", Some("sha256:def"))]);
        r.prerelease = true;
        assert_eq!(update_from_release(&r, "0.1.0", "x64").unwrap(), None);
    }

    #[test]
    fn parses_real_github_release_json() {
        let json = include_str!("../testdata/release-latest.json");
        let r: Release = serde_json::from_str(json).unwrap();
        assert_eq!(r.tag_name, "v1.12.0");
        assert!(r.assets[0].digest.as_deref().unwrap().starts_with("sha256:"));
    }
}

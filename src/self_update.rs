//! Checking GitHub Releases for newer versions of Depot and verifying downloads with SHA256SUMS.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const RELEASES_API: &str = "https://api.github.com/repos/kimzam30/Nhako-Depot/releases/latest";
const TTL_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallMethod {
    Deb,
    Rpm,
    AppImage(PathBuf),
    Flatpak,
    Local(PathBuf),
}

impl InstallMethod {
    pub fn label(&self) -> &'static str {
        match self {
            InstallMethod::Deb => "Deb package (apt)",
            InstallMethod::Rpm => "RPM package (dnf)",
            InstallMethod::AppImage(_) => "AppImage",
            InstallMethod::Flatpak => "Flatpak",
            InstallMethod::Local(_) => "Portable / local install",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub html_url: String,
    pub body: String,
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Cache {
    checked_at: u64,
    release: Option<ReleaseInfo>,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim().strip_prefix('v').unwrap_or(s.trim());
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn detect_install_method(
    exe: &Path,
    appimage_env: Option<&str>,
    flatpak_info_exists: bool,
    has_dpkg: bool,
    has_rpm: bool,
) -> InstallMethod {
    if flatpak_info_exists {
        return InstallMethod::Flatpak;
    }
    if let Some(p) = appimage_env.filter(|s| !s.is_empty()) {
        return InstallMethod::AppImage(PathBuf::from(p));
    }
    let system_bin = exe.starts_with("/usr/bin") || exe.starts_with("/bin");
    if system_bin && has_dpkg {
        return InstallMethod::Deb;
    }
    if system_bin && has_rpm {
        return InstallMethod::Rpm;
    }
    InstallMethod::Local(exe.to_path_buf())
}

pub fn current_install_method() -> InstallMethod {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/bin/depot"));
    let appimage = std::env::var("APPIMAGE").ok();
    let flatpak = Path::new("/.flatpak-info").exists();
    let has_dpkg = Path::new("/var/lib/dpkg/status").exists();
    let has_rpm = Path::new("/var/lib/rpm").is_dir() || Path::new("/usr/lib/sysimage/rpm").is_dir();
    detect_install_method(&exe, appimage.as_deref(), flatpak, has_dpkg, has_rpm)
}

pub fn pick_asset<'a>(method: &InstallMethod, assets: &'a [ReleaseAsset]) -> Option<&'a ReleaseAsset> {
    let arch = std::env::consts::ARCH;
    let arch_matches = |name: &str| match arch {
        "x86_64" => name.contains("x86_64") || name.contains("amd64") || !name.contains("aarch64"),
        "aarch64" => name.contains("aarch64") || name.contains("arm64"),
        _ => true,
    };
    assets.iter().find(|a| {
        let lower = a.name.to_lowercase();
        if !arch_matches(&lower) {
            return false;
        }
        match method {
            InstallMethod::Deb => lower.ends_with(".deb"),
            InstallMethod::Rpm => lower.ends_with(".rpm"),
            InstallMethod::AppImage(_) => lower.ends_with(".appimage"),
            InstallMethod::Local(_) => lower.ends_with(".tar.gz") || lower.ends_with(".tgz"),
            InstallMethod::Flatpak => lower.ends_with(".flatpak"),
        }
    })
}

pub fn find_checksum(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let name = name.trim_start_matches('*');
        let base = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or(name);
        if base == filename && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn verify_sha256(file: &Path, expected_hex: &str) -> Result<(), String> {
    let out = Command::new("sha256sum").arg(file).output().map_err(|e| format!("Couldn't run sha256sum: {e}"))?;
    if !out.status.success() {
        return Err("sha256sum failed to read the downloaded file.".into());
    }
    let got = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if got != expected_hex.to_ascii_lowercase() {
        let _ = std::fs::remove_file(file);
        return Err("Checksum mismatch. The downloaded file was removed for safety.".into());
    }
    Ok(())
}

fn cache_path() -> PathBuf {
    let base = depot_core::xdg_dir("XDG_CACHE_HOME").unwrap_or_else(|| crate::system::home().join(".cache"));
    base.join("depot").join("update-check.json")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn curl_text(url: &str) -> Result<String, String> {
    let ua = format!("Nhako-Depot/{}", env!("CARGO_PKG_VERSION"));
    let out = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "20",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            &ua,
            url,
        ])
        .output()
        .map_err(|e| format!("Couldn't start curl: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() { "Network request failed.".into() } else { msg });
    }
    String::from_utf8(out.stdout).map_err(|_| "Invalid UTF-8 in response.".into())
}

fn curl_download(url: &str, dest: &Path) -> Result<(), String> {
    let ua = format!("Nhako-Depot/{}", env!("CARGO_PKG_VERSION"));
    let out = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--max-time", "180", "-A", &ua, "-o"])
        .arg(dest)
        .arg(url)
        .output()
        .map_err(|e| format!("Couldn't start curl: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(dest);
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if msg.is_empty() { "Download failed.".into() } else { msg });
    }
    Ok(())
}

/// Check GitHub Releases for a newer version of Depot. When `force` is false, reuses a cached
/// result younger than 24 hours.
pub fn check_latest(force: bool) -> Result<Option<ReleaseInfo>, String> {
    let cp = cache_path();
    let now = now_secs();
    if !force
        && let Ok(raw) = std::fs::read_to_string(&cp)
        && let Ok(cached) = serde_json::from_str::<Cache>(&raw)
        && now.saturating_sub(cached.checked_at) < TTL_SECS
    {
        return Ok(cached.release.filter(|r| is_newer(env!("CARGO_PKG_VERSION"), &r.version)));
    }
    let body = curl_text(RELEASES_API)?;
    let gh: GitHubRelease = serde_json::from_str(&body).map_err(|e| format!("Invalid release JSON: {e}"))?;
    let version = gh.tag_name.trim_start_matches('v').to_string();
    let info = ReleaseInfo { version, tag: gh.tag_name, html_url: gh.html_url, body: gh.body, assets: gh.assets };
    if let Some(dir) = cp.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let cache = Cache { checked_at: now, release: Some(info.clone()) };
    if let Ok(json) = serde_json::to_string_pretty(&cache) {
        let _ = std::fs::write(&cp, json);
    }
    Ok(is_newer(env!("CARGO_PKG_VERSION"), &info.version).then_some(info))
}

/// Download `asset` into `~/.cache/depot/self-update/` and verify it against `SHA256SUMS`.
pub fn download_and_verify(rel: &ReleaseInfo, asset: &ReleaseAsset) -> Result<PathBuf, String> {
    let sums_asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS") || a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .ok_or("This release has no SHA256SUMS file, so Depot won't install it automatically.")?;
    let sums_text = curl_text(&sums_asset.browser_download_url)?;
    let expected = find_checksum(&sums_text, &asset.name)
        .ok_or_else(|| format!("SHA256SUMS didn't list a checksum for {}.", asset.name))?;
    let dir =
        cache_path().parent().map(|p| p.join("self-update")).unwrap_or_else(|| PathBuf::from("/tmp/depot-self-update"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let safe_name = Path::new(&asset.name).file_name().and_then(|n| n.to_str()).ok_or("Invalid asset filename.")?;
    let dest = dir.join(safe_name);
    curl_download(&asset.browser_download_url, &dest)?;
    verify_sha256(&dest, &expected)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison() {
        assert_eq!(parse_semver("v0.6.0"), Some((0, 6, 0)));
        assert_eq!(parse_semver("0.5.1-rc1"), Some((0, 5, 1)));
        assert!(is_newer("0.5.0", "v0.6.0"));
        assert!(is_newer("0.5.0", "0.5.1"));
        assert!(!is_newer("0.6.0", "0.6.0"));
        assert!(!is_newer("0.6.0", "0.5.9"));
    }

    #[test]
    fn install_method_detection() {
        assert_eq!(detect_install_method(Path::new("/usr/bin/depot"), None, true, true, false), InstallMethod::Flatpak);
        assert_eq!(
            detect_install_method(
                Path::new("/tmp/.mount/usr/bin/depot"),
                Some("/home/u/Applications/Depot.AppImage"),
                false,
                true,
                false
            ),
            InstallMethod::AppImage(PathBuf::from("/home/u/Applications/Depot.AppImage"))
        );
        assert_eq!(detect_install_method(Path::new("/usr/bin/depot"), None, false, true, false), InstallMethod::Deb);
        assert_eq!(detect_install_method(Path::new("/usr/bin/depot"), None, false, false, true), InstallMethod::Rpm);
        assert_eq!(
            detect_install_method(Path::new("/home/u/.local/bin/depot"), None, false, true, false),
            InstallMethod::Local(PathBuf::from("/home/u/.local/bin/depot"))
        );
    }

    #[test]
    fn asset_selection_and_checksums() {
        let assets = vec![
            ReleaseAsset { name: "depot_0.6.0_amd64.deb".into(), browser_download_url: "u1".into() },
            ReleaseAsset { name: "depot-0.6.0-1.x86_64.rpm".into(), browser_download_url: "u2".into() },
            ReleaseAsset { name: "Depot-0.6.0-x86_64.AppImage".into(), browser_download_url: "u3".into() },
            ReleaseAsset { name: "depot-v0.6.0-x86_64-linux.tar.gz".into(), browser_download_url: "u4".into() },
        ];
        assert_eq!(pick_asset(&InstallMethod::Deb, &assets).unwrap().name, "depot_0.6.0_amd64.deb");
        assert_eq!(pick_asset(&InstallMethod::Rpm, &assets).unwrap().name, "depot-0.6.0-1.x86_64.rpm");
        assert_eq!(
            pick_asset(&InstallMethod::AppImage(PathBuf::from("x")), &assets).unwrap().name,
            "Depot-0.6.0-x86_64.AppImage"
        );
        assert_eq!(
            pick_asset(&InstallMethod::Local(PathBuf::from("x")), &assets).unwrap().name,
            "depot-v0.6.0-x86_64-linux.tar.gz"
        );

        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  depot_0.6.0_amd64.deb\n\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *Depot-0.6.0-x86_64.AppImage\n";
        assert_eq!(
            find_checksum(sums, "depot_0.6.0_amd64.deb").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            find_checksum(sums, "Depot-0.6.0-x86_64.AppImage").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert!(find_checksum(sums, "missing.rpm").is_none());
    }

    #[test]
    fn sha256_verification_rejects_mismatch_and_deletes_file() {
        let dir = std::env::temp_dir().join(format!("depot-sha-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("test.bin");
        std::fs::write(&f, b"hello depot").unwrap();
        // wrong hash -> Err and file deleted
        assert!(verify_sha256(&f, &"0".repeat(64)).is_err());
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

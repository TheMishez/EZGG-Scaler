//! Update check against GitHub Releases, and one-click install of the new installer.

use serde::Serialize;

const LATEST_RELEASE: &str = "https://api.github.com/repos/TheMishez/ezgg-scaler/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub url: String,
}

fn parse_version(v: &str) -> Vec<u32> {
    v.trim_start_matches('v')
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .map(|s| s.parse().unwrap_or(0))
        .collect()
}

/// `Some(update)` if GitHub has a newer release with a Windows installer attached.
pub fn check() -> Result<Option<UpdateInfo>, String> {
    let body: serde_json::Value = ureq::get(LATEST_RELEASE)
        .set("User-Agent", "EZGG-Scaler")
        .set("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(10))
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;

    let tag = body["tag_name"].as_str().unwrap_or_default().to_string();
    if parse_version(&tag) <= parse_version(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let url = body["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let name = a["name"].as_str()?;
            let url = a["browser_download_url"].as_str()?;
            name.to_lowercase()
                .ends_with("setup.exe")
                .then(|| url.to_string())
        })
        .next();
    Ok(url.map(|url| UpdateInfo {
        version: tag.trim_start_matches('v').to_string(),
        notes: body["body"].as_str().unwrap_or_default().to_string(),
        url,
    }))
}

/// Download the installer to %TEMP% and launch it. The caller should then exit.
pub fn download_and_run(url: &str) -> Result<(), String> {
    if !url.starts_with("https://github.com/TheMishez/ezgg-scaler/releases/download/")
        && !url.starts_with("https://github.com/TheMishez/EZGG-Scaler/releases/download/")
    {
        return Err("refusing to download an update from an unexpected address".into());
    }
    let resp = ureq::get(url)
        .set("User-Agent", "EZGG-Scaler")
        .timeout(std::time::Duration::from_secs(300))
        .call()
        .map_err(|e| e.to_string())?;
    let path = std::env::temp_dir().join("EZGG-Scaler-setup.exe");
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    std::io::copy(&mut resp.into_reader(), &mut file).map_err(|e| e.to_string())?;
    drop(file);
    std::process::Command::new(&path)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_version;

    #[test]
    fn versions_compare() {
        assert!(parse_version("v0.3.0") > parse_version("0.2.9"));
        assert!(parse_version("v1.0.0") > parse_version("0.10.0"));
        assert!(parse_version("0.2.0") <= parse_version("0.2.0"));
    }
}

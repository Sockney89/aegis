use std::env;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const OWNER: &str = "Sockney89";
const REPO: &str = "aegis";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u64, u64, u64);

impl Version {
    fn parse(raw: &str) -> Result<Self, String> {
        let clean = raw.trim().trim_start_matches('v');
        let mut parts = clean.split('.');
        let major = parts.next().ok_or_else(|| format!("invalid version '{}'", raw))?.parse().map_err(|_| format!("invalid version '{}'", raw))?;
        let minor = parts.next().ok_or_else(|| format!("invalid version '{}'", raw))?.parse().map_err(|_| format!("invalid version '{}'", raw))?;
        let patch = parts.next().ok_or_else(|| format!("invalid version '{}'", raw))?.parse().map_err(|_| format!("invalid version '{}'", raw))?;
        if parts.next().is_some() {
            return Err(format!("invalid version '{}'", raw));
        }
        Ok(Self(major, minor, patch))
    }
}

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub version: Option<String>,
    pub check: bool,
    pub dry_run: bool,
    pub force: bool,
    pub base_url: Option<String>,
}

struct Release {
    version: Version,
    version_text: String,
    base_url: String,
    asset: String,
}

fn now_suffix() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("{}-{}", std::process::id(), millis)
}

fn run_capture(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to run {}: {}", program, e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    let dest_text = dest.to_string_lossy().to_string();
    if cfg!(windows) {
        let script = "& { Invoke-WebRequest -UseBasicParsing -Uri $args[0] -OutFile $args[1] }";
        run_capture("powershell", &["-NoProfile", "-Command", script, url, &dest_text]).map(|_| ())
    } else {
        run_capture("curl", &["-fsSL", "--retry", "3", "--output", &dest_text, url]).map(|_| ())
    }
}

fn sha256(path: &Path) -> Result<String, String> {
    let text = if cfg!(windows) {
        let p = path.to_string_lossy().to_string();
        run_capture("powershell", &["-NoProfile", "-Command", "& { (Get-FileHash -Algorithm SHA256 -LiteralPath $args[0]).Hash }", &p])?
    } else {
        let p = path.to_string_lossy().to_string();
        run_capture("sha256sum", &[&p])?
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    };
    // Strip a leading BOM (Windows PowerShell sometimes emits one) and any
    // surrounding whitespace, then accept either a bare 64-hex digest or the
    // first 64-hex run embedded in the output.
    let cleaned: String = text.trim_start_matches('\u{feff}').trim().to_string();
    let hex: String = if cleaned.len() == 64 && cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        cleaned
    } else {
        cleaned
            .split(|c: char| !c.is_ascii_hexdigit())
            .find(|s| s.len() == 64)
            .unwrap_or("")
            .to_string()
    };
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid SHA-256 output for {}: {:?}", path.display(), text));
    }
    Ok(hex.to_ascii_lowercase())
}

fn extract(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("create staging directory: {}", e))?;
    let archive_text = archive.to_string_lossy().to_string();
    let dest_text = dest.to_string_lossy().to_string();
    if cfg!(windows) {
        let script = "& { Expand-Archive -LiteralPath $args[0] -DestinationPath $args[1] -Force }";
        run_capture("powershell", &["-NoProfile", "-Command", script, &archive_text, &dest_text]).map(|_| ())
    } else {
        run_capture("tar", &["-xzf", &archive_text, "-C", &dest_text]).map(|_| ())
    }
}

fn asset_name() -> &'static str {
    if cfg!(windows) {
        "aegis-x86_64-pc-windows-msvc.zip"
    } else {
        "aegis-x86_64-unknown-linux-gnu.tar.gz"
    }
}

fn default_base(version: Option<&str>) -> String {
    if let Some(v) = version {
        format!("https://github.com/{}/{}/releases/download/v{}", OWNER, REPO, v.trim_start_matches('v'))
    } else {
        format!("https://github.com/{}/{}/releases/latest/download", OWNER, REPO)
    }
}

fn release(options: &UpdateOptions, temp: &Path) -> Result<Release, String> {
    let version_text = if let Some(v) = &options.version {
        Version::parse(v)?;
        v.trim_start_matches('v').to_string()
    } else {
        let metadata = temp.join("release.json");
        let base = options.base_url.clone().unwrap_or_else(|| default_base(None));
        download(&format!("{}/release.json", base.trim_end_matches('/')), &metadata)?;
        let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&metadata).map_err(|e| e.to_string())?)
            .map_err(|e| format!("invalid release metadata: {}", e))?;
        value.get("version").and_then(|v| v.as_str()).ok_or_else(|| "release metadata has no version".to_string())?.to_string()
    };
    let version = Version::parse(&version_text)?;
    let base = options.base_url.clone().unwrap_or_else(|| default_base(Some(&version_text)));
    Ok(Release { version, version_text, base_url: base, asset: asset_name().to_string() })
}

fn verify_checksum(archive: &Path, sums: &Path, asset: &str) -> Result<(), String> {
    let expected = fs::read_to_string(sums)
        .map_err(|e| format!("read checksums: {}", e))?
        .lines()
        .find_map(|line| {
            let mut p = line.split_whitespace();
            let hash = p.next()?;
            let name = p.next()?.trim_start_matches('*');
            (name == asset).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("no checksum for {}", asset))?;
    let actual = sha256(archive)?;
    if expected != actual {
        return Err(format!("checksum mismatch for {}", asset));
    }
    Ok(())
}

fn validate_stage(stage: &Path) -> Result<(), String> {
    for rel in ["bin/aegis", "bin/compiler", "stdlib", "runtime/runtime.c"] {
        let path = if cfg!(windows) && rel.starts_with("bin/") {
            stage.join(format!("{}.exe", rel.replace('/', "\\")))
        } else {
            stage.join(rel)
        };
        if !path.exists() {
            return Err(format!("staged release is missing {}", path.display()));
        }
    }
    Ok(())
}

fn apply_unix(stage: &Path, root: &Path) -> Result<(), String> {
    let backup = root.with_extension(format!("old-{}", now_suffix()));
    fs::rename(root, &backup).map_err(|e| format!("stage current install: {}", e))?;
    if let Err(e) = fs::rename(stage, root) {
        let _ = fs::rename(&backup, root);
        return Err(format!("activate update: {}", e));
    }
    let _ = fs::remove_dir_all(backup);
    Ok(())
}

fn apply_windows_later(stage: &Path, root: &Path) -> Result<(), String> {
    let script = env::temp_dir().join(format!("aegis-update-{}.ps1", now_suffix()));
    let text = format!(r#"$ErrorActionPreference = 'Stop'
Start-Sleep -Milliseconds 700
$stage = '{}'
$root = '{}'
$backup = "$root.old-{}"
for ($i = 0; $i -lt 30; $i++) {{
  try {{
    Rename-Item -LiteralPath $root -NewName (Split-Path -Leaf $backup) -ErrorAction Stop
    Move-Item -LiteralPath $stage -Destination $root -ErrorAction Stop
    Remove-Item -LiteralPath $backup -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $MyInvocation.MyCommand.Path -Force -ErrorAction SilentlyContinue
    exit 0
  }} catch {{ Start-Sleep -Milliseconds 300 }}
}}
if (Test-Path -LiteralPath $backup -and -not (Test-Path -LiteralPath $root)) {{ Move-Item -LiteralPath $backup -Destination $root -ErrorAction SilentlyContinue }}
exit 1
"#, stage.display().to_string().replace('\'', "''"), root.display().to_string().replace('\'', "''"), now_suffix());
    fs::write(&script, text).map_err(|e| e.to_string())?;
    Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .spawn()
        .map_err(|e| format!("start Windows updater: {}", e))?;
    Ok(())
}

pub fn run(current_exe: &Path, options: UpdateOptions) -> Result<(), String> {
    let root = current_exe.parent().and_then(Path::parent).ok_or_else(|| "cannot determine installation root".to_string())?.to_path_buf();
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let temp = env::temp_dir().join(format!("aegis-update-{}", now_suffix()));
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        let rel = release(&options, &temp)?;
        if !options.force && rel.version <= current {
            println!("aegis: already up to date ({})", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        println!("aegis: {} -> {} ({})", env!("CARGO_PKG_VERSION"), rel.version_text, rel.asset);
        if options.check || options.dry_run { return Ok(()); }
        let archive = temp.join(&rel.asset);
        let sums = temp.join("aegis-checksums.txt");
        download(&format!("{}/{}", rel.base_url.trim_end_matches('/'), rel.asset), &archive)?;
        download(&format!("{}/aegis-checksums.txt", rel.base_url.trim_end_matches('/')), &sums)?;
        verify_checksum(&archive, &sums, &rel.asset)?;
        let stage = temp.join("stage");
        extract(&archive, &stage)?;
        validate_stage(&stage)?;
        if cfg!(windows) {
            apply_windows_later(&stage, &root)?;
            println!("aegis: update scheduled; close running Aegis processes to complete it");
        } else {
            apply_unix(&stage, &root)?;
            println!("aegis: updated to {}", rel.version_text);
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_a_known_digest() {
        let p = std::env::temp_dir().join(format!("aegis-sha256-{}.bin", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        let h = sha256(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(h, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

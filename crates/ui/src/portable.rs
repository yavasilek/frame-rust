//! Portable Windows releases are updated in place, without installing a second copy.
use super::{
    GITHUB_REPO_NAME, GITHUB_REPO_OWNER, GithubRelease, UpdateDownloadProgress, check_for_updates,
    is_portable_exe, parse_github_sha256_digest, parse_semver, parse_sha256sums_entry,
    parse_trusted_github_https_url, sha256_hex, winhttp_https_get_bytes,
    winhttp_https_get_bytes_streaming,
};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Cursor, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

// Match scripts/build-release.ps1. Never use an archive path as a destination.
// Move the running image last, after the worker and its runtime have been replaced.
const FILES: [&str; 5] = [
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
    "bin/frame-tools.exe",
    "bin/libmpv-2.dll",
    "frame-rust.exe",
];

/// Start of the name of the folder that keeps the version before an update.
const BACKUP_PREFIX: &str = ".frame-rust-backup-";

#[derive(Clone, Debug, Serialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    #[serde(skip)]
    url: String,
    #[serde(skip)]
    digest: Option<String>,
    #[serde(skip)]
    sums: Option<String>,
}

impl Asset {
    pub(super) fn select(release: &GithubRelease) -> Option<Self> {
        let tag = &release.tag_name;
        let version = parse_semver(tag)?;
        if release.draft
            || release.prerelease
            || version.is_prerelease
            || *tag != format!("v{}.{}.{}", version.major, version.minor, version.patch)
        {
            return None;
        }
        let base = format!(
            "https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/download/{tag}"
        );
        let name = format!("frame-rust-{tag}-win64-portable.zip");
        let asset = release.assets.iter().find(|a| a.name == name)?;
        let url = format!("{base}/{name}");
        if asset.browser_download_url != url || !(1..=128 * 1024 * 1024).contains(&asset.size) {
            return None;
        }
        let digest = asset.digest.as_deref().and_then(parse_github_sha256_digest);
        let sums = release
            .assets
            .iter()
            .find(|a| {
                a.name == "SHA256SUMS.txt"
                    && a.browser_download_url == format!("{base}/SHA256SUMS.txt")
            })
            .map(|a| a.browser_download_url.clone());
        if digest.is_none() && sums.is_none() {
            return None;
        }
        Some(Self {
            name,
            size: asset.size,
            url,
            digest,
            sums,
        })
    }

    fn verify(&self, bytes: &[u8], manifest: Option<&str>) -> Result<(), String> {
        let listed = manifest.and_then(|text| parse_sha256sums_entry(text, &self.name));
        if self.size != bytes.len() as u64 || (self.sums.is_some() && listed.is_none()) {
            return Err("Incomplete portable download or missing ZIP checksum".into());
        }
        let actual = sha256_hex(bytes);
        if (self.digest.is_none() && listed.is_none())
            || self
                .digest
                .iter()
                .chain(&listed)
                .any(|hash| *hash != actual)
        {
            return Err("Portable ZIP SHA-256 verification failed".into());
        }
        Ok(())
    }
}

pub(crate) fn download(mut send: impl FnMut(UpdateDownloadProgress)) -> Result<Prepared, String> {
    // Never take a URL, checksum or destination from WebView IPC.
    let latest = check_for_updates();
    if let Some(error) = latest.error {
        return Err(error);
    }
    let asset = latest
        .portable
        .filter(|_| latest.update_available)
        .ok_or("No newer verified portable package. Check GitHub Releases.")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if !is_portable_exe(&exe) || exe.file_name().is_none_or(|n| n != "frame-rust.exe") {
        return Err(
            "Update the original portable frame-rust.exe from its extracted folder.".into(),
        );
    }
    let root = exe.parent().ok_or("Missing portable directory")?;
    check_layout(root).map_err(|e| format!("Cannot update this portable folder: {e}"))?;
    let (host, path) = parse_trusted_github_https_url(&asset.url)?;
    let progress = |stage: &str, percent, downloaded_bytes| UpdateDownloadProgress {
        stage: stage.into(),
        percent,
        downloaded_bytes,
        total_bytes: asset.size,
        message: asset.name.clone(),
    };
    let mut last = 0;
    let bytes = winhttp_https_get_bytes_streaming(&host, &path, false, asset.size, |n, _| {
        let pct = (n.saturating_mul(95) / asset.size).min(95) as u8;
        if pct > last {
            send(progress("downloading", pct, n));
            last = pct;
        }
    })?;
    send(progress("verifying", 97, bytes.len() as u64));
    let manifest = if let Some(url) = &asset.sums {
        let (host, path) = parse_trusted_github_https_url(url)?;
        Some(
            String::from_utf8(winhttp_https_get_bytes(&host, &path, false)?)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    asset.verify(&bytes, manifest.as_deref())?;
    let update =
        Prepared::stage(root, &bytes).map_err(|e| format!("Cannot stage portable update: {e}"))?;
    send(progress("launching", 100, asset.size));
    Ok(update)
}

fn check_layout(root: &Path) -> io::Result<()> {
    // Do not write through junctions or links, or replace an unrelated layout.
    for name in ["bin"].into_iter().chain(FILES) {
        let meta = fs::symlink_metadata(root.join(name))?;
        if meta.file_attributes() & 0x400 != 0 || meta.is_dir() != (name == "bin") {
            return Err(io::Error::other(format!(
                "Unexpected portable path: {name}"
            )));
        }
    }
    Ok(())
}

fn unpack(bytes: &[u8], dest: &Path) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(io::Error::other)?;
    let mut budget = 256 * 1024 * 1024_u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(io::Error::other)?;
        let raw = entry
            .name()
            .map_err(|_| io::Error::other("Invalid ZIP name"))?;
        let name = raw.replace('\\', "/");
        if entry.is_dir() && name == "bin/" {
            continue;
        }
        let name = FILES
            .iter()
            .find(|&&f| f == name)
            .ok_or_else(|| io::Error::other("Unexpected portable ZIP entry"))?;
        let mut out = File::create_new(dest.join(name))?;
        let size = io::copy(&mut (&mut entry).take(budget + 1), &mut out)?;
        if size == 0 || size > budget || size != entry.size() {
            return Err(io::Error::other("Invalid portable ZIP size"));
        }
        budget -= size;
        out.sync_all()?;
    }
    check_layout(dest)
}

pub(crate) struct Prepared {
    root: PathBuf,
    work: PathBuf,
    keep: bool,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.work);
        }
    }
}

impl Prepared {
    fn new(root: &Path) -> io::Result<Self> {
        let work = root.join(format!(
            "{BACKUP_PREFIX}{}-{}",
            super::CURRENT_VERSION,
            std::process::id()
        ));
        fs::create_dir(&work)?;
        let update = Self {
            root: root.into(),
            work,
            keep: false,
        };
        fs::create_dir(update.work.join("bin"))?;
        fs::create_dir(update.work.join("new"))?;
        fs::create_dir(update.work.join("new/bin"))?;
        Ok(update)
    }

    fn stage(root: &Path, bytes: &[u8]) -> io::Result<Self> {
        let update = Self::new(root)?;
        unpack(bytes, &update.work.join("new"))?;
        Ok(update)
    }

    // The old manager is still mapped by Windows. Rename on the same volume;
    // never truncate an active binary or replace the whole user directory.
    fn replace(&mut self, launch: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let new = self.work.join("new");
        check_layout(&self.root)?;
        check_layout(&new)?;
        self.keep = true;
        let mut moved = Vec::new();
        let result = (|| {
            for name in FILES {
                let target = self.root.join(name);
                fs::rename(&target, self.work.join(name))?;
                moved.push(name);
                fs::rename(new.join(name), target)?;
            }
            launch()
        })();
        if let Err(cause) = result {
            let mut failed = false;
            for name in moved.into_iter().rev() {
                if fs::rename(self.work.join(name), self.root.join(name)).is_err() {
                    failed = true;
                }
            }
            self.keep = failed;
            if failed {
                return Err(io::Error::other(format!(
                    "Rollback incomplete, backup in {}: {cause}",
                    self.work.display()
                )));
            }
            return Err(cause);
        }
        let _ = fs::remove_dir(new.join("bin"));
        let _ = fs::remove_dir(new);
        self.drop_older_backups();
        Ok(())
    }

    /// Keeps the version before this one and no more: each takes over 100 MB. Removes only the files
    /// an update puts there, so a folder with anything else in it stays.
    fn drop_older_backups(&self) {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ours = entry
                .file_name()
                .to_string_lossy()
                .starts_with(BACKUP_PREFIX);
            if !ours || path == self.work || check_layout(&path).is_err() {
                continue;
            }
            for name in FILES {
                let _ = fs::remove_file(path.join(name));
            }
            let _ = fs::remove_dir(path.join("bin"));
            let _ = fs::remove_dir(&path);
        }
    }

    pub(crate) fn install(mut self, config: &crate::app::UiAppConfig) -> Result<(), String> {
        let mut command = Command::new(self.root.join("frame-rust.exe"));
        command.current_dir(&self.root);
        if config.start_minimized {
            command.arg("--minimized");
        }
        if let Some(path) = &config.config_path {
            command.arg("--config").arg(path);
        }
        if !config.auto_resume {
            command.arg("--no-resume");
        }
        if let Err(err) = self.replace(|| command.spawn().map(|_| ())) {
            if !self.keep {
                let _ = command.spawn();
            }
            return Err(format!("Portable update failed: {err}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn release() -> GithubRelease {
        serde_json::from_str(r#"{
            "tag_name": "v3.5.0",
            "assets": [{
                "name":"frame-rust-v3.5.0-win64-portable.zip",
                "browser_download_url":"https://github.com/yavasilek/frame-rust/releases/download/v3.5.0/frame-rust-v3.5.0-win64-portable.zip",
                "size":3,"digest":"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            }]
        }"#).unwrap()
    }

    #[test]
    fn require_the_official_stable_portable_asset() {
        let mut r = release();
        let a = Asset::select(&r).unwrap();
        assert!(a.verify(b"abc", None).is_ok());
        assert!(a.verify(b"xyz", None).is_err());
        assert!(a.verify(b"abcd", None).is_err());
        let bad = format!("{}  {}", sha256_hex(b"bad"), a.name);
        assert!(a.verify(b"abc", Some(&bad)).is_err());
        r.prerelease = true;
        assert!(Asset::select(&r).is_none());
        r.prerelease = false;
        r.assets[0].digest = None;
        assert!(Asset::select(&r).is_none());
        let mut r = release();
        r.assets[0].browser_download_url = concat!(
            "https://github.com/aliumutidiz/frame-rust/releases/download/",
            "v3.5.0/frame-rust-v3.5.0-win64-portable.zip"
        )
        .into();
        assert!(Asset::select(&r).is_none());
        r.assets[0].browser_download_url = "https://github.com/other/file.zip".into();
        assert!(Asset::select(&r).is_none());
    }

    fn fixture(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("frame-portable-{label}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("bin")).unwrap();
        for name in FILES {
            fs::write(dir.join(name), b"old").unwrap();
        }
        fs::write(dir.join("user.txt"), b"keep").unwrap();
        dir
    }

    #[test]
    fn only_the_last_backup_is_kept() {
        let dir = fixture("backups");
        let backup = |name: &str| {
            let folder = dir.join(format!("{BACKUP_PREFIX}{name}"));
            fs::create_dir_all(folder.join("bin")).unwrap();
            for file in FILES {
                fs::write(folder.join(file), b"older").unwrap();
            }
            folder
        };
        let older = backup("3.4.0-1");
        let with_notes = backup("3.3.0-1");
        fs::write(with_notes.join("notes.txt"), b"mine").unwrap();

        let mut stage = Prepared::stage(&dir, &archive(&FILES)).unwrap();
        stage.replace(|| Ok(())).unwrap();
        assert!(!older.exists());
        assert!(with_notes.join("notes.txt").exists());
        assert_eq!(fs::read(stage.work.join("LICENSE")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("user.txt")).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }

    fn archive(names: &[&str]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in names {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"new").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reject_unknown_and_incomplete_archives_before_swapping() {
        let dir = fixture("invalid");
        for names in [&FILES[..4], &["../outside.txt"], &["bin/another.dll"]] {
            assert!(Prepared::stage(&dir, &archive(names)).is_err());
        }
        assert_eq!(fs::read(dir.join("frame-rust.exe")).unwrap(), b"old");
        fs::remove_dir_all(dir).unwrap();
    }

    /// `FRAME_RUST_PORTABLE_ZIP=<zip of scripts/build-release.ps1> cargo test -- --ignored`
    #[test]
    #[ignore = "needs a built release archive"]
    fn a_real_archive_is_unpacked_and_swapped_in() {
        let zip = fs::read(std::env::var("FRAME_RUST_PORTABLE_ZIP").unwrap()).unwrap();
        let dir = fixture("real");
        let mut stage = Prepared::stage(&dir, &zip).unwrap();
        stage.replace(|| Ok(())).unwrap();
        for name in FILES {
            assert!(fs::metadata(dir.join(name)).unwrap().len() > 1000, "{name}");
            assert_eq!(fs::read(stage.work.join(name)).unwrap(), b"old");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn successful_swap_preserves_user_files_and_backup() {
        let dir = fixture("success");
        let mut stage = Prepared::stage(&dir, &archive(&FILES)).unwrap();
        stage.replace(|| Ok(())).unwrap();
        for name in FILES {
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"new");
            assert_eq!(fs::read(stage.work.join(name)).unwrap(), b"old");
        }
        assert_eq!(fs::read(dir.join("user.txt")).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_runtime_rolls_back_an_interrupted_swap() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = fixture("locked-runtime");
        let mut stage = Prepared::stage(&dir, &archive(&FILES)).unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(dir.join("bin/libmpv-2.dll"))
            .unwrap();
        assert!(stage.replace(|| panic!("must not launch")).is_err());
        drop(lock);
        drop(stage);
        for name in FILES {
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"old");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rollback_after_relaunch_failure() {
        let dir = fixture("rollback");
        let mut stage = Prepared::stage(&dir, &archive(&FILES)).unwrap();
        assert!(
            stage
                .replace(|| Err(io::Error::other("cannot launch")))
                .is_err()
        );
        drop(stage);
        for name in FILES {
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"old");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

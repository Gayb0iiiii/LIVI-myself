// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use livi_core_proto::state::{Release, Update, UpdatePhase};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::server::Core;

#[cfg(not(target_os = "macos"))]
#[path = "update_files.rs"]
mod update_files;

#[path = "update_feed.rs"]
mod update_feed;
const USER_AGENT: &str = "LIVI-updater";
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const PACKAGE: &str = if cfg!(target_os = "macos") {
    ".dmg"
} else if cfg!(target_os = "android") {
    ".apk"
} else {
    ".appimage"
};

pub type Install = dyn Fn(&Path) -> Result<(), String> + Send + Sync;

#[derive(Clone)]
pub struct Installer {
    pub downloads: PathBuf,
    pub install: Arc<Install>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAsk {
    Check,
    Download,
    Install,
    Abort,
}

fn feed_url(nightly: bool) -> String {
    update_feed::resolve_feed(
        nightly,
        std::env::var("UPDATE_FEED").ok().as_deref(),
        std::env::var("UPDATE_REPO").ok().as_deref(),
    )
}

fn run_number(title: &str) -> String {
    let Some(at) = title.find('#') else {
        return String::new();
    };
    title[at + 1..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect()
}

fn pick_asset(assets: &[Value], arch: &str, package: &str) -> Option<String> {
    let names: &[&str] = match arch {
        "x86_64" => &["x86_64", "amd64", "x64"],
        "aarch64" => &["arm64", "aarch64"],
        _ => return None,
    };
    assets.iter().find_map(|a| {
        let url = a.get("browser_download_url").and_then(Value::as_str);
        let name = a
            .get("name")
            .and_then(Value::as_str)
            .or(url)?
            .to_lowercase();
        let stem = name.strip_suffix(package)?;
        names
            .iter()
            .any(|n| {
                stem.strip_suffix(n)
                    .is_some_and(|rest| rest.ends_with(['-', '_', '.']))
            })
            .then(|| url.map(str::to_string))
            .flatten()
    })
}

fn release(feed: &Value) -> Release {
    let text = |key: &str| {
        feed.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let tag = feed
        .get("tag_name")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .or_else(|| feed.get("name").and_then(Value::as_str))
        .unwrap_or("");
    let assets = feed
        .get("assets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let url = pick_asset(&assets, std::env::consts::ARCH, PACKAGE);
    let asset = assets.iter().find(|a| {
        url.as_deref()
            .is_some_and(|url| a.get("browser_download_url").and_then(Value::as_str) == Some(url))
    });
    // The rolling tag stays "nightly" even when the package predates this build.
    // Read just the selected platform's package, never the first asset on the feed.
    let version = if tag == "nightly" {
        asset
            .and_then(|a| a.get("name")?.as_str())
            .and_then(|name| name.strip_prefix("LIVI-")?.split_once('-'))
            .map(|(v, _)| v)
            .filter(|v| v.split('.').count() == 3 && v.split('.').all(|n| n.parse::<u64>().is_ok()))
            .unwrap_or(tag)
    } else {
        tag.strip_prefix(['v', 'V']).unwrap_or(tag)
    };
    Release {
        size: asset.and_then(|a| a.get("size")).and_then(Value::as_u64),
        digest: asset
            .and_then(|a| a.get("digest"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        version: version.to_owned(),
        commit: text("target_commitish"),
        run: run_number(&text("name")),
        url,
    }
}

#[cfg(feature = "net")]
async fn check(client: &reqwest::Client, nightly: bool) -> Result<Release, String> {
    let feed = feed_url(nightly);
    let res = client.get(&feed).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("feed {}", res.status().as_u16()));
    }
    let body = res.bytes().await.map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(release(&json))
}

fn publish(core: &Core, update: &Update) {
    let update = update.clone();
    core.hub.update(|s| s.update = update);
}

#[cfg(not(target_os = "macos"))]
async fn install(downloaded: &Path) -> Result<PathBuf, String> {
    let current = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .ok_or("LIVI does not run from an AppImage")?;
    let target = current.clone();
    let downloaded = downloaded.to_path_buf();
    tokio::task::spawn_blocking(move || update_files::replace_appimage(&downloaded, &target))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(current)
}

#[cfg(target_os = "macos")]
fn running_app() -> Option<PathBuf> {
    let resources = PathBuf::from(std::env::var_os("LIVI_RESOURCES")?);
    let app = resources.parent()?.parent()?;
    app.extension()
        .is_some_and(|e| e == "app")
        .then(|| app.to_path_buf())
}

#[cfg(target_os = "macos")]
const SWAP_APP: &str = r#"set -e
src="$1"; dst="$2"
rm -rf "$dst.new" "$dst.old"
ditto "$src" "$dst.new"
xattr -cr "$dst.new"
chown -R "$(stat -f %u:%g "$dst")" "$dst.new"
mv "$dst" "$dst.old"
mv "$dst.new" "$dst"
rm -rf "$dst.old""#;

#[cfg(target_os = "macos")]
fn sh_quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(target_os = "macos")]
fn swap_as_admin(src: &Path, dst: &Path) -> String {
    let line = format!(
        "sh -c {} sh {} {}",
        sh_quoted(SWAP_APP),
        sh_quoted(&src.display().to_string()),
        sh_quoted(&dst.display().to_string())
    );
    let quoted = line.replace('\\', "\\\\").replace('"', "\\\"");
    format!("do shell script \"{quoted}\" with administrator privileges")
}

#[cfg(target_os = "macos")]
async fn ran(cmd: &mut tokio::process::Command) -> Result<(), String> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let out = cmd.output().await.map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "{program}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

#[cfg(target_os = "macos")]
async fn install(downloaded: &Path) -> Result<PathBuf, String> {
    use tokio::process::Command;
    let app = running_app().ok_or("LIVI does not run from an app bundle")?;
    let mount = std::env::temp_dir().join(format!("livi-update-{}", std::process::id()));
    ran(Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-mountpoint"])
        .arg(&mount)
        .arg(downloaded))
    .await?;
    let swapped = async {
        let mut entries = tokio::fs::read_dir(&mount)
            .await
            .map_err(|e| e.to_string())?;
        let mut new_app = None;
        while let Some(entry) = entries.next_entry().await.map_err(|e| e.to_string())? {
            if entry.path().extension().is_some_and(|e| e == "app") {
                new_app = Some(entry.path());
            }
        }
        let new_app = new_app.ok_or("the disk image holds no app")?;
        let mut swap = Command::new("sh");
        swap.args(["-c", SWAP_APP, "sh"]).arg(&new_app).arg(&app);
        if ran(&mut swap).await.is_ok() {
            return Ok(());
        }
        ran(Command::new("osascript")
            .arg("-e")
            .arg(swap_as_admin(&new_app, &app)))
        .await
    }
    .await;
    let _ = ran(Command::new("hdiutil")
        .arg("detach")
        .arg(&mount)
        .arg("-force"))
    .await;
    swapped.map(|()| app)
}

#[cfg(feature = "net")]
#[derive(Debug)]
enum DownloadEvent {
    Progress(f64, f64),
    Finished(Result<tempfile::TempPath, String>),
}

// Each attempt owns its queue. Dropping it cancels the worker and discards
// even a completed download that raced with Abort, before a retry can start.
#[cfg(feature = "net")]
#[derive(Default)]
struct Download {
    events: Option<mpsc::UnboundedReceiver<DownloadEvent>>,
}

#[cfg(feature = "net")]
impl Download {
    fn begin(&mut self) -> mpsc::UnboundedSender<DownloadEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.events = Some(rx);
        tx
    }

    fn abort(&mut self) {
        self.events = None;
    }

    async fn next(&mut self) -> DownloadEvent {
        let Some(events) = &mut self.events else {
            return std::future::pending().await;
        };
        let event = events
            .recv()
            .await
            .unwrap_or_else(|| DownloadEvent::Finished(Err("Download worker stopped".into())));
        if matches!(event, DownloadEvent::Finished(_)) {
            self.events = None;
        }
        event
    }
}

#[cfg(feature = "net")]
async fn download(
    client: reqwest::Client,
    url: String,
    dir: PathBuf,
    events: &mpsc::UnboundedSender<DownloadEvent>,
    size: Option<u64>,
    digest: Option<String>,
) -> Result<tempfile::TempPath, String> {
    let mut res = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("download {}", res.status().as_u16()));
    }
    let total = res.content_length().unwrap_or(0) as f64;
    // A unique, exclusively created file stays owned until install. Its guard
    // removes partial data on cancellation, verification errors or shutdown.
    let (file, path) = tokio::task::spawn_blocking(move || {
        tempfile::Builder::new()
            .prefix("livi-update-")
            .suffix(PACKAGE)
            .tempfile_in(dir)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?
    .into_parts();
    let mut out = tokio::fs::File::from_std(file);
    let mut received = 0.0;
    let mut bytes_received = 0_u64;
    let mut hash = Sha256::new();
    let mut told = Instant::now();
    while let Some(chunk) = res.chunk().await.map_err(|e| e.to_string())? {
        out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        bytes_received += chunk.len() as u64;
        if size.is_some_and(|size| bytes_received > size) {
            return Err("Download exceeds release asset size".into());
        }
        hash.update(&chunk);
        received += chunk.len() as f64;
        if told.elapsed() >= PROGRESS_EVERY {
            told = Instant::now();
            let _ = events.send(DownloadEvent::Progress(received, total));
        }
    }
    if size.is_some_and(|size| bytes_received != size) {
        return Err("Download size does not match release asset".into());
    }
    if let Some(expected) = digest {
        let hex: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let actual = format!("sha256:{hex}");
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err("Download SHA-256 digest does not match release asset".into());
        }
    }
    out.flush().await.map_err(|e| e.to_string())?;
    out.sync_all().await.map_err(|e| e.to_string())?;
    let _ = events.send(DownloadEvent::Progress(received, total));
    Ok(path)
}

#[cfg(feature = "net")]
pub async fn run(
    core: Arc<Core>,
    mut asks: mpsc::UnboundedReceiver<UpdateAsk>,
    installer: Option<Installer>,
) {
    let client = match crate::http::builder().user_agent(USER_AGENT).build() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[update] no http client: {e}");
            return;
        }
    };
    let downloads = match &installer {
        Some(i) => {
            let _ = tokio::fs::remove_dir_all(&i.downloads).await;
            if let Err(e) = tokio::fs::create_dir_all(&i.downloads).await {
                eprintln!("[update] {}: {e}", i.downloads.display());
            }
            i.downloads.clone()
        }
        None => std::env::temp_dir(),
    };
    let mut state = Update::default();
    let mut running = Download::default();
    let mut file: Option<tempfile::TempPath> = None;
    loop {
        tokio::select! {
            ask = asks.recv() => match ask {
                None => return,
                Some(UpdateAsk::Check) => {
                    state.checking = true;
                    publish(&core, &state);
                    let nightly = core.hub.config().update_nightly;
                    state.latest = match check(&client, nightly).await {
                        Ok(r) => Some(r),
                        Err(e) => {
                            eprintln!("[update] the {} feed did not answer: {e}",
                                if nightly { "nightly" } else { "release" });
                            None
                        }
                    };
                    state.checking = false;
                    state.checked = true;
                    publish(&core, &state);
                }
                Some(UpdateAsk::Download) => {
                    if !matches!(state.phase, UpdatePhase::Idle | UpdatePhase::Error) {
                        continue;
                    }
                    let Some(url) = state.latest.as_ref().and_then(|r| r.url.clone()) else {
                        state.phase = UpdatePhase::Error;
                        state.error = Some("No build for this machine".into());
                        publish(&core, &state);
                        continue;
                    };
                    state = Update {
                        latest: state.latest.take(),
                        checked: true,
                        phase: UpdatePhase::Download,
                        ..Default::default()
                    };
                    publish(&core, &state);
                    let events = running.begin();
                    let (client, dir) = (client.clone(), downloads.clone());
                    let size = state.latest.as_ref().and_then(|r| r.size);
                    let digest = state.latest.as_ref().and_then(|r| r.digest.clone());
                    tokio::spawn(async move {
                        tokio::select! {
                            result = download(client, url, dir, &events, size, digest) => {
                                let _ = events.send(DownloadEvent::Finished(result));
                            }
                            _ = events.closed() => {}
                        }
                    });
                }
                Some(UpdateAsk::Abort) => {
                    running.abort();
                    file = None;
                    state.phase = UpdatePhase::Error;
                    state.error = Some(livi_core_proto::state::UPDATE_ABORTED.into());
                    publish(&core, &state);
                }
                Some(UpdateAsk::Install) => {
                    if state.phase != UpdatePhase::Ready {
                        continue;
                    }
                    let Some(downloaded) = file.take() else {
                        continue;
                    };
                    state.phase = UpdatePhase::Installing;
                    publish(&core, &state);
                    let installed = match &installer {
                        Some(i) => {
                            let (install, file) = (i.install.clone(), downloaded.to_path_buf());
                            tokio::task::spawn_blocking(move || install(&file))
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r)
                                .map(|()| None)
                        }
                        None => install(&downloaded).await.map(Some),
                    };
                    drop(downloaded);
                    match installed {
                        Ok(app) => {
                            state.phase = UpdatePhase::Relaunching;
                            publish(&core, &state);
                            if let Some(app) = app {
                                println!("[update] {} replaced, starting it", app.display());
                                core.relaunch(app);
                            }
                        }
                        Err(e) => {
                            state.phase = UpdatePhase::Error;
                            state.error = Some(e);
                            publish(&core, &state);
                        }
                    }
                }
            },
            event = running.next() => {
                match event {
                    DownloadEvent::Progress(received, total) => {
                        state.received = received;
                        state.total = total;
                    }
                    DownloadEvent::Finished(Ok(path)) => {
                        file = Some(path);
                        state.phase = UpdatePhase::Ready;
                    }
                    DownloadEvent::Finished(Err(e)) => {
                        eprintln!("[update] download failed: {e}");
                        state.phase = UpdatePhase::Error;
                        state.error = Some(e);
                    }
                }
                publish(&core, &state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[cfg(feature = "net")]
    #[tokio::test]
    async fn abort_discards_queued_completion_and_progress_before_retry() {
        let mut attempt = Download::default();
        let old = attempt.begin();
        let stale = tempfile::NamedTempFile::new().unwrap().into_temp_path();
        let path = stale.to_path_buf();
        old.send(DownloadEvent::Progress(1., 2.)).unwrap();
        old.send(DownloadEvent::Finished(Ok(stale))).unwrap();
        attempt.abort();
        assert!(!path.exists(), "aborted file was left behind");
        let current = attempt.begin();
        assert!(old.send(DownloadEvent::Progress(2., 2.)).is_err());
        current.send(DownloadEvent::Progress(4., 5.)).unwrap();
        current
            .send(DownloadEvent::Finished(Err("retry failed".into())))
            .unwrap();
        assert!(matches!(
            attempt.next().await,
            DownloadEvent::Progress(4., 5.)
        ));
        assert!(
            matches!(attempt.next().await, DownloadEvent::Finished(Err(e)) if e == "retry failed")
        );
        assert!(current.is_closed());
    }

    #[cfg(feature = "net")]
    #[tokio::test]
    async fn download_checks_release_digest_and_size() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        for (size, digest, accepted) in [
            (Some(4), None, false),
            (Some(2), None, false),
            (Some(3), Some(format!("sha256:{}", "0".repeat(64))), false),
            (Some(3), Some("md5:unsupported".to_string()), false),
            (
                Some(3),
                Some(
                    "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
                        .to_string(),
                ),
                true,
            ),
            (None, None, true),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await.unwrap();
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
                    )
                    .await
                    .unwrap();
            });
            let (tx, _) = mpsc::unbounded_channel();
            let result = download(
                reqwest::Client::new(),
                format!("http://{address}/asset"),
                dir.path().to_path_buf(),
                &tx,
                size,
                digest,
            )
            .await;
            server.await.unwrap();
            assert_eq!(result.is_ok(), accepted, "{result:?}");
            if let Ok(path) = result {
                assert_eq!(std::fs::read(&path).unwrap(), b"abc");
                assert!(path.to_string_lossy().ends_with(PACKAGE));
            }
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_rolling_nightly_reports_the_matching_packages_version() {
        let asset = |name: &str| {
            json!({
                "name": name,
                "browser_download_url": format!("https://example.org/nightly/{name}"),
            })
        };
        let feed = json!({
            "tag_name": "nightly",
            "name": "Personal nightly #1 · 0df2ebe",
            "target_commitish": "0df2ebeff5a20d6da09ab0d19d879f05638daa79",
            "assets": [
                asset("LIVI-11.0.0-linux-riscv64.AppImage"),
                asset("LIVI-10.5.0-linux-arm64.AppImage"),
                asset("LIVI-10.5.0-linux-x64.AppImage"),
                asset("LIVI-10.5.0-macos-arm64.dmg"),
                asset("LIVI-10.5.0-macos-x64.dmg"),
                asset("LIVI-10.5.0-android-arm64.apk")
            ],
        });
        let r = release(&feed);
        assert_eq!(r.version, "10.5.0");
        assert_eq!(r.run, "1");
        assert!(r.commit.starts_with("0df2ebe"));
        assert_eq!(release(&json!({"tag_name": "nightly"})).version, "nightly");
    }

    #[test]
    fn the_feed_gives_version_commit_run_and_this_machines_build() {
        let feed = json!({
            "tag_name": "v9.1.0",
            "name": "LIVI nightly #482",
            "target_commitish": "abc1234",
            "assets": [
                { "name": "LIVI-9.1.0-arm64.AppImage", "browser_download_url": "https://x/arm", "size": 3, "digest": "sha256:test" },
                { "name": "LIVI-9.1.0-x86_64.AppImage", "browser_download_url": "https://x/x64", "size": 3, "digest": "sha256:test" },
                { "name": "LIVI-9.1.0-arm64.dmg", "browser_download_url": "https://x/dmg", "size": 3, "digest": "sha256:test" },
                { "name": "LIVI-9.1.0-android-arm64.apk", "browser_download_url": "https://x/apk", "size": 3, "digest": "sha256:test" }
            ]
        });
        let r = release(&feed);
        assert_eq!(r.size, Some(3));
        assert_eq!(r.digest.as_deref(), Some("sha256:test"));
        assert_eq!(
            (r.version.as_str(), r.commit.as_str(), r.run.as_str()),
            ("9.1.0", "abc1234", "482")
        );
        let assets = feed["assets"].as_array().unwrap();
        assert_eq!(
            pick_asset(assets, "x86_64", ".appimage").as_deref(),
            Some("https://x/x64")
        );
        assert_eq!(
            pick_asset(assets, "aarch64", ".appimage").as_deref(),
            Some("https://x/arm")
        );
        assert_eq!(
            pick_asset(assets, "aarch64", ".dmg").as_deref(),
            Some("https://x/dmg")
        );
        assert_eq!(pick_asset(assets, "x86_64", ".dmg"), None);
        assert_eq!(
            pick_asset(assets, "aarch64", ".apk").as_deref(),
            Some("https://x/apk")
        );
        assert_eq!(pick_asset(assets, "riscv64", ".appimage"), None);
        assert_eq!(
            pick_asset(
                &[json!({ "name": "LIVIx64.AppImage" })],
                "x86_64",
                ".appimage"
            ),
            None
        );
        assert_eq!(release(&json!({ "name": "V2.0" })).version, "2.0");
        assert_eq!(run_number("no number"), "");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_swap_survives_quotes_in_the_paths() {
        let script = swap_as_admin(
            Path::new("/Volumes/LIVI 2/LIVI.app"),
            Path::new("/Apps/it's.app"),
        );
        assert!(script.starts_with("do shell script \"sh -c 'set -e"));
        assert!(script.ends_with("'/Apps/it'\\\\''s.app'\" with administrator privileges"));
        assert!(script.contains(r#"src=\"$1\""#));
    }

    #[test]
    fn the_channel_picks_the_feed() {
        assert!(feed_url(false).ends_with("/releases/latest"));
        assert!(feed_url(true).ends_with("/releases/tags/nightly"));
    }
}

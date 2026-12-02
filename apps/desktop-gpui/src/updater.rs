//! In-app updater.
//!
//! A portable build keeps the user's transcripts, settings and speech model in
//! `data\` and `models\` beside the program. Re-downloading the whole zip and
//! replacing the folder wipes them, so the updater swaps only the program files
//! (`Tiktuv.exe`, `engine\`, `tools\`) and never touches those two folders.
//!
//! Flow: ask GitHub for the latest release -> download and unpack it into
//! `update\` beside the app (while the app keeps running) -> hand over to a
//! small PowerShell script that waits for the app to exit, swaps the files,
//! and starts the new version.
//!
//! Nothing here runs unless the user presses the button: Tiktuv makes no
//! network request of its own accord (see docs/privacy.md).

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::Context;
use serde::Deserialize;

use crate::app::{App, ToastTone};
use crate::format::format_bytes;
use crate::models::JobStatus;

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FETCH_SCRIPT: &str = include_str!("update_fetch.ps1");
const DOWNLOAD_SCRIPT: &str = include_str!("update_download.ps1");
const APPLY_SCRIPT: &str = include_str!("update_apply.ps1");

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading { done: u64, total: u64 },
    Installing,
}

enum Msg {
    Progress(u64),
    Done(Result<PathBuf, String>),
}

#[derive(Deserialize)]
struct RawRelease {
    tag: String,
    url: String,
    size: Option<u64>,
    digest: Option<String>,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Updating replaces files beside the exe, which only makes sense for a
/// packaged build (a source checkout is updated with git).
pub fn supported() -> bool {
    crate::backend::is_portable()
}

fn parse_version(text: &str) -> Option<Vec<u64>> {
    text.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

fn is_newer(remote: &str, local: &str) -> bool {
    match (parse_version(remote), parse_version(local)) {
        (Some(mut r), Some(mut l)) => {
            let len = r.len().max(l.len());
            r.resize(len, 0);
            l.resize(len, 0);
            r > l
        }
        _ => false,
    }
}

fn powershell() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

fn script_error(stdout: &str, stderr: &str) -> String {
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("ERROR "))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let detail = stderr.trim();
            if detail.is_empty() { "unknown error".into() } else { detail.to_owned() }
        })
}

fn write_script(dir: &Path, name: &str, body: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Ask GitHub for the latest release; `None` when this version is current.
async fn check() -> Result<Option<Release>, String> {
    let script = write_script(
        &std::env::temp_dir().join("tiktuv-update"),
        "update_fetch.ps1",
        FETCH_SCRIPT,
    )?;
    let output = tokio::time::timeout(
        Duration::from_secs(40),
        powershell().arg("-File").arg(&script).output(),
    )
    .await
    .map_err(|_| "timed out".to_string())?
    .map_err(|e| e.to_string())?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(script_error(&stdout, &String::from_utf8_lossy(&output.stderr)));
    }
    let raw: RawRelease = serde_json::from_str(stdout.trim()).map_err(|e| e.to_string())?;
    if !is_newer(&raw.tag, current_version()) {
        return Ok(None);
    }
    Ok(Some(Release {
        version: raw.tag.trim_start_matches(['v', 'V']).to_owned(),
        url: raw.url,
        size: raw.size.unwrap_or(0),
        sha256: raw
            .digest
            .and_then(|d| d.strip_prefix("sha256:").map(str::to_owned)),
    }))
}

fn staging_dir() -> Result<PathBuf, String> {
    crate::backend::exe_dir()
        .map(|dir| dir.join("update"))
        .ok_or_else(|| "cannot locate the application folder".to_string())
}

/// Download and unpack a release into `update\`; returns the folder holding
/// the new `Tiktuv.exe`.
async fn download(release: &Release, staging: &Path) -> Result<PathBuf, String> {
    let script = write_script(staging, "update_download.ps1", DOWNLOAD_SCRIPT)?;
    let output = powershell()
        .arg("-File")
        .arg(&script)
        .arg("-Url")
        .arg(&release.url)
        .arg("-Zip")
        .arg(staging.join("package.zip"))
        .arg("-Dest")
        .arg(staging.join("new"))
        .arg("-Sha")
        .arg(release.sha256.as_deref().unwrap_or(""))
        .output()
        .await
        .map_err(|e| e.to_string())?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        return Err(script_error(&stdout, &String::from_utf8_lossy(&output.stderr)));
    }
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("READY "))
        .map(|p| PathBuf::from(p.trim()))
        .ok_or_else(|| "the update did not unpack".to_string())
}

/// Start the swap script detached; the caller must exit right after.
fn launch_apply(new_root: &Path, staging: &Path) -> Result<(), String> {
    let app_dir = crate::backend::exe_dir().ok_or("cannot locate the application folder")?;
    let script = write_script(staging, "update_apply.ps1", APPLY_SCRIPT)?;
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ])
    .arg(&script)
    .arg("-AppDir")
    .arg(&app_dir)
    .arg("-NewRoot")
    .arg(new_root)
    .arg("-ProcId")
    .arg(std::process::id().to_string())
    .arg("-Staging")
    .arg(staging)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// If the last update could not be applied, the swap script left a note.
pub fn take_failure_note() -> Option<String> {
    let path = crate::backend::default_data_dir().join("update-failed.txt");
    let note = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(path);
    Some(note.trim().to_owned())
}

impl App {
    /// Sidebar button: check, or install when a newer version is known.
    pub(crate) fn update_clicked(&mut self, cx: &mut Context<Self>) {
        match self.updater.clone() {
            UpdateState::Idle | UpdateState::UpToDate => self.check_for_update(cx),
            UpdateState::Available(release) => self.install_update(release, cx),
            _ => {}
        }
    }

    fn check_for_update(&mut self, cx: &mut Context<Self>) {
        self.updater = UpdateState::Checking;
        cx.notify();
        let rt = self.api.rt().clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = async_channel::bounded(1);
            rt.spawn(async move {
                let _ = tx.send(check().await).await;
            });
            let result = rx.recv().await.unwrap_or_else(|_| Err("cancelled".into()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(release)) => {
                        this.toast(
                            ToastTone::Info,
                            format!("יש גרסה חדשה: {}", release.version),
                            Some(format!("התמלולים וההגדרות שלכם יישמרו. גודל ההורדה: {}. לחצו על ״עדכון״ כדי להתקין.", format_bytes(release.size))),
                        );
                        this.updater = UpdateState::Available(release);
                    }
                    Ok(None) => {
                        this.toast(ToastTone::Success, "הגרסה שלכם מעודכנת.", None);
                        this.updater = UpdateState::UpToDate;
                    }
                    Err(error) => {
                        this.toast(ToastTone::Error, "בדיקת העדכונים נכשלה.", Some(error));
                        this.updater = UpdateState::Idle;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install_update(&mut self, release: Release, cx: &mut Context<Self>) {
        if self
            .jobs
            .iter()
            .any(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued))
        {
            self.toast(
                ToastTone::Error,
                "יש תמלול שרץ כרגע.",
                Some("חכו שיסתיים ואז עדכנו — העדכון סוגר את התוכנה לרגע.".into()),
            );
            cx.notify();
            return;
        }
        let staging = match staging_dir() {
            Ok(dir) => dir,
            Err(error) => {
                self.toast(ToastTone::Error, "העדכון נכשל.", Some(error));
                cx.notify();
                return;
            }
        };

        self.updater = UpdateState::Downloading { done: 0, total: release.size };
        cx.notify();
        let rt = self.api.rt().clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = async_channel::unbounded::<Msg>();
            let zip = staging.join("package.zip");
            let task_staging = staging.clone();
            rt.spawn(async move {
                // Progress is the size of the zip on disk while it downloads.
                let mut work = Box::pin(download(&release, &task_staging));
                let mut tick = tokio::time::interval(Duration::from_millis(500));
                let result = loop {
                    tokio::select! {
                        r = &mut work => break r,
                        _ = tick.tick() => {
                            let done = std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
                            let _ = tx.send(Msg::Progress(done)).await;
                        }
                    }
                };
                let _ = tx.send(Msg::Done(result)).await;
            });

            while let Ok(msg) = rx.recv().await {
                match msg {
                    Msg::Progress(done) => {
                        let _ = this.update(cx, |this, cx| {
                            if let UpdateState::Downloading { total, .. } = this.updater {
                                this.updater = UpdateState::Downloading { done, total };
                                cx.notify();
                            }
                        });
                    }
                    Msg::Done(result) => {
                        let _ = this.update(cx, |this, cx| {
                            let applied = result.and_then(|root| {
                                this.updater = UpdateState::Installing;
                                launch_apply(&root, &staging)
                            });
                            match applied {
                                Ok(()) => {
                                    // Stop the engine, then leave: the script waits for us.
                                    if let Some(backend) = this.backend.take() {
                                        backend.shutdown();
                                    }
                                    cx.notify();
                                    cx.quit();
                                }
                                Err(error) => {
                                    let _ = std::fs::remove_dir_all(&staging);
                                    this.updater = UpdateState::Idle;
                                    this.toast(ToastTone::Error, "העדכון נכשל.", Some(error));
                                    cx.notify();
                                }
                            }
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }
}

/// Label for the sidebar button.
pub fn button_label(state: &UpdateState) -> String {
    match state {
        UpdateState::Idle => format!("בדיקת עדכונים · v{}", current_version()),
        UpdateState::Checking => "בודק עדכונים…".into(),
        UpdateState::UpToDate => format!("מעודכן · v{}", current_version()),
        UpdateState::Available(r) => format!("עדכון לגרסה {}", r.version),
        UpdateState::Downloading { done, total } if *total > 0 => {
            format!("מוריד… {}%", (done * 100 / total).min(99))
        }
        UpdateState::Downloading { .. } => "מוריד…".into(),
        UpdateState::Installing => "מתקין ומפעיל מחדש…".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_detected() {
        assert!(is_newer("v1.2.0", "1.1.1"));
        assert!(is_newer("1.1.2", "1.1.1"));
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(is_newer("2.0", "1.9.9"));
    }

    #[test]
    fn same_or_older_is_not_an_update() {
        assert!(!is_newer("v1.1.1", "1.1.1"));
        assert!(!is_newer("1.1.0", "1.1.1"));
        assert!(!is_newer("1.1", "1.1.0"));
    }

    #[test]
    fn garbage_is_never_an_update() {
        assert!(!is_newer("nightly", "1.1.1"));
        assert!(!is_newer("", "1.1.1"));
    }

    #[test]
    fn script_error_prefers_the_marker_line() {
        assert_eq!(script_error("x\nERROR boom\n", "stderr"), "boom");
        assert_eq!(script_error("", " bad "), "bad");
    }
}

//! Moves a folder over SFTP as one tar.gz. Returns false, having done nothing, when either
//! side has no `tar`, so the caller can fall back to file by file.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use anyhow::{Context as _, bail};
use russh_sftp::client::SftpSession;
use tokio::io::AsyncWriteExt;

use crate::docker::quote;
use crate::sftp::{self, Progress};
use crate::ssh::{self, Sessions};

/// Removes the local archive however the transfer ends.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn local_tar() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32/tar.exe");
    path.is_file().then_some(path)
}

fn unique() -> String {
    let nanos = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos:x}.tar.gz", std::process::id())
}

async fn run_tar(tar: &Path, args: &[&std::ffi::OsStr], progress: &Progress) -> anyhow::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = tokio::process::Command::new(tar)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let output = child.wait_with_output();
    tokio::pin!(output);
    let output = loop {
        tokio::select! {
            output = &mut output => break output?,
            () = tokio::time::sleep(Duration::from_millis(200)) => progress.check()?,
        }
    };
    if !output.status.success() {
        bail!(
            "本地 tar 出错：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

async fn shell(sessions: &Sessions, command: &str, seconds: u64) -> anyhow::Result<String> {
    let session = sessions.last().context("没有连接")?;
    ssh::exec_on(session, command, seconds).await
}

/// Whether folders can travel as one archive; otherwise they go file by file.
pub async fn usable(sessions: &Sessions) -> bool {
    local_tar().is_some() && has_tar(sessions).await
}

async fn has_tar(sessions: &Sessions) -> bool {
    // Servers that only allow SFTP refuse the command.
    shell(sessions, "command -v tar", 15)
        .await
        .is_ok_and(|o| o.contains("tar"))
}

fn check_remote(output: &str) -> anyhow::Result<()> {
    if output.contains("__rc=0") {
        return Ok(());
    }
    let lines: Vec<&str> = output
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("__rc="))
        .take(3)
        .collect();
    bail!("服务器 tar 出错：{}", lines.join(" "))
}

pub async fn upload(
    sftp: &SftpSession,
    sessions: &Sessions,
    folder: &Path,
    into: &str,
    progress: &Progress,
) -> anyhow::Result<bool> {
    let (Some(tar), Some(parent), Some(name)) = (local_tar(), folder.parent(), folder.file_name())
    else {
        return Ok(false);
    };
    progress.check()?;
    if !has_tar(sessions).await {
        return Ok(false);
    }
    let file = unique();
    let archive = Temp(std::env::temp_dir().join(format!("stb-{file}")));
    let remote = sftp::join(into, &format!(".stb-upload-{file}"));
    progress.stage("压缩中");
    let args = [
        "-czf".as_ref(),
        archive.0.as_os_str(),
        "-C".as_ref(),
        parent.as_os_str(),
        name,
    ];
    run_tar(&tar, &args, progress).await?;
    progress
        .total
        .fetch_add(tokio::fs::metadata(&archive.0).await?.len(), Relaxed);
    progress.stage("");
    let sent = async {
        let mut source = tokio::fs::File::open(&archive.0).await?;
        let mut target = sftp.create(remote.as_str()).await?;
        sftp::copy(&mut source, &mut target, progress).await?;
        target.shutdown().await?;
        progress.stage("解压中");
        let command = format!(
            "cd {} && tar -xzf {} --no-same-owner; rc=$?; rm -f {}; echo __rc=$rc",
            quote(into),
            quote(&remote),
            quote(&remote)
        );
        check_remote(&shell(sessions, &command, 1800).await?)
    }
    .await;
    if sent.is_err() {
        let _ = sftp.remove_file(remote.as_str()).await;
    }
    sent.map(|()| true)
}

/// `remote` is a folder; it ends up as a folder of the same name inside `into`.
pub async fn download(
    sftp: &SftpSession,
    sessions: &Sessions,
    remote: &str,
    into: &Path,
    progress: &Progress,
) -> anyhow::Result<bool> {
    let trimmed = remote.trim_end_matches('/');
    let (Some(tar), Some((parent, name))) = (local_tar(), trimmed.rsplit_once('/')) else {
        return Ok(false);
    };
    progress.check()?;
    if !has_tar(sessions).await {
        return Ok(false);
    }
    let file = unique();
    let archive = Temp(std::env::temp_dir().join(format!("stb-{file}")));
    let packed = format!("/tmp/.stb-download-{file}");
    progress.stage("压缩中");
    let parent = if parent.is_empty() { "/" } else { parent };
    let command = format!(
        "tar -czf {} --format=pax -C {} {}; echo __rc=$?",
        quote(&packed),
        quote(parent),
        quote(name)
    );
    let received = async {
        check_remote(&shell(sessions, &command, 1800).await?)?;
        progress
            .total
            .fetch_add(sftp.metadata(packed.as_str()).await?.len(), Relaxed);
        progress.stage("");
        let mut source = sftp.open(packed.as_str()).await?;
        let mut target = tokio::fs::File::create(&archive.0).await?;
        sftp::copy(&mut source, &mut target, progress).await?;
        target.flush().await?;
        anyhow::Ok(())
    }
    .await;
    let _ = sftp.remove_file(packed.as_str()).await;
    received?;
    progress.stage("解压中");
    tokio::fs::create_dir_all(into).await?;
    let args = [
        "-xzf".as_ref(),
        archive.0.as_os_str(),
        "-C".as_ref(),
        into.as_os_str(),
    ];
    run_tar(&tar, &args, progress).await?;
    Ok(true)
}

//! SFTP over its own SSH connection: listing, file operations and recursive transfers.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use anyhow::{Context as _, bail};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::ftp::Ftp;
use crate::pack;
use crate::ssh::{self, Notes, Target};

/// A remote file system: SFTP, or FTP / FTPS.
pub enum Files {
    Sftp {
        sftp: SftpSession,
        /// Keeps the connection, and any jump hosts, alive.
        sessions: ssh::Sessions,
        /// Keeps the connection shared with the terminals alive.
        _link: Option<std::sync::Arc<ssh::Connection>>,
    },
    Ftp(Box<Ftp>),
}

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    /// A folder, or a link to one.
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    /// Unix seconds.
    pub modified: u32,
    pub mode: u32,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    /// Set while packing or unpacking, when no bytes move.
    stage: Mutex<&'static str>,
}

impl Progress {
    pub fn stage(&self, text: &'static str) {
        *self.stage.lock().unwrap() = text;
    }

    pub fn current_stage(&self) -> &'static str {
        *self.stage.lock().unwrap()
    }

    pub(crate) fn check(&self) -> anyhow::Result<()> {
        if self.cancel.load(Relaxed) {
            bail!("已取消");
        }
        Ok(())
    }
}

pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((head, _)) => head.into(),
    }
}

fn base_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// A server-supplied name is only used locally when it is a single plain path component.
fn safe_name(name: &str) -> anyhow::Result<&str> {
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    if name.is_empty() || name == "." || name == ".." || name.chars().any(bad) {
        bail!("文件名不能保存到本地：{name}");
    }
    Ok(name)
}

impl Files {
    #[cfg(test)]
    pub async fn connect(target: &Target, notes: &Notes) -> anyhow::Result<Self> {
        Self::open(target, None, notes).await
    }

    /// Like `connect`, over the terminal's SSH connection when `shared` holds one.
    pub async fn open(
        target: &Target,
        shared: Option<&ssh::Shared>,
        notes: &Notes,
    ) -> anyhow::Result<Self> {
        if let Some(host) = target.chain.last().filter(|h| h.is_ftp()) {
            return Ok(Self::Ftp(Box::new(Ftp::connect(host, notes).await?)));
        }
        let (sessions, link) = match shared {
            Some(shared) => {
                let (link, _) = ssh::join(target, shared, notes).await?;
                (link.sessions().clone(), Some(link))
            }
            None => (ssh::connect(target, notes).await?, None),
        };
        let session = sessions.last().context("没有主机")?;
        let channel = session.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let sftp = SftpSession::new(channel.into_stream()).await?;
        sftp.set_timeout(30);
        Ok(Self::Sftp {
            sftp,
            sessions,
            _link: link,
        })
    }

    /// Where browsing starts.
    pub async fn home(&self) -> anyhow::Result<String> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.canonicalize(".").await?.to_string()),
            Self::Ftp(ftp) => ftp.home().await,
        }
    }

    /// Folders first, then by name.
    pub async fn list(&self, path: &str) -> anyhow::Result<Vec<Entry>> {
        let mut entries = match self {
            Self::Sftp { sftp, .. } => {
                let mut entries = Vec::new();
                for entry in sftp.read_dir(path).await? {
                    let name = entry.file_name().to_string();
                    let meta = entry.metadata();
                    let link = meta.file_type().is_symlink();
                    let mut dir = meta.file_type().is_dir();
                    // A link to a folder browses like a folder.
                    if link && let Ok(target) = sftp.metadata(join(path, &name)).await {
                        dir = target.file_type().is_dir();
                    }
                    entries.push(Entry {
                        name,
                        dir,
                        link,
                        size: meta.len(),
                        modified: meta.mtime.unwrap_or(0),
                        mode: meta.permissions.unwrap_or(0) & 0o7777,
                    });
                }
                entries
            }
            Self::Ftp(ftp) => ftp.list(path).await?,
        };
        entries.sort_by_key(|e| (!e.dir, e.name.to_lowercase()));
        Ok(entries)
    }

    /// The listing entry for `path`, or None when there is nothing there.
    async fn entry(&self, path: &str) -> anyhow::Result<Option<Entry>> {
        let name = base_name(path);
        let entries = self.list(&parent(path)).await?;
        Ok(entries.into_iter().find(|e| e.name == name))
    }

    pub async fn exists(&self, path: &str) -> anyhow::Result<bool> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.try_exists(path).await?),
            Self::Ftp(_) => Ok(self.entry(path).await?.is_some()),
        }
    }

    pub async fn packs(&self) -> bool {
        match self {
            Self::Sftp { sessions, .. } => pack::usable(sessions).await,
            Self::Ftp(_) => false,
        }
    }

    /// The files under the remote folder `from`, each with where it goes under `to`.
    /// Creates the local folders.
    pub async fn tree(
        &self,
        from: &str,
        to: PathBuf,
    ) -> anyhow::Result<Vec<(String, PathBuf, u64)>> {
        let mut pending = vec![(from.to_string(), to)];
        let mut files = Vec::new();
        while let Some((folder, target)) = pending.pop() {
            tokio::fs::create_dir_all(&target).await?;
            for entry in self.list(&folder).await? {
                if entry.link {
                    continue;
                }
                let child = join(&folder, &entry.name);
                let to = target.join(safe_name(&entry.name)?);
                if entry.dir {
                    pending.push((child, to));
                } else {
                    files.push((child, to, entry.size));
                }
            }
        }
        Ok(files)
    }

    /// The other direction: local files with their remote paths. Creates the remote folders.
    pub async fn mirror(&self, from: &Path, to: String) -> anyhow::Result<Vec<(PathBuf, String)>> {
        let mut pending = vec![(from.to_path_buf(), to)];
        let mut files = Vec::new();
        while let Some((folder, target)) = pending.pop() {
            if !self.exists(&target).await? {
                self.create_dir(&target).await?;
            }
            let mut children = tokio::fs::read_dir(&folder).await?;
            while let Some(child) = children.next_entry().await? {
                // Do not walk into linked folders: they can loop.
                if child.file_type().await?.is_symlink() && child.path().is_dir() {
                    continue;
                }
                let to = join(&target, &child.file_name().to_string_lossy());
                if child.path().is_dir() {
                    pending.push((child.path(), to));
                } else {
                    files.push((child.path(), to));
                }
            }
        }
        Ok(files)
    }

    pub async fn create_dir(&self, path: &str) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.create_dir(path).await?),
            Self::Ftp(ftp) => ftp.create_dir(path).await,
        }
    }

    /// Creates an empty file; an existing one is left alone.
    pub async fn create_file(&self, path: &str) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => {
                let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
                let mut file = sftp.open_with_flags(path, flags).await?;
                file.shutdown().await?;
                Ok(())
            }
            Self::Ftp(ftp) => {
                if self.exists(path).await? {
                    return Ok(());
                }
                ftp.create_file(path).await
            }
        }
    }

    pub async fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.rename(from, to).await?),
            Self::Ftp(ftp) => ftp.rename(from, to).await,
        }
    }

    pub async fn chmod(&self, path: &str, mode: u32) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => {
                let mut attributes = FileAttributes::empty();
                attributes.permissions = Some(mode);
                Ok(sftp.set_metadata(path, attributes).await?)
            }
            Self::Ftp(ftp) => ftp.chmod(path, mode).await,
        }
    }

    async fn remove_file(&self, path: &str) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.remove_file(path).await?),
            Self::Ftp(ftp) => ftp.remove_file(path).await,
        }
    }

    async fn remove_dir(&self, path: &str) -> anyhow::Result<()> {
        match self {
            Self::Sftp { sftp, .. } => Ok(sftp.remove_dir(path).await?),
            Self::Ftp(ftp) => ftp.remove_dir(path).await,
        }
    }

    /// Deletes a file, a link, or a whole folder. Links are never followed.
    pub async fn remove(&self, path: &str) -> anyhow::Result<()> {
        let folder = match self {
            Self::Sftp { sftp, .. } => sftp.symlink_metadata(path).await?.file_type().is_dir(),
            Self::Ftp(_) => {
                let entry = self.entry(path).await?.context("文件不存在")?;
                entry.dir && !entry.link
            }
        };
        if !folder {
            return self.remove_file(path).await;
        }
        let mut pending = vec![path.to_string()];
        let mut folders = Vec::new();
        while let Some(folder) = pending.pop() {
            for entry in self.list(&folder).await? {
                let child = join(&folder, &entry.name);
                if entry.dir && !entry.link {
                    pending.push(child);
                } else {
                    self.remove_file(&child).await?;
                }
            }
            folders.push(folder);
        }
        for folder in folders.into_iter().rev() {
            self.remove_dir(&folder).await?;
        }
        Ok(())
    }

    /// Downloads a file or folder into `into`. Links inside folders are skipped.
    pub async fn download(
        &self,
        remote: &str,
        into: &Path,
        progress: &Progress,
    ) -> anyhow::Result<()> {
        let local = into.join(safe_name(base_name(remote))?);
        self.download_to(remote, local, into, progress).await
    }

    /// Like `download`, but a single file may be saved under another name. A folder
    /// always keeps its own name inside `into`.
    pub async fn download_to(
        &self,
        remote: &str,
        local: PathBuf,
        into: &Path,
        progress: &Progress,
    ) -> anyhow::Result<()> {
        let (dir, size) = match self {
            Self::Sftp { sftp, .. } => {
                let meta = sftp.metadata(remote).await?;
                (meta.file_type().is_dir(), meta.len())
            }
            Self::Ftp(_) => {
                let entry = self.entry(remote).await?.context("文件不存在")?;
                (entry.dir, entry.size)
            }
        };
        if dir
            && let Self::Sftp { sftp, sessions, .. } = self
            && pack::download(sftp, sessions, remote, into, progress).await?
        {
            return Ok(());
        }
        let found = if dir {
            progress.check()?;
            self.tree(remote, local).await?
        } else {
            vec![(remote.to_string(), local, size)]
        };
        let mut files = Vec::with_capacity(found.len());
        for (from, to, size) in found {
            progress.total.fetch_add(size, Relaxed);
            files.push((from, to));
        }
        self.get_files(files, progress).await
    }

    /// Downloads each remote file to its local path, one after another.
    pub async fn get_files(
        &self,
        files: Vec<(String, PathBuf)>,
        progress: &Progress,
    ) -> anyhow::Result<()> {
        for (from, to) in files {
            // Into a side file first: a failed or cancelled download must not
            // leave half a file where a whole one was.
            let mut part = to.clone().into_os_string();
            part.push(".part");
            let part = PathBuf::from(part);
            let got = async {
                match self {
                    Self::Sftp { sftp, .. } => {
                        let mut source = sftp.open(from.as_str()).await?;
                        let mut target = tokio::fs::File::create(&part)
                            .await
                            .with_context(|| format!("无法写入 {}", to.display()))?;
                        copy(&mut source, &mut target, progress).await?;
                    }
                    Self::Ftp(ftp) => ftp.get(&from, &part, progress).await?,
                }
                tokio::fs::rename(&part, &to)
                    .await
                    .with_context(|| format!("无法写入 {}", to.display()))
            }
            .await;
            if got.is_err() {
                let _ = tokio::fs::remove_file(&part).await;
            }
            got?;
        }
        Ok(())
    }

    /// Uploads a file or folder into the remote folder `into`.
    pub async fn upload(
        &self,
        local: &Path,
        into: &str,
        progress: &Progress,
    ) -> anyhow::Result<()> {
        let name = local.file_name().context("无效的路径")?;
        if let Self::Sftp { sftp, sessions, .. } = self
            && tokio::fs::metadata(local).await?.is_dir()
            && pack::upload(sftp, sessions, local, into, progress).await?
        {
            return Ok(());
        }
        let to = join(into, &name.to_string_lossy());
        progress.check()?;
        let files = if tokio::fs::metadata(local).await?.is_dir() {
            self.mirror(local, to).await?
        } else {
            vec![(local.to_path_buf(), to)]
        };
        for (from, _) in &files {
            let size = tokio::fs::metadata(from).await?.len();
            progress.total.fetch_add(size, Relaxed);
        }
        self.put_files(files, progress).await
    }

    /// Uploads each local file to its remote path, one after another.
    pub async fn put_files(
        &self,
        files: Vec<(PathBuf, String)>,
        progress: &Progress,
    ) -> anyhow::Result<()> {
        for (from, to) in files {
            match self {
                Self::Sftp { sftp, .. } => {
                    let mut source = tokio::fs::File::open(&from).await?;
                    let mut target = sftp.create(to.as_str()).await?;
                    copy(&mut source, &mut target, progress).await?;
                    target.shutdown().await?;
                }
                Self::Ftp(ftp) => ftp.put(&from, &to, progress).await?,
            }
        }
        Ok(())
    }
}

pub(crate) async fn copy(
    from: &mut (impl tokio::io::AsyncRead + Unpin),
    to: &mut (impl tokio::io::AsyncWrite + Unpin),
    progress: &Progress,
) -> anyhow::Result<()> {
    let mut buffer = vec![0; 256 * 1024];
    loop {
        progress.check()?;
        let read = from.read(&mut buffer).await?;
        if read == 0 {
            to.flush().await?;
            return Ok(());
        }
        to.write_all(&buffer[..read]).await?;
        progress.done.fetch_add(read as u64, Relaxed);
    }
}

#[cfg(test)]
#[path = "sftp_test.rs"]
mod tests;

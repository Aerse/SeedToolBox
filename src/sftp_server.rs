//! A throwaway SFTP server over a temporary folder, for tests. "/" is that folder.

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::PathBuf;

use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
};

/// Permissions received by `setstat`, by path.
pub static SET_MODES: std::sync::Mutex<std::collections::BTreeMap<String, u32>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub struct Disk {
    pub root: PathBuf,
    /// Folder handles already listed.
    listed: HashSet<Vec<u8>>,
    open: HashMap<Vec<u8>, std::fs::File>,
}

impl Disk {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            listed: HashSet::new(),
            open: HashMap::new(),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    fn attrs(&self, path: PathBuf) -> Result<FileAttributes, StatusCode> {
        std::fs::metadata(path)
            .map(|m| FileAttributes::from(&m))
            .map_err(|_| StatusCode::NoSuchFile)
    }
}

fn done(id: u32, result: std::io::Result<()>) -> Result<Status, StatusCode> {
    result.map_err(|_| StatusCode::Failure)?;
    Ok(Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".into(),
        language_tag: "en-US".into(),
    })
}

impl russh_sftp::server::Handler for Disk {
    type Error = StatusCode;

    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let file = std::fs::OpenOptions::new()
            .read(pflags.contains(OpenFlags::READ))
            .write(pflags.contains(OpenFlags::WRITE))
            .create(pflags.contains(OpenFlags::CREATE))
            .create_new(pflags.contains(OpenFlags::EXCLUDE))
            .truncate(pflags.contains(OpenFlags::TRUNCATE))
            .open(self.path(&filename))
            .map_err(|_| StatusCode::Failure)?;
        let handle = format!("f{id}").into_bytes();
        self.open.insert(handle.clone(), file);
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
        self.open.remove(handle.as_bytes());
        self.listed.remove(handle.as_bytes());
        done(id, Ok(()))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let file = self
            .open
            .get_mut(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        let mut data = vec![0; len as usize];
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| StatusCode::Failure)?;
        let read = file.read(&mut data).map_err(|_| StatusCode::Failure)?;
        if read == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(read);
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let file = self
            .open
            .get_mut(handle.as_bytes())
            .ok_or(StatusCode::Failure)?;
        let written = file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| file.write_all(&data));
        done(id, written)
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        let attrs = self.attrs(self.path(&path))?;
        Ok(Attrs { id, attrs })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
        self.stat(id, path).await
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        self.attrs(self.path(&path))?;
        // Windows has no mode bits; keep the request so a test can read it.
        if let Some(mode) = attrs.permissions {
            SET_MODES.lock().unwrap().insert(path, mode);
        }
        done(id, Ok(()))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, StatusCode> {
        if !self.path(&path).is_dir() {
            return Err(StatusCode::NoSuchFile);
        }
        // Unique per open, or two listings of one folder would share their state.
        Ok(Handle {
            id,
            handle: format!("{id}:{path}").into_bytes().into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        if !self.listed.insert(handle.as_bytes().to_vec()) {
            return Err(StatusCode::Eof);
        }
        let name = String::from_utf8_lossy(handle.as_bytes());
        let path = self.path(name.split_once(':').map_or("", |(_, path)| path));
        let files = std::fs::read_dir(path)
            .map_err(|_| StatusCode::Failure)?
            .filter_map(Result::ok)
            .filter_map(|e| {
                let attrs = FileAttributes::from(&e.metadata().ok()?);
                Some(File::new(
                    e.file_name().to_string_lossy().into_owned(),
                    attrs,
                ))
            })
            .collect();
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, StatusCode> {
        done(id, std::fs::remove_file(self.path(&filename)))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _: FileAttributes,
    ) -> Result<Status, StatusCode> {
        done(id, std::fs::create_dir(self.path(&path)))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
        done(id, std::fs::remove_dir(self.path(&path)))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, StatusCode> {
        done(
            id,
            std::fs::rename(self.path(&oldpath), self.path(&newpath)),
        )
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, StatusCode> {
        let full = if path == "." { "/" } else { path.as_str() };
        Ok(Name {
            id,
            files: vec![File::dummy(full.to_string())],
        })
    }
}

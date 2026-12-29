//! ZMODEM (`rz` / `sz` typed in a remote shell): the protocol and the files, without the UI.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use zmodem2::{Action, Event, FileInfo, Position, Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    /// The other side runs `sz`.
    Download,
    /// The other side runs `rz`.
    Upload,
}

/// Where a transfer starts in terminal output.
pub fn detect(data: &[u8]) -> Option<(usize, Direction)> {
    data.windows(6).enumerate().find_map(|(at, w)| match w {
        b"**\x18B00" => Some((at, Direction::Download)),
        b"**\x18B01" => Some((at, Direction::Upload)),
        _ => None,
    })
}

pub enum Step {
    /// Bytes for the other side.
    Wire(Vec<u8>),
    /// A line for the terminal.
    Text(String),
    /// Ask where to save, then call [`Transfer::folder`].
    NeedFolder,
    /// Ask what to send, then call [`Transfer::files`].
    NeedFiles,
    /// Over. These bytes followed the transfer and belong to the terminal.
    Done(Vec<u8>),
}

enum Peer {
    Receive(Box<Receiver>),
    Send(Box<Sender>),
}

/// What one turn of the state machine asked for, copied out of its borrow.
enum Work {
    Wire(Vec<u8>),
    Read(u32, usize),
    Write(Vec<u8>),
    Offered(String, Option<u32>),
    Completed,
    Finished,
    Aborted,
    Idle,
}

fn work(action: Action) -> Work {
    match action {
        Action::WriteWire(bytes) => Work::Wire(bytes.to_vec()),
        Action::ReadFile { offset, max_len } => Work::Read(offset.get(), max_len),
        Action::WriteFile(bytes) => Work::Write(bytes.to_vec()),
        Action::Event(Event::FileStarted(info)) => Work::Offered(
            String::from_utf8_lossy(info.name).into_owned(),
            info.size.map(Position::get),
        ),
        Action::Event(Event::FileCompleted) => Work::Completed,
        Action::Event(Event::SessionCompleted) => Work::Finished,
        Action::Event(Event::Aborted) => Work::Aborted,
        _ => Work::Idle,
    }
}

pub struct Transfer {
    peer: Peer,
    input: Vec<u8>,
    /// The file being moved: handle, path, bytes done and size.
    file: Option<(File, PathBuf, u64, u64)>,
    folder: Option<PathBuf>,
    /// The name of an offer waiting for the folder.
    offer: Option<(String, u64)>,
    queue: std::collections::VecDeque<PathBuf>,
    /// The sender is ready for its next file.
    next: bool,
    waiting: bool,
    /// An upload that has not asked for its files yet.
    ask: bool,
    errors: u32,
    percent: u64,
    /// When the current file started, for the speed.
    started: std::time::Instant,
    /// Columns of the terminal; the progress line must not wrap.
    pub width: usize,
}

/// A path in `folder` for a name sent by the other side, never overwriting.
fn target(folder: &Path, name: &str) -> PathBuf {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut name: String = name
        .chars()
        .map(|c| {
            if r#"<>:"/\|?*"#.contains(c) || c < ' ' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.trim_matches(['.', ' ']).is_empty() {
        name = "file".into();
    }
    let first = folder.join(&name);
    if !first.exists() {
        return first;
    }
    let path = Path::new(&name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|i| folder.join(format!("{stem} ({i}){extension}")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

impl Transfer {
    pub fn new(direction: Direction) -> Option<Self> {
        let peer = match direction {
            Direction::Download => {
                let mut receiver = Receiver::new().ok()?;
                receiver.set_manual_file_accept(true);
                Peer::Receive(Box::new(receiver))
            }
            Direction::Upload => Peer::Send(Box::new(Sender::new().ok()?)),
        };
        Some(Self {
            peer,
            input: Vec::new(),
            file: None,
            folder: None,
            offer: None,
            queue: Default::default(),
            next: false,
            waiting: false,
            ask: direction == Direction::Upload,
            errors: 0,
            percent: 0,
            started: std::time::Instant::now(),
            width: 80,
        })
    }

    /// Takes output of the other side.
    pub fn feed(&mut self, data: &[u8]) -> Vec<Step> {
        self.input.extend_from_slice(data);
        self.run()
    }

    /// The folder for downloads; None cancels.
    pub fn folder(&mut self, folder: Option<PathBuf>) -> Vec<Step> {
        self.waiting = false;
        let (Some(folder), Some((name, size))) = (folder, self.offer.take()) else {
            return self.abort();
        };
        self.folder = Some(folder);
        self.started = std::time::Instant::now();
        let mut steps = Vec::new();
        self.accept(&name, size, &mut steps);
        steps.extend(self.run());
        steps
    }

    /// The files to upload; none cancels.
    pub fn files(&mut self, files: Vec<PathBuf>) -> Vec<Step> {
        self.waiting = false;
        if files.is_empty() {
            return self.abort();
        }
        self.queue = files.into();
        self.next = true;
        self.run()
    }

    /// A download's sender still owes its closing "OO".
    pub fn awaits_over_and_out(&self) -> bool {
        self.folder.is_some()
    }

    /// Stops both sides and removes a half received file.
    pub fn abort(&mut self) -> Vec<Step> {
        match &mut self.peer {
            Peer::Receive(receiver) => {
                let _ = receiver.abort();
            }
            Peer::Send(sender) => sender.abort(),
        }
        self.discard();
        let mut steps = Vec::new();
        if let Work::Wire(bytes) = self.poll() {
            steps.push(Step::Wire(bytes));
        }
        steps.push(Step::Text("\r\n\x1b[33m已取消传输\x1b[0m\r\n".into()));
        steps.push(Step::Done(Vec::new()));
        steps
    }

    fn discard(&mut self) {
        if let Some((file, path, ..)) = self.file.take()
            && matches!(self.peer, Peer::Receive(_))
        {
            drop(file);
            let _ = std::fs::remove_file(path);
        }
    }

    fn poll(&mut self) -> Work {
        let next = match &mut self.peer {
            Peer::Receive(receiver) => work(receiver.poll()),
            Peer::Send(sender) => work(sender.poll()),
        };
        if let Work::Wire(bytes) = &next {
            match &mut self.peer {
                Peer::Receive(receiver) => receiver.wire_written(bytes.len()),
                Peer::Send(sender) => sender.wire_written(bytes.len()),
            }
        }
        next
    }

    fn accept(&mut self, name: &str, size: u64, steps: &mut Vec<Step>) {
        let (Some(folder), Peer::Receive(receiver)) = (&self.folder, &mut self.peer) else {
            return;
        };
        let path = target(folder, name);
        match File::create_new(&path) {
            Ok(file) => {
                self.file = Some((file, path, 0, size));
                let _ = receiver.accept_file_at(0);
            }
            Err(error) => {
                steps.push(Step::Text(format!(
                    "\r\n\x1b[31m无法写入 {}：{error}\x1b[0m\r\n",
                    path.display()
                )));
                let _ = receiver.skip_file();
            }
        }
    }

    /// The next file of an upload, or the end of the session.
    fn start_next(&mut self, steps: &mut Vec<Step>) {
        let Peer::Send(sender) = &mut self.peer else {
            return;
        };
        while let Some(path) = self.queue.pop_front() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let opened = File::open(&path).and_then(|f| {
                let meta = f.metadata()?;
                Ok((f, meta))
            });
            let problem = match opened {
                Ok((file, meta)) => match u32::try_from(meta.len()) {
                    Ok(size) => {
                        let mut info = FileInfo::new(name.as_bytes(), Some(Position::new(size)));
                        if let Some(time) = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        {
                            info = info.with_modified(time.as_secs() as u32);
                        }
                        match sender.start_file(info) {
                            Ok(()) => {
                                self.percent = 0;
                                self.started = std::time::Instant::now();
                                self.file = Some((file, path.clone(), 0, size.into()));
                                return;
                            }
                            Err(error) => error.to_string(),
                        }
                    }
                    Err(_) => "ZMODEM 不支持超过 4GB 的文件".into(),
                },
                Err(error) => error.to_string(),
            };
            steps.push(Step::Text(format!(
                "\r\n\x1b[31m跳过 {name}：{problem}\x1b[0m\r\n"
            )));
        }
        let _ = sender.finish();
    }

    fn progress(&mut self, steps: &mut Vec<Step>, end: bool) {
        let Some((_, path, done, size)) = &self.file else {
            return;
        };
        let percent = (done * 100).checked_div(*size).unwrap_or(100).min(100);
        // The last chunk is reported by the completion, with its line break.
        if !end && (percent == self.percent || percent == 100) {
            return;
        }
        self.percent = percent;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let speed = *done as f64 / self.started.elapsed().as_secs_f64().max(0.001);
        let stats = format!(
            "{percent}% {}/{} {}/s",
            crate::filepanel::size_text(*done),
            crate::filepanel::size_text(*size),
            crate::filepanel::size_text(speed as u64),
        );
        // Name, bar and numbers share one row; wide characters count twice.
        let room = self.width.saturating_sub(stats.len() + 5);
        let bar_width = (room / 2).min(20);
        let mut used = 0;
        let name: String = name
            .chars()
            .take_while(|c| {
                used += if c.is_ascii() { 1 } else { 2 };
                used <= room - bar_width
            })
            .collect();
        let bar = "#".repeat(percent as usize * bar_width / 100);
        let tail = if end { "\r\n" } else { "" };
        steps.push(Step::Text(format!(
            "\r\x1b[K\x1b[36m{name}\x1b[0m [{bar:.<bar_width$}] {stats}{tail}",
        )));
    }

    fn run(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut wire = Vec::new();
        if std::mem::take(&mut self.ask) {
            self.waiting = true;
            steps.push(Step::NeedFiles);
        }
        while !self.waiting {
            match self.poll() {
                Work::Wire(bytes) => wire.extend(bytes),
                Work::Read(offset, max) => {
                    let Peer::Send(sender) = &mut self.peer else {
                        break;
                    };
                    let mut data = vec![0; max];
                    let read = self.file.as_mut().and_then(|(file, _, done, _)| {
                        file.seek(SeekFrom::Start(offset.into())).ok()?;
                        let n = file.read(&mut data).ok()?;
                        *done = u64::from(offset) + n as u64;
                        Some(n)
                    });
                    match read {
                        Some(n) if sender.submit_file(&data[..n]).is_ok() => {
                            self.progress(&mut steps, false);
                        }
                        _ => return self.fail(steps, "读取文件失败"),
                    }
                }
                Work::Write(bytes) => {
                    let written = self.file.as_mut().is_some_and(|(file, _, done, _)| {
                        *done += bytes.len() as u64;
                        file.write_all(&bytes).is_ok()
                    });
                    let Peer::Receive(receiver) = &mut self.peer else {
                        break;
                    };
                    if !written || receiver.file_written(bytes.len()).is_err() {
                        return self.fail(steps, "写入文件失败");
                    }
                    self.progress(&mut steps, false);
                }
                Work::Offered(name, size) => {
                    self.percent = 0;
                    self.started = std::time::Instant::now();
                    let size = size.map_or(0, u64::from);
                    if self.folder.is_some() {
                        self.accept(&name, size, &mut steps);
                    } else {
                        self.offer = Some((name, size));
                        self.waiting = true;
                        steps.push(Step::NeedFolder);
                    }
                }
                Work::Completed => {
                    let skipped = matches!(&self.peer, Peer::Send(s) if s.last_file_skipped());
                    if !skipped {
                        self.progress(&mut steps, true);
                    }
                    self.file = None;
                    self.next = matches!(self.peer, Peer::Send(_));
                }
                Work::Finished => {
                    if !wire.is_empty() {
                        steps.push(Step::Wire(std::mem::take(&mut wire)));
                    }
                    if let Some(folder) = &self.folder {
                        steps.push(Step::Text(format!(
                            "\x1b[90m已保存到 {}\x1b[0m\r\n",
                            folder.display()
                        )));
                    }
                    // `sz` ends with "OO".
                    let mut rest = std::mem::take(&mut self.input);
                    // The line ending of the last header is not for the screen.
                    let end = rest
                        .iter()
                        .position(|b| !matches!(b, b'\r' | b'\n' | 0x8a | 0x11));
                    rest.drain(..end.unwrap_or(rest.len()));
                    if matches!(self.peer, Peer::Receive(_)) && rest.starts_with(b"OO") {
                        rest.drain(..2);
                    }
                    steps.push(Step::Done(rest));
                    return steps;
                }
                Work::Aborted => return self.fail(steps, "对方取消了传输"),
                Work::Idle => {
                    if std::mem::take(&mut self.next) {
                        self.start_next(&mut steps);
                        continue;
                    }
                    if self.input.is_empty() {
                        break;
                    }
                    let taken = match &mut self.peer {
                        Peer::Receive(receiver) => receiver.submit_wire(&self.input),
                        Peer::Send(sender) => sender.submit_wire(&self.input),
                    };
                    match taken {
                        Ok(0) => break,
                        Ok(n) => drop(self.input.drain(..n)),
                        Err(_) if self.errors < 10 => {
                            self.errors += 1;
                            self.input.clear();
                        }
                        Err(error) => return self.fail(steps, &error.to_string()),
                    }
                }
            }
        }
        if !wire.is_empty() {
            steps.push(Step::Wire(wire));
        }
        steps
    }

    fn fail(&mut self, mut steps: Vec<Step>, message: &str) -> Vec<Step> {
        steps.push(Step::Text(format!(
            "\r\n\x1b[31mZMODEM 传输出错：{message}\x1b[0m\r\n"
        )));
        steps.extend(self.abort());
        steps
    }
}

#[cfg(test)]
#[path = "zmodem_test.rs"]
mod tests;

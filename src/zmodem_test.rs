use std::path::PathBuf;

use zmodem2::{Action, Event, FileInfo, Position, Receiver, Sender};

use super::{Direction, Step, Transfer, detect, target};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stb-zmodem-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn data() -> Vec<u8> {
    (0..300_000u32).map(|i| (i * 31 % 256) as u8).collect()
}

/// Sorts our steps into bytes for the peer and flags.
#[derive(Default)]
struct Ours {
    wire: Vec<u8>,
    text: String,
    done: bool,
    folder: bool,
    files: bool,
}

impl Ours {
    fn take(&mut self, steps: Vec<Step>) {
        for step in steps {
            match step {
                Step::Wire(bytes) => self.wire.extend(bytes),
                Step::Text(text) => self.text.push_str(&text),
                Step::NeedFolder => self.folder = true,
                Step::NeedFiles => self.files = true,
                Step::Done(_) => self.done = true,
            }
        }
    }
}

#[test]
fn receives_a_file_from_sz() {
    let dir = scratch("down");
    std::fs::write(dir.join("a.bin"), b"old").unwrap();
    let content = data();
    let mut peer = Sender::new().unwrap();
    let size = Position::new(content.len() as u32);
    peer.start_file(FileInfo::new(b"a.bin", Some(size)))
        .unwrap();

    let (mut ours, mut transfer) = (Ours::default(), None::<Transfer>);
    let mut to_peer = Vec::new();
    let mut finished = false;
    for _ in 0..100_000 {
        match peer.poll() {
            Action::WriteWire(bytes) => {
                let bytes = bytes.to_vec();
                peer.wire_written(bytes.len());
                if transfer.is_none() {
                    let (_, direction) = detect(&bytes).unwrap();
                    assert_eq!(direction, Direction::Download);
                    transfer = Transfer::new(direction);
                }
                if !ours.done {
                    ours.take(transfer.as_mut().unwrap().feed(&bytes));
                }
            }
            Action::ReadFile { offset, max_len } => {
                let at = offset.get() as usize;
                let end = (at + max_len).min(content.len());
                peer.submit_file(&content[at..end]).unwrap();
            }
            Action::Event(Event::FileCompleted) => peer.finish().unwrap(),
            Action::Event(Event::SessionCompleted) => {
                finished = true;
                break;
            }
            _ => {
                if ours.folder {
                    ours.folder = false;
                    let steps = transfer.as_mut().unwrap().folder(Some(dir.clone()));
                    ours.take(steps);
                }
                to_peer.append(&mut ours.wire);
                let n = peer.submit_wire(&to_peer).unwrap();
                to_peer.drain(..n);
            }
        }
    }
    assert!(finished && ours.done, "{}", ours.text);
    assert_eq!(std::fs::read(dir.join("a (1).bin")).unwrap(), content);
    assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), b"old");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sends_a_file_to_rz() {
    let dir = scratch("up");
    let content = data();
    std::fs::write(dir.join("up.bin"), &content).unwrap();
    let mut peer = Receiver::new().unwrap();
    let (mut ours, mut transfer) = (Ours::default(), None::<Transfer>);
    let (mut to_peer, mut got) = (Vec::new(), Vec::new());
    let mut finished = false;
    for _ in 0..100_000 {
        match peer.poll() {
            Action::WriteWire(bytes) => {
                let bytes = bytes.to_vec();
                peer.wire_written(bytes.len());
                if transfer.is_none() {
                    let (_, direction) = detect(&bytes).unwrap();
                    assert_eq!(direction, Direction::Upload);
                    transfer = Transfer::new(direction);
                }
                if !ours.done {
                    ours.take(transfer.as_mut().unwrap().feed(&bytes));
                }
            }
            Action::WriteFile(bytes) => {
                got.extend_from_slice(bytes);
                let n = bytes.len();
                peer.file_written(n).unwrap();
            }
            Action::Event(Event::SessionCompleted) => {
                finished = true;
                break;
            }
            _ => {
                if ours.files {
                    ours.files = false;
                    let steps = transfer.as_mut().unwrap().files(vec![dir.join("up.bin")]);
                    ours.take(steps);
                }
                to_peer.append(&mut ours.wire);
                let n = peer.submit_wire(&to_peer).unwrap();
                to_peer.drain(..n);
            }
        }
    }
    assert!(finished, "{}", ours.text);
    assert_eq!(got, content);
    assert!(ours.text.contains("100%"), "{}", ours.text);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cancelling_and_bad_names() {
    let mut transfer = Transfer::new(Direction::Upload).unwrap();
    let mut ours = Ours::default();
    ours.take(transfer.files(Vec::new()));
    assert!(ours.done && ours.wire.contains(&0x18));
    let dir = scratch("names");
    assert_eq!(target(&dir, "../../x:y?.txt"), dir.join("x_y_.txt"));
    assert_eq!(target(&dir, ".."), dir.join("file"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs the real `lrz` / `lsz` over pipes and moves our side of the transfer.
fn with_lrzsz(program: &str, args: &[&str], cwd: &std::path::Path, mut ours: Ours, pick: PathBuf) {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let folder = std::env::var("SEEDTOOLBOX_LRZSZ").expect("folder with lrz.exe and lsz.exe");
    let mut child = Command::new(PathBuf::from(folder).join(program))
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(n @ 1..) = stdout.read(&mut buffer) {
            if send.send(buffer[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut transfer = None::<Transfer>;
    let mut seen = Vec::new();
    while !ours.done {
        let bytes = receive
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|e| panic!("{program}: {e}: {}", ours.text));
        match &mut transfer {
            Some(transfer) => ours.take(transfer.feed(&bytes)),
            None => {
                seen.extend(bytes);
                let Some((at, direction)) = detect(&seen) else {
                    continue;
                };
                let mut new = Transfer::new(direction).unwrap();
                ours.take(new.feed(&seen[at..]));
                transfer = Some(new);
            }
        }
        let transfer = transfer.as_mut().unwrap();
        if std::mem::take(&mut ours.folder) {
            ours.take(transfer.folder(Some(pick.clone())));
        }
        if std::mem::take(&mut ours.files) {
            ours.take(transfer.files(vec![pick.clone()]));
        }
        let _ = stdin.write_all(&std::mem::take(&mut ours.wire));
        let _ = stdin.flush();
    }
    drop(stdin);
    assert!(child.wait().unwrap().success(), "{}", ours.text);
}

#[test]
#[ignore = "needs lrzsz: set SEEDTOOLBOX_LRZSZ"]
fn real_lrzsz_both_ways() {
    let (from, to) = (scratch("real-from"), scratch("real-to"));
    let content = data();
    std::fs::write(from.join("a.bin"), &content).unwrap();
    with_lrzsz("lsz.exe", &["a.bin"], &from, Ours::default(), to.clone());
    assert_eq!(std::fs::read(to.join("a.bin")).unwrap(), content);
    let up = scratch("real-up");
    with_lrzsz("lrz.exe", &[], &up, Ours::default(), from.join("a.bin"));
    assert_eq!(std::fs::read(up.join("a.bin")).unwrap(), content);
    for dir in [from, to, up] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

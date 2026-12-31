//! How `scripts/install.ps1` asks this process, and no other, to quit: it signals an event
//! named after the process id. A refusal is written to a file it reads.

use std::{fs, path::PathBuf};

use futures::channel::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::HSTRING;

use crate::tray::Command;

fn reply() -> PathBuf {
    std::env::temp_dir().join(format!("SeedToolBox/quit-{}.txt", std::process::id()))
}

/// Starts waiting. The event existing also tells the script that startup got this far.
pub fn listen(sender: UnboundedSender<Command>) {
    let name = format!("Local\\SeedToolBoxRs.Quit.{}", std::process::id());
    // SAFETY: the name outlives the call; the handle is kept until the process exits.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, &HSTRING::from(name)) }) else {
        return;
    };
    let event = event.0 as isize;
    std::thread::spawn(move || {
        // SAFETY: the handle is never closed.
        while unsafe { WaitForSingleObject(HANDLE(event as *mut _), INFINITE) } == WAIT_OBJECT_0 {
            if sender.unbounded_send(Command::QuitForUpdate).is_err() {
                break;
            }
        }
    });
}

pub fn refuse(reasons: &[&str]) {
    let path = reply();
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, reasons.join("、")));
    if let Err(error) = written {
        eprintln!("写不出拒绝原因：{error}");
    }
}

#[cfg(test)]
mod tests {
    use futures::{StreamExt as _, channel::mpsc, executor::block_on};
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};

    use super::*;

    #[test]
    fn signalling_this_process_asks_it_to_quit() {
        let (sender, mut receiver) = mpsc::unbounded();
        listen(sender);
        let name = format!("Local\\SeedToolBoxRs.Quit.{}", std::process::id());
        // SAFETY: the name outlives the call.
        unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)).unwrap();
            SetEvent(event).unwrap();
        }
        assert!(matches!(
            block_on(receiver.next()),
            Some(Command::QuitForUpdate)
        ));
        refuse(&["正在录屏", "正在同步"]);
        assert_eq!(fs::read_to_string(reply()).unwrap(), "正在录屏、正在同步");
        fs::remove_file(reply()).unwrap();
    }

    #[test]
    fn a_shell_with_a_program_running_is_noticed() {
        use std::os::windows::process::CommandExt as _;
        let me = [std::process::id()];
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .creation_flags(0x0800_0000)
            .spawn()
            .unwrap();
        assert!(crate::win::any_has_child(&me));
        assert!(!crate::win::any_has_child(&[]));
        std::process::Command::new("taskkill")
            .args(["/t", "/f", "/pid", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        child.wait().unwrap();
    }
}

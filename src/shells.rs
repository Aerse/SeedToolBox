//! The local shells installed on this computer.

use std::path::PathBuf;
use std::sync::LazyLock;

pub struct Shell {
    /// The id stored in the settings.
    pub id: &'static str,
    pub name: &'static str,
    pub program: String,
    pub args: Vec<String>,
}

pub static ALL: LazyLock<Vec<Shell>> = LazyLock::new(detect);

/// The names of [`ALL`], for a choice field.
pub static NAMES: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| ALL.iter().map(|s| s.name).collect());

/// The shell with this id, or the first one.
pub fn get(id: &str) -> &'static Shell {
    ALL.iter().find(|s| s.id == id).unwrap_or(&ALL[0])
}

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn detect() -> Vec<Shell> {
    let mut list = Vec::new();
    let mut add = |id, name, program: PathBuf, args: &[&str]| {
        list.push(Shell {
            id,
            name,
            program: program.to_string_lossy().into_owned(),
            args: args.iter().map(|a| a.to_string()).collect(),
        });
    };
    let system = var("SystemRoot").join("System32");
    let on_path = std::env::split_paths(&var("PATH"))
        .map(|dir| dir.join("pwsh.exe"))
        .find(|path| path.is_file());
    let installed = var("ProgramFiles").join(r"PowerShell\7\pwsh.exe");
    if let Some(pwsh) = on_path.or_else(|| installed.is_file().then_some(installed)) {
        add("pwsh", "PowerShell 7", pwsh, &["-NoLogo"]);
    }
    let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    add("powershell", "Windows PowerShell", powershell, &["-NoLogo"]);
    add("cmd", "命令提示符", system.join("cmd.exe"), &[]);
    if system.join("wsl.exe").is_file() {
        add("wsl", "WSL", system.join("wsl.exe"), &["~"]);
    }
    let git_bash = [
        var("ProgramFiles").join(r"Git\bin\bash.exe"),
        var("LOCALAPPDATA").join(r"Programs\Git\bin\bash.exe"),
    ];
    if let Some(bash) = git_bash.into_iter().find(|p| p.is_file()) {
        add("gitbash", "Git Bash", bash, &["--login", "-i"]);
    }
    list
}

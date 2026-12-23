//! Runs a typed command in a new terminal window in a folder. The window
//! stays open afterwards, in a shell in that folder.
//!
//! - Windows: `cmd /k`.
//! - macOS: a temporary `.command` script opened with Terminal (no
//!   AppleScript, so no permission to control Terminal is asked).
//! - Linux (development only): `x-terminal-emulator`.

#[cfg(any(windows, test))]
use std::ffi::OsString;
use std::io;
use std::path::Path;

/// Starts `command` in `dir`. The command runs nowhere else: a missing
/// folder is an error. Call off the UI thread.
pub fn run(dir: &Path, command: &str) -> io::Result<()> {
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "폴더를 열 수 없습니다",
        ));
    }
    start(dir, command)
}

#[cfg(windows)]
fn start(dir: &Path, command: &str) -> io::Result<()> {
    let cmd = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    let (params, dir) = cmd_params(dir, command);
    super::imp::shell_execute(&cmd, Some(&params), dir)
}

/// Parameters and working folder for `cmd`. `/s` drops only the outer
/// quotes, so `command` arrives as typed. `cmd` cannot work in a UNC
/// folder: `pushd` maps a drive for it, and when that fails the window
/// closes after a pause instead of running the command elsewhere.
#[cfg(any(windows, test))]
fn cmd_params<'a>(dir: &'a Path, command: &str) -> (OsString, Option<&'a Path>) {
    let bytes = dir.as_os_str().as_encoded_bytes();
    let unc = bytes.starts_with(br"\\") && !bytes.starts_with(br"\\?\");
    let mut params = OsString::from("/s /k \"");
    if unc {
        params.push("pushd \"");
        params.push(dir);
        params.push("\" || (pause & exit) & ");
    }
    params.push(command);
    params.push("\"");
    (params, (!unc).then_some(dir))
}

#[cfg(target_os = "macos")]
fn start(dir: &Path, command: &str) -> io::Result<()> {
    let script = write_script(dir, command)?;
    let status = std::process::Command::new("open").arg(&script).status()?;
    if status.success() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&script);
    Err(io::Error::other(format!("open: {status}")))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn start(dir: &Path, command: &str) -> io::Result<()> {
    let script = write_script(dir, command)?;
    let spawned = std::process::Command::new("x-terminal-emulator")
        .arg("-e")
        .arg(&script)
        .spawn();
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&script);
            Err(e)
        }
    }
}

/// The script the terminal runs: it removes itself, goes to `dir`, runs
/// `command` in the user's shell (interactive, so aliases work) and stays
/// in a shell there.
///
/// One shell runs the command and then `exec`s the next: a second shell
/// started after it found the terminal still held by the finished
/// command's process group and took no input. The `trap` keeps `Ctrl+C`
/// from ending the shell together with the command (zsh).
#[cfg(unix)]
fn script(dir: &Path, command: &str) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    // Single-quoted for `sh`: only `'` needs care.
    let quoted = |s: &[u8]| {
        let mut out = vec![b'\''];
        for &b in s {
            if b == b'\'' {
                out.extend_from_slice(br"'\''");
            } else {
                out.push(b);
            }
        }
        out.push(b'\'');
        out
    };
    let mut out = b"#!/bin/sh\nrm -f -- \"$0\"\ncd -- ".to_vec();
    out.extend(quoted(dir.as_os_str().as_bytes()));
    out.extend_from_slice(
        b" || exit 1\nexport SHELL=\"${SHELL:-/bin/sh}\"\nexec \"$SHELL\" -i -c ",
    );
    let mut run = b"trap : INT\n".to_vec();
    run.extend_from_slice(command.as_bytes());
    run.extend_from_slice(b"\nexec \"$SHELL\" -i");
    out.extend(quoted(&run));
    out.push(b'\n');
    out
}

/// Writes [`script`] to a new executable file in the temporary folder.
#[cfg(unix)]
fn write_script(dir: &Path, command: &str) -> io::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("rust-pane-{}-{n}.command", std::process::id());
        let path = std::env::temp_dir().join(name);
        let opened = std::fs::OpenOptions::new()
            .write(true)
            // Never through a file or link someone else put there.
            .create_new(true)
            .mode(0o700)
            .open(&path);
        match opened {
            Ok(mut file) => {
                file.write_all(&script(dir, command))?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn cmd_gets_the_command_as_typed() {
        let dir = Path::new(r"C:\a b");
        let (params, cwd) = cmd_params(dir, r#"echo "x y" & dir"#);
        assert_eq!(params, r#"/s /k "echo "x y" & dir""#);
        assert_eq!(cwd, Some(dir));
    }

    #[test]
    fn cmd_maps_a_unc_folder() {
        let (params, cwd) = cmd_params(Path::new(r"\\srv\share\a"), "dir");
        assert_eq!(
            params,
            r#"/s /k "pushd "\\srv\share\a" || (pause & exit) & dir""#
        );
        assert_eq!(cwd, None);
    }

    #[test]
    fn missing_folder_runs_nothing() {
        let dir = TempDir::new().unwrap();
        let gone = dir.path().join("gone");
        let err = run(&gone, "echo x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn script_runs_in_the_folder_and_removes_itself() {
        use std::process::{Command, Stdio};
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("한글 it's (1) $x");
        fs::create_dir(&folder).unwrap();
        let file = write_script(&folder, "echo 'a b' > marker").unwrap();
        let status = Command::new("sh")
            .arg(&file)
            .env("SHELL", "/bin/sh")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read_to_string(folder.join("marker")).unwrap(), "a b\n");
        assert!(!file.exists());
    }

    /// Under a real terminal (the `script` program), after an external
    /// command the shell left behind still takes input.
    #[cfg(unix)]
    #[test]
    fn shell_takes_input_after_the_command() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        let dir = TempDir::new().unwrap();
        let shell = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/bash"
        };
        let file = write_script(dir.path(), "sleep 0.2").unwrap();
        let mut terminal = Command::new("script");
        if cfg!(target_os = "macos") {
            terminal.args(["-q", "/dev/null", "sh"]).arg(&file);
        } else {
            let run = format!("sh '{}'", file.display());
            terminal.args(["-qec", &run, "/dev/null"]);
        }
        let mut child = terminal
            .env("SHELL", shell)
            // No startup files of whoever runs the test.
            .env("HOME", dir.path())
            .env("ZDOTDIR", dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Kept open until the end: `script` stops when its input does.
        let mut input = child.stdin.take().unwrap();
        std::thread::sleep(Duration::from_secs(1));
        input.write_all(b"echo ok > after\nexit\n").unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            fs::read_to_string(dir.path().join("after")).unwrap(),
            "ok\n"
        );
    }

    /// `& exit` closes the window the test opens.
    #[cfg(windows)]
    #[test]
    fn cmd_runs_in_the_folder() {
        use std::time::{Duration, Instant};
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("한글 폴더 (1) &x");
        fs::create_dir(&folder).unwrap();
        run(&folder, "echo ok> marker.txt & exit").unwrap();
        let marker = folder.join("marker.txt");
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.exists());
    }
}

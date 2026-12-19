//! `F4`: open files in the apps the settings name (see
//! [`crate::config::ExternalApps`]), else in the OS default app.
//! [`plan`] is pure; [`run`] starts the programs.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::{ExternalApp, ExternalApps};
use crate::platform;

/// One program start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// The OS default app for one file.
    Default(PathBuf),
    /// A configured app, given every file it takes at once.
    Run {
        program: PathBuf,
        args: Vec<OsString>,
        /// Working folder: the first file's folder.
        dir: Option<PathBuf>,
    },
}

/// How to open `files`: files of the same app go in one start, in the
/// order the app first appears; each file without an app is its own OS
/// default start. `is_mac` turns a `.app` program into `open -a`.
pub fn plan(files: &[PathBuf], apps: &ExternalApps, is_mac: bool) -> Vec<Launch> {
    // `None` key: no app (OS default). Index `apps.len()`: the default app.
    let mut groups: Vec<(Option<usize>, Vec<&Path>)> = Vec::new();
    for file in files {
        let key = app_for(file, apps);
        match groups.iter_mut().find(|(k, _)| key.is_some() && *k == key) {
            Some((_, list)) => list.push(file),
            None => groups.push((key, vec![file])),
        }
    }
    groups
        .into_iter()
        .map(|(key, files)| match key {
            None => Launch::Default(files[0].to_path_buf()),
            Some(i) => {
                let app = apps.apps.get(i).or(apps.default.as_ref());
                let app = app.expect("app_for returns valid indexes");
                command(app, &files, is_mac)
            }
        })
        .collect()
}

/// Index of the app for `file` in `apps.apps`, `apps.apps.len()` for the
/// default app, `None` for the OS default.
fn app_for(file: &Path, apps: &ExternalApps) -> Option<usize> {
    let usable = |a: &ExternalApp| !a.program.as_os_str().is_empty();
    let ext = file.extension().and_then(OsStr::to_str);
    let by_ext = ext.and_then(|ext| {
        apps.apps.iter().position(|a| {
            usable(a)
                && a.extensions
                    .iter()
                    .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(ext))
        })
    });
    by_ext.or_else(|| {
        apps.default
            .as_ref()
            .filter(|a| usable(a))
            .map(|_| apps.apps.len())
    })
}

fn command(app: &ExternalApp, files: &[&Path], is_mac: bool) -> Launch {
    let dir = files[0].parent().map(Path::to_path_buf);
    let is_bundle = app.program.extension().is_some_and(|e| e == "app");
    if is_mac && is_bundle {
        let mut args: Vec<OsString> = vec!["-a".into(), app.program.clone().into()];
        args.extend(files.iter().map(|f| f.as_os_str().to_owned()));
        return Launch::Run {
            program: PathBuf::from("open"),
            args,
            dir,
        };
    }
    Launch::Run {
        program: app.program.clone(),
        args: expand(&app.args, files),
        dir,
    }
}

/// `args` with `%P` filled in (see [`ExternalApp`]).
fn expand(args: &[String], files: &[&Path]) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut used = false;
    for arg in args {
        if arg == "%P" {
            out.extend(files.iter().map(|f| f.as_os_str().to_owned()));
            used = true;
        } else if arg.contains("%P") {
            for f in files {
                out.push(fill(arg, f.as_os_str()));
            }
            used = true;
        } else {
            out.push(arg.into());
        }
    }
    if !used {
        out.extend(files.iter().map(|f| f.as_os_str().to_owned()));
    }
    out
}

/// `arg` with each `%P` replaced by `path` (kept as OS string).
fn fill(arg: &str, path: &OsStr) -> OsString {
    let mut out = OsString::new();
    for (i, part) in arg.split("%P").enumerate() {
        if i > 0 {
            out.push(path);
        }
        out.push(part);
    }
    out
}

/// Starts one launch without waiting for the app to quit. May block
/// briefly (macOS `open`), so call it off the UI thread.
pub fn run(launch: &Launch) -> io::Result<()> {
    match launch {
        Launch::Default(path) => platform::open_with_default_app(path),
        Launch::Run { program, args, dir } => {
            let mut cmd = Command::new(program);
            cmd.args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(dir) = dir {
                cmd.current_dir(dir);
            }
            let mut child = cmd.spawn()?;
            // Reap it when it quits (no zombie process on Unix).
            std::thread::spawn(move || child.wait());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exts: &[&str], program: &str, args: &[&str]) -> ExternalApp {
        ExternalApp {
            extensions: exts.iter().map(|s| s.to_string()).collect(),
            program: PathBuf::from(program),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        // Spelled with `/` (no `join`): the same text on Windows.
        names
            .iter()
            .map(|n| PathBuf::from(format!("/d/{n}")))
            .collect()
    }

    fn run_of(program: &str, args: &[&str]) -> Launch {
        Launch::Run {
            program: PathBuf::from(program),
            args: args.iter().map(OsString::from).collect(),
            dir: Some(PathBuf::from("/d")),
        }
    }

    #[test]
    fn no_apps_means_os_default_per_file() {
        let files = paths(&["a.txt", "b.txt"]);
        let plan = plan(&files, &ExternalApps::default(), false);
        assert_eq!(
            plan,
            [
                Launch::Default(files[0].clone()),
                Launch::Default(files[1].clone())
            ]
        );
    }

    #[test]
    fn same_app_files_go_together() {
        let apps = ExternalApps {
            default: Some(app(&[], "/bin/ed", &["%P"])),
            apps: vec![
                app(&["jpg", ".PNG"], "/bin/view", &["-f", "%P"]),
                app(&["txt"], "", &[]),
            ],
        };
        let files = paths(&["1.jpg", "2.txt", "3.png", "4"]);
        assert_eq!(
            plan(&files, &apps, false),
            [
                run_of("/bin/view", &["-f", "/d/1.jpg", "/d/3.png"]),
                // `txt` has no program: the default app takes it.
                run_of("/bin/ed", &["/d/2.txt", "/d/4"]),
            ]
        );
    }

    #[test]
    fn first_matching_entry_wins() {
        let apps = ExternalApps {
            default: None,
            apps: vec![app(&["md"], "/bin/a", &[]), app(&["md"], "/bin/b", &[])],
        };
        let files = paths(&["x.MD", "y.rs"]);
        assert_eq!(
            plan(&files, &apps, false),
            [
                run_of("/bin/a", &["/d/x.MD"]),
                Launch::Default(files[1].clone())
            ]
        );
    }

    #[test]
    fn path_inside_an_argument_repeats_per_file() {
        let files = paths(&["a.txt", "b.txt"]);
        let refs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        let args = ["--file=%P".to_string(), "-n".into(), "%P%P".into()];
        assert_eq!(
            expand(&args, &refs),
            [
                "--file=/d/a.txt",
                "--file=/d/b.txt",
                "-n",
                "/d/a.txt/d/a.txt",
                "/d/b.txt/d/b.txt"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn mac_bundle_uses_open() {
        let apps = ExternalApps {
            default: Some(app(&[], "/Applications/Preview.app", &["-x"])),
            apps: Vec::new(),
        };
        let files = paths(&["a.pdf", "b.pdf"]);
        let expected = run_of(
            "open",
            &["-a", "/Applications/Preview.app", "/d/a.pdf", "/d/b.pdf"],
        );
        assert_eq!(plan(&files, &apps, true), [expected]);
        // Elsewhere `.app` is an ordinary program name.
        assert_eq!(
            plan(&files, &apps, false),
            [run_of(
                "/Applications/Preview.app",
                &["-x", "/d/a.pdf", "/d/b.pdf"]
            )]
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_starts_the_program_in_the_files_folder() {
        use std::time::{Duration, Instant};
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("a b.txt");
        std::fs::write(&file, "x").unwrap();
        let apps = ExternalApps {
            default: Some(app(&[], "/bin/sh", &["-c", "cp \"$0\" copied", "%P"])),
            apps: Vec::new(),
        };
        let plan = plan(std::slice::from_ref(&file), &apps, false);
        run(&plan[0]).unwrap();
        let copied = dir.path().join("copied");
        let start = Instant::now();
        while !copied.exists() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(copied).unwrap(), "x");
    }

    #[test]
    fn missing_program_is_an_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let launch = Launch::Run {
            program: dir.path().join("no-such-program"),
            args: Vec::new(),
            dir: None,
        };
        assert_eq!(run(&launch).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}

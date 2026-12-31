use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIGKILL: i32 = 9;

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Child process placed in its own process group so dropping it terminates the entire subtree.
pub struct ManagedProcess {
    pub name: String,
    child: Child,
    pgid: i32,
    pub log_path: PathBuf,
}

impl ManagedProcess {
    /// Spawn a child process in its own process group with stdout and stderr redirected to `log_path`.
    pub fn spawn<I, S>(
        name: impl Into<String>,
        program: impl AsRef<OsStr>,
        args: I,
        log_path: &Path,
    ) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self::spawn_with_options(name, program, args, log_path, None, &[])
    }

    /// Spawn a child process in its own process group with an optional working directory,
    /// extra environment variables, and stdout/stderr redirected to `log_path`.
    pub fn spawn_with_options<I, S>(
        name: impl Into<String>,
        program: impl AsRef<OsStr>,
        args: I,
        log_path: &Path,
        cwd: Option<&Path>,
        envs: &[(&str, &str)],
    ) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let name = name.into();
        if let Some(parent) = log_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create log directory {}", parent.display()))?;
        }

        let stdout_file = File::create(log_path).with_context(|| {
            format!(
                "failed to create log file {} for {}",
                log_path.display(),
                name
            )
        })?;
        let stderr_file = stdout_file.try_clone().with_context(|| {
            format!(
                "failed to clone log handle {} for {}",
                log_path.display(),
                name
            )
        })?;

        let mut cmd = Command::new(program.as_ref());
        cmd.args(args)
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));

        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let child = cmd.spawn().with_context(|| {
            format!(
                "failed to spawn {} ({})",
                name,
                Path::new(program.as_ref()).display()
            )
        })?;
        let pgid = child.id() as i32;

        Ok(Self {
            name,
            child,
            pgid,
            log_path: log_path.to_path_buf(),
        })
    }

    /// Non-blocking check for whether the child process has exited.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        self.child
            .try_wait()
            .with_context(|| format!("failed to poll status for {}", self.name))
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            return;
        }

        #[cfg(unix)]
        {
            if self.pgid > 0 {
                // SAFETY: `self.pgid` is a valid process group ID created via `process_group(0)`.
                unsafe {
                    kill(-self.pgid, SIGTERM);
                }

                let deadline = Instant::now() + Duration::from_millis(1500);
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = self.child.try_wait() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }

                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }

                // SAFETY: `self.pgid` is still our child's process group and has not yet exited.
                unsafe {
                    kill(-self.pgid, SIGKILL);
                }
                let _ = self.child.wait();
            }
        }

        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Generate a fresh UUID v4, write it to `path` (creating parent dirs), and return it.
pub fn write_uuid_file(path: &Path) -> Result<Uuid> {
    let uuid = Uuid::new_v4();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    fs::write(path, uuid.to_string())
        .with_context(|| format!("failed to write UUID file {}", path.display()))?;
    Ok(uuid)
}

/// Check a log file for Rust panic or fatal runtime error lines.
pub fn assert_no_panics(log_path: &Path) -> Result<()> {
    if !log_path.exists() {
        return Ok(());
    }

    let bytes = fs::read(log_path)
        .with_context(|| format!("failed to read log file {}", log_path.display()))?;
    let text = String::from_utf8_lossy(&bytes);

    let hits: Vec<String> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains("panicked at") || line.contains("fatal runtime error"))
        .map(|(idx, line)| format!("  line {}: {}", idx + 1, line))
        .collect();

    if !hits.is_empty() {
        bail!(
            "found panic/fatal error in {}:\n{}",
            log_path.display(),
            hits.join("\n")
        );
    }

    Ok(())
}

/// Read the last `max_lines` lines of a log file for diagnostics.
pub fn read_log_tail(log_path: &Path, max_lines: usize) -> String {
    let Ok(bytes) = fs::read(log_path) else {
        return format!("<unable to read {}>", log_path.display());
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

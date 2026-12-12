//! Capture diagnostics that precede Sunshine's own log initialization.
use std::{
    collections::VecDeque,
    fs,
    io::{self, PipeWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, SystemTime},
};

const TAIL: usize = 16 * 1024;
const SUMMARY: usize = 230;

struct Capture {
    tail: Arc<Mutex<VecDeque<u8>>>,
    eof: mpsc::Receiver<()>,
}

pub struct StartupLog<'a> {
    path: &'a Path,
    previous: Option<(u64, SystemTime)>,
    capture: Option<Capture>,
}

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

impl<'a> StartupLog<'a> {
    pub fn watch(path: &'a Path) -> Self {
        Self {
            path,
            previous: stamp(path),
            capture: None,
        }
    }

    // A common pipe preserves write order. Never wait for readiness before reading it:
    // a verbose engine can fill the pipe even before it reaches config::parse().
    pub fn pipes(&mut self) -> io::Result<(PipeWriter, PipeWriter)> {
        let (mut input, stdout) = io::pipe()?;
        let stderr = stdout.try_clone()?;
        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL)));
        let buffer = Arc::downgrade(&tail);
        let (done, eof) = mpsc::channel();
        thread::Builder::new()
            .name("stream-output".into())
            .spawn(move || {
                let mut chunk = [0u8; 4096];
                loop {
                    let count = match input.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    let Some(tail) = buffer.upgrade() else {
                        // After readiness keep draining, without retaining session data.
                        let _ = io::copy(&mut input, &mut io::sink());
                        break;
                    };
                    let mut tail = tail.lock().unwrap();
                    let excess = (tail.len() + count).saturating_sub(TAIL);
                    tail.drain(..excess);
                    tail.extend(&chunk[..count]);
                }
                let _ = done.send(());
            })?;
        self.capture = Some(Capture { tail, eof });
        Ok((stdout, stderr))
    }

    pub fn after_exit(&self) -> String {
        if let Some(capture) = &self.capture {
            // The process can be signalled before the reader sees its final write.
            // A descendant that inherited a writer must not hang the host.
            let _ = capture.eof.recv_timeout(Duration::from_millis(500));
            if let Some(error) = diagnostic(capture.tail.lock().unwrap().make_contiguous()) {
                // The host writes the summary to the same log after releasing the
                // profile lock. Preserve the full local diagnostic if it was longer.
                if error.chars().count() > SUMMARY {
                    if let Ok(mut log) = fs::OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open(self.path)
                    {
                        let _ = writeln!(log, "[FlashLink] Engine startup: {error}");
                    }
                }
                return format_note(self.path, Some(error));
            }
        }
        self.note()
    }

    pub fn note(&self) -> String {
        let output = self
            .capture
            .as_ref()
            .and_then(|capture| diagnostic(capture.tail.lock().unwrap().make_contiguous()));
        // Before logging is initialized, the file can still contain a previous failure.
        let fresh = stamp(self.path) != self.previous;
        format_note(
            self.path,
            output.or_else(|| if fresh { read_error(self.path) } else { None }),
        )
    }
}

pub fn log_note(path: &Path) -> String {
    format_note(path, read_error(path))
}

fn format_note(path: &Path, error: Option<String>) -> String {
    let mut details = error.unwrap_or_else(|| "引擎未输出具体错误。".to_owned());
    if let Some((offset, _)) = details.char_indices().nth(SUMMARY) {
        details.truncate(offset);
        details.push('…');
    }
    format!("{details}\r\n日志：{}", path.display())
}

fn read_error(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TAIL as u64).read_to_end(&mut bytes).ok()?;
    diagnostic(&bytes)
}

// The GUI persists the returned error via Profile::record_host_error and displays it.
// Keep a single, bounded diagnostic and never copy the engine's configuration dump.
fn diagnostic(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            let lower = line.to_ascii_lowercase();
            if [
                "authorization",
                "bearer ",
                "password",
                "secret",
                "credential",
                "private key",
                "token",
                "-----",
                "pin=",
                "pin:",
                "pin ",
                "auth=",
            ]
            .iter()
            .any(|key| lower.contains(key))
            {
                return None;
            }
            let priority = if lower.contains("failed to apply config") {
                4
            } else if lower.contains("fatal") {
                3
            } else if lower.contains("error")
                || lower.contains("exception")
                || lower.contains("panic")
            {
                2
            } else if [
                "failed",
                "cannot",
                "denied",
                "invalid",
                "could not",
                "unable to",
                "not found",
                "illegal byte",
                "错误",
                "失败",
                "无法",
                "异常",
                "找不到",
            ]
            .iter()
            .any(|key| lower.contains(key))
            {
                1
            } else {
                return None;
            };
            Some((priority, line))
        })
        .max_by_key(|(priority, _)| *priority)
        .map(|(_, line)| line.chars().filter(|c| !c.is_control()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn reports_config_error_on_immediate_zero_exit_in_unicode_directory() {
        // A second copy of the test binary stands in for an engine that fails before its
        // own log opens. Exercise actual Windows handle inheritance and UTF-16 arguments.
        const CHILD: &str = "FLASHLINK_TEST_EARLY_EXIT";
        if let Some(config) = std::env::var_os(CHILD) {
            assert_eq!(std::env::args_os().next_back(), Some(config.clone()));
            let config = Path::new(&config);
            assert!(config.is_file());
            println!("{}", "x".repeat(TAIL * 8));
            println!("Error: previous probe");
            eprintln!(
                "Failed to apply config: Illegal byte sequence: {} {} 详细信息",
                config.display(),
                "长".repeat(SUMMARY),
            );
            std::process::exit(0);
        }
        let dir = std::env::temp_dir().join(format!("闪连 测试 🦀 {}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config = dir.join("配置 文件.conf");
        fs::write(&config, "").unwrap();
        let path = dir.join("flashlink-sunshine.log");
        fs::write(&path, "Fatal: stale error").unwrap();
        let mut log = StartupLog::watch(&path);
        let (stdout, stderr) = log.pipes().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "reports_config_error_on_immediate_zero_exit_in_unicode_directory",
                "--nocapture",
                "--skip",
            ])
            .arg(&config)
            .current_dir(&dir)
            .env(CHILD, &config)
            .stdout(stdout)
            .stderr(stderr)
            .status()
            .unwrap();
        assert!(status.success());
        let note = log.after_exit();
        assert!(
            note.contains("Failed to apply config: Illegal byte sequence"),
            "{note}"
        );
        assert!(note.contains("配置 文件.conf"), "{note}");
        assert!(!note.contains("stale error"));
        assert!(!note.contains("详细信息"));
        assert!(fs::read_to_string(&path).unwrap().contains("详细信息"));
        assert_eq!(
            log.capture.as_ref().unwrap().tail.lock().unwrap().len(),
            TAIL
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stdout_is_captured_and_sensitive_diagnostics_are_omitted() {
        let mut log = StartupLog::watch(Path::new("absent.log"));
        let (mut stdout, mut stderr) = log.pipes().unwrap();
        writeln!(stdout, "Error: 缺少配置").unwrap();
        writeln!(stderr, "Fatal: Authorization: Basic secret").unwrap();
        writeln!(stderr, "Fatal: token=123456").unwrap();
        drop((stdout, stderr));
        let note = log.after_exit();
        assert!(note.contains("缺少配置"));
        assert!(!note.contains("secret"));
        assert!(!note.contains("123456"));
    }

    #[test]
    fn machine_log_ignores_a_previous_startup() {
        let path = std::env::temp_dir().join(format!("machine-log-{}.log", std::process::id()));
        fs::write(&path, "Fatal: old failure").unwrap();
        let log = StartupLog::watch(&path);
        assert!(!log.note().contains("old failure"));
        fs::write(&path, "Error: new stream failure").unwrap();
        assert!(log.note().contains("new stream failure"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn output_after_readiness_is_still_drained() {
        let mut log = StartupLog::watch(Path::new("absent.log"));
        let (mut stdout, mut stderr) = log.pipes().unwrap();
        drop(log);
        stdout.write_all(&[b'x'; TAIL * 8]).unwrap();
        stderr.write_all(&[b'y'; TAIL * 8]).unwrap();
    }
}

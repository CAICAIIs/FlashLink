//! POSIX child-process lifecycle guard (replaces Windows Job Objects on macOS).
#[cfg(unix)]
use flashlink_host_core::wan::BridgeSpawner;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::process::{Child, Command};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
pub struct ProcessGuard {
    pgid: libc::pid_t,
}

#[cfg(unix)]
impl ProcessGuard {
    /// Spawn `command` in its own POSIX process group so dropping the guard terminates both
    /// the child and any helper processes it spawned.
    pub fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        let child = command.process_group(0).spawn()?;
        let pgid = child.id() as libc::pid_t;
        Ok((child, Self { pgid }))
    }

    /// Give the entire group time to exit, even if the original child has already quit.
    pub fn terminate_child(mut self, child: &mut Child, grace: Duration) {
        self.signal(libc::SIGTERM);
        let deadline = Instant::now() + grace;
        loop {
            let _ = child.try_wait();
            if !self.group_exists() {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.signal(libc::SIGKILL);
                break;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(25)));
        }
        let _ = child.wait();
        self.pgid = 0; // Do not signal a recycled process group in Drop.
    }

    fn group_exists(&self) -> bool {
        // SAFETY: the group ID comes from the isolated child; signal 0 only probes it.
        let result = unsafe { libc::kill(-self.pgid, 0) };
        result == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    fn signal(&self, signal: libc::c_int) {
        if self.pgid > 0 {
            // SAFETY: negating the child's positive PGID targets only its own group.
            unsafe { libc::kill(-self.pgid, signal) };
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        self.signal(libc::SIGTERM);
    }
}

#[cfg(unix)]
pub struct MacBridgeSpawner;

#[cfg(unix)]
impl BridgeSpawner for MacBridgeSpawner {
    fn spawn(&self, command: &mut Command) -> io::Result<(Child, Box<dyn Send>)> {
        let (child, guard) = ProcessGuard::spawn(command)?;
        Ok((child, Box::new(guard)))
    }
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;

    #[test]
    fn spawns_and_terminates_isolated_process_group() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let (mut child, guard) = ProcessGuard::spawn(&mut cmd).unwrap();
        let pgid = guard.pgid;
        assert_eq!(pgid, child.id() as libc::pid_t);
        guard.terminate_child(&mut child, Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn terminates_helper_even_after_group_leader_exits() {
        use std::io::Read;
        use std::process::Stdio;
        use std::sync::mpsc;

        let mut cmd = Command::new("/bin/sh");
        // The helper inherits SIGTERM ignored and holds the stdout pipe open.
        cmd.args(["-c", "trap '' TERM; /bin/sleep 30 &"])
            .stdout(Stdio::piped());
        let (mut child, guard) = ProcessGuard::spawn(&mut cmd).unwrap();
        let mut stdout = child.stdout.take().unwrap();
        assert!(child.wait().unwrap().success());
        guard.terminate_child(&mut child, Duration::from_millis(100));

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(stdout.read(&mut [0u8]));
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            0,
            "a helper still holds the pipe open"
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! One reusable, live-only TLS socket per paired QUIC room.
use super::*;
use std::net::Shutdown;

const IDLE: Duration = Duration::from_secs(6);
const LINE_LIMIT: usize = 512;

fn allowed(line: &[u8]) -> bool {
    line.len() <= LINE_LIMIT
        && (line == b"FLASHLINK_STREAM/3\n"
            || (line.starts_with(b"FLASHLINK_STREAM/3 ")
                && Report::parse(line).is_some_and(|report| report.phase == Phase::Live)))
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Active(TcpStream),
    Closed,
}

#[derive(Default)]
pub(super) struct LiveChannel(Mutex<State>);

impl LiveChannel {
    // The handshake pinned this room's owner. A complete line can arrive
    // after the pairing was revoked or the listener was replaced.
    fn authorize(
        &self,
        session: &SessionControls,
        client: &CertificateDer<'static>,
    ) -> io::Result<std::sync::MutexGuard<'_, State>> {
        if !session.paired_clients().enabled()?.contains(client) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let state = self.0.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        if matches!(*state, State::Closed) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(state)
    }

    // One-shot commands share the room with a live socket. Release the
    // guard at admission, before invoking any potentially blocking handler.
    pub(super) fn admit_once(
        &self,
        session: &SessionControls,
        client: &CertificateDer<'static>,
    ) -> io::Result<()> {
        self.authorize(session, client).map(drop)
    }

    pub(super) fn close(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let State::Active(socket) = &*state {
            let _ = socket.shutdown(Shutdown::Both);
        }
        *state = State::Closed;
    }

    pub(super) fn serve(
        &self,
        stream: StreamOwned<ServerConnection, DeadlineSocket>,
        session: &SessionControls,
    ) -> io::Result<()> {
        {
            let mut state = self.0.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            if !matches!(*state, State::Idle) {
                return Ok(());
            }
            *state = State::Active(stream.sock.0.try_clone()?);
        }
        let result = self.read_reports(stream, session);
        let mut state = self.0.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
        if matches!(*state, State::Active(_)) {
            *state = State::Idle;
        }
        result
    }

    fn read_reports(
        &self,
        stream: StreamOwned<ServerConnection, DeadlineSocket>,
        session: &SessionControls,
    ) -> io::Result<()> {
        let client = stream
            .conn
            .peer_certificates()
            .and_then(|certs| certs.first())
            .cloned()
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let owner = Sha256::digest(client.as_ref()).into();
        let mut reader = BufReader::with_capacity(LINE_LIMIT, stream);
        let mut line = Vec::new();
        loop {
            line.clear();
            (&mut reader)
                .take(LINE_LIMIT as u64)
                .read_until(b'\n', &mut line)?;
            let received_at = Instant::now();
            if !allowed(&line) {
                return Ok(());
            }
            let stream = reader.get_mut();
            let reply = {
                // Synchronize with listener destruction. Never hold this
                // guard during a network read, write or roster file access.
                let state = self.authorize(session, &client)?;
                if !matches!(*state, State::Active(_)) {
                    return Ok(());
                }
                stream.sock.remaining()?;
                report_response(&line, Some(owner), received_at, session, || false)
            };
            stream.write_all(&reply)?;
            stream.flush()?;
            // Partial lines and slow reads never extend this deadline.
            stream.sock.1 = received_at + IDLE;
        }
    }
}

#[test]
fn accepts_only_complete_v3_live_reports() {
    assert!(allowed(b"FLASHLINK_STREAM/3\n"));
    assert!(allowed(
        b"FLASHLINK_STREAM/3 42 1 live controller sync 40 0\n"
    ));
    for command in [
        "FLASHLINK_STREAM/3",
        "FLASHLINK_STREAM/1\n",
        "FLASHLINK_STREAM/2 42 1 live controller sync 40 0\n",
        "FLASHLINK_STREAM/3 42 1 live controller sync 101 0\n",
        "FLASHLINK_AUDIO_CAPS/2\n",
        "FLASHLINK_PAIR/1 281202ee7c001f0281202ee7c001f02a 0123 Smartphone\n",
    ] {
        assert!(!allowed(command.as_bytes()));
    }
    for phase in ["prepare", "end", "handoff", "cancel"] {
        assert!(!allowed(
            format!("FLASHLINK_STREAM/3 42 1 {phase} controller sync 40 0\n").as_bytes()
        ));
    }
    let padded = format!(
        "FLASHLINK_STREAM/3 {}42 1 live controller sync 40 0\n",
        "0".repeat(LINE_LIMIT)
    );
    assert!(!allowed(padded.as_bytes()));
}

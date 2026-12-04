use super::{Mixer, PlaybackPolicy};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

// The engine's profile lock serializes reads and replacements of this file.
pub(super) struct PendingUnmutes<E> {
    path: PathBuf,
    saved: Vec<E>,
}

impl<E: Clone + Eq + Serialize + DeserializeOwned> PendingUnmutes<E> {
    pub(super) fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("flashlink-pending-unmutes.json"),
            saved: Vec::new(),
        }
    }

    pub(super) fn restore<M: Mixer<Endpoint = E>>(
        &mut self,
        policy: &mut PlaybackPolicy<M>,
        valid: impl Fn(&E) -> bool,
    ) -> io::Result<()> {
        let data = match fs::read(&self.path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let saved: Vec<E> = serde_json::from_slice(&data)?;
        if !saved.iter().all(valid) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid saved playback endpoint ID",
            ));
        }
        let now = Instant::now();
        policy
            .silenced
            .extend(saved.iter().cloned().map(|id| (id, Some(now))));
        self.saved = saved;
        Ok(())
    }

    pub(super) fn save(
        &mut self,
        silenced: &[(E, Option<Instant>)],
        except: &[E],
    ) -> io::Result<()> {
        let pending = silenced
            .iter()
            .map(|(id, _)| id)
            .filter(|id| !except.contains(id));
        if self.saved.iter().eq(pending.clone()) {
            return Ok(());
        }
        let pending: Vec<E> = pending.cloned().collect();
        if pending.is_empty() {
            match fs::remove_file(&self.path) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        } else {
            let temporary = self.path.with_extension("tmp");
            fs::write(&temporary, serde_json::to_vec(&pending)?)?;
            fs::rename(temporary, &self.path)?;
        }
        self.saved = pending;
        Ok(())
    }
}

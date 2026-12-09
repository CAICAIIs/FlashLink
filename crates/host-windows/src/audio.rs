use crate::{lan::Nearby, service::Event};
use flashlink_host_core::audio_policy::{Mixer, PlaybackPolicy};
use flashlink_host_core::audio_wire::PlaybackTarget;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{
    ffi::c_void,
    io, ptr, slice,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};

extern "C" {
    fn flashlink_audio_default(id: *mut *mut u16, length: *mut usize) -> i32;
    fn flashlink_audio_active(
        context: *mut c_void,
        visit: unsafe extern "C" fn(*mut c_void, *const u16, usize),
    ) -> i32;
    fn flashlink_audio_get_mute(id: *const u16, muted: *mut i32) -> i32;
    fn flashlink_audio_set(id: *const u16, percent: i32, muted: i32) -> i32;
    fn flashlink_media_active(engine_pid: u32, audio_port: u16) -> i32;
    fn flashlink_media_idle(engine_pid: u32, audio_port: u16) -> i32;
}

fn checked(hr: i32) -> io::Result<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Core Audio HRESULT 0x{:08X}",
            hr as u32
        )))
    }
}

struct CoreAudio;
impl Mixer for CoreAudio {
    type Endpoint = Vec<u16>;
    fn active_endpoints(&self) -> io::Result<Vec<Self::Endpoint>> {
        unsafe extern "C" fn collect(context: *mut c_void, id: *const u16, len: usize) {
            // Called synchronously. The ID includes its terminating NUL.
            unsafe {
                let endpoints = &mut *context.cast::<Vec<Vec<u16>>>();
                endpoints.push(slice::from_raw_parts(id, len).to_vec());
            }
        }
        let mut endpoints = Vec::new();
        checked(unsafe {
            flashlink_audio_active(ptr::from_mut(&mut endpoints).cast(), collect)
        })?;
        Ok(endpoints)
    }

    fn default_endpoint(&self) -> io::Result<Self::Endpoint> {
        let mut id = ptr::null_mut();
        let mut len = 0;
        unsafe {
            checked(flashlink_audio_default(&mut id, &mut len))?;
            let owned = slice::from_raw_parts(id, len).to_vec();
            windows_sys::Win32::System::Com::CoTaskMemFree(id.cast::<c_void>());
            Ok(owned)
        }
    }

    fn muted(&self, endpoint: &Self::Endpoint) -> io::Result<bool> {
        let mut muted = 0;
        checked(unsafe { flashlink_audio_get_mute(endpoint.as_ptr(), &mut muted) })?;
        Ok(muted != 0)
    }

    fn set(
        &mut self,
        endpoint: &Self::Endpoint,
        volume: Option<u8>,
        muted: bool,
    ) -> io::Result<()> {
        checked(unsafe {
            flashlink_audio_set(
                endpoint.as_ptr(),
                volume.map_or(-1, i32::from),
                i32::from(muted),
            )
        })
    }
}

pub struct Playback<'a> {
    nearby: &'a Nearby,
    api: &'a crate::management::Api,
    engine_pid: u32,
    audio_port: u16,
    ui: &'a Sender<Event>,
    policy: PlaybackPolicy<CoreAudio>,
    capture_event: OwnedHandle,
    error_reported: bool,
}

// Sunshine samples this manual-reset event when choosing its WASAPI source.
pub(crate) fn capture_event(engine_pid: u32) -> io::Result<OwnedHandle> {
    let name: Vec<u16> = format!("Local\\FlashLinkController-{engine_pid}\0")
        .encode_utf16()
        .collect();
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, name.as_ptr()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

impl<'a> Playback<'a> {
    pub fn new(
        nearby: &'a Nearby,
        api: &'a crate::management::Api,
        ui: &'a Sender<Event>,
        engine_pid: u32,
        base: u16,
        profile_dir: &std::path::Path,
        capture_event: OwnedHandle,
    ) -> Self {
        let mut policy = PlaybackPolicy::new(CoreAudio);
        // Core Audio takes a NUL-terminated wide string, including for recovered IDs.
        if let Err(e) = policy.load_owned(profile_dir, |id| {
            matches!(id.split_last(), Some((&0, name)) if !name.is_empty() && !name.contains(&0))
        }) {
            let _ = ui.send(Event::Status(format!("无法读取待恢复的播放设备：{e}")));
        }
        Self {
            nearby,
            api,
            engine_pid,
            audio_port: base + 11,
            ui,
            policy,
            capture_event,
            error_reported: false,
        }
    }

    fn update(&mut self, stopping: bool) {
        let now = Instant::now();
        let pid = self.engine_pid;
        let port = self.audio_port;
        let snapshot = std::cell::OnceCell::new();
        let media_active =
            || *snapshot.get_or_init(|| unsafe { flashlink_media_active(pid, port) != 0 });
        let result = self.nearby.apply_audio(
            now,
            stopping,
            media_active,
            || {
                self.api.media_sessions().ok().map(|sessions| {
                    sessions
                        .into_iter()
                        .map(|s| (s.owner, s.started_by))
                        .collect()
                })
            },
            |target| {
                let route = match target {
                    PlaybackTarget::Prepare => self.policy.confirm_silence(),
                    PlaybackTarget::Session(session) => {
                        self.policy
                            .update_with_media(session, now, stopping, media_active)
                    }
                };
                let event = self.capture_event.as_raw_handle();
                let signaled = unsafe {
                    if self.policy.controller_capture {
                        SetEvent(event)
                    } else {
                        ResetEvent(event)
                    }
                };
                if signaled == 0 {
                    return Err(io::Error::last_os_error());
                }
                route
            },
        );
        let result = self.policy.save_owned(&[]).and(result);
        if let Err(e) = &result {
            if !self.error_reported {
                let _ = self.ui.send(Event::Status(format!(
                    "无法设置电脑播放设备的音量或静音状态：{e}"
                )));
            }
        }
        // A skipped retry has no new error, but the previous failure is still pending.
        self.error_reported = result.is_err() || self.policy.has_pending_retry();
    }

    pub fn poll(&mut self) {
        self.update(false);
    }

    pub fn poll_interval(&self) -> Duration {
        // Recheck all active render devices on each supervisor tick while
        // silent, including new devices or an external unmute.
        Duration::from_millis(if self.policy.controller_capture {
            150
        } else {
            650
        })
    }

    pub fn media_idle(&self) -> bool {
        unsafe { flashlink_media_idle(self.engine_pid, self.audio_port) != 0 }
    }
}

impl Drop for Playback<'_> {
    fn drop(&mut self) {
        self.update(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_capture_starts_disabled_until_a_controller_route_is_selected() {
        use windows_sys::Win32::{
            Foundation::WAIT_TIMEOUT, System::Threading::WaitForSingleObject,
        };
        let pid = std::process::id();
        let event = capture_event(pid).unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(event.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
    }

    #[test]
    fn media_socket_must_belong_to_the_current_engine() {
        let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let pid = std::process::id();
        unsafe {
            assert_ne!(flashlink_media_active(pid, port), 0);
            assert_eq!(flashlink_media_active(0, port), 0);
            drop(socket);
            assert_eq!(flashlink_media_active(pid, port), 0);
        }
    }
}

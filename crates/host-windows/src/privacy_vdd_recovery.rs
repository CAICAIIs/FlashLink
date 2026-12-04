//! Session identity for recovering the managed display from the system service.
use super::wide;
use crate::{privacy::session_details, privacy_vdd_protocol::LeaseOwner};
use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::{
        ERROR_CTX_WINSTATION_NOT_FOUND, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE,
    },
    System::{Pipes::GetNamedPipeClientSessionId, Registry::*, RemoteDesktop::*},
};

// A service restart in the same boot must honor an outstanding lease. Windows
// drops volatile keys on reboot, before a new console user can sign in.
const KEY: &str = r"SOFTWARE\MikeTheTech\VirtualDisplayDriver\FlashLinkPrivacyLease";

fn registry_result(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

pub(super) fn save(owner: LeaseOwner) -> io::Result<()> {
    let mut data = [0u8; 12];
    data[..4].copy_from_slice(&owner.session.to_le_bytes());
    data[4..].copy_from_slice(&owner.logon.to_le_bytes());
    let mut key = ptr::null_mut();
    unsafe {
        registry_result(RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        ))?;
        let code = RegSetValueExW(
            key,
            ptr::null(),
            0,
            REG_BINARY,
            data.as_ptr(),
            data.len() as u32,
        );
        RegCloseKey(key);
        registry_result(code)
    }
}

pub(super) fn read() -> io::Result<Option<LeaseOwner>> {
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(KEY).as_ptr(),
            ptr::null(),
            RRF_RT_REG_BINARY,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    registry_result(code)?;
    if size != data.len() as u32 {
        return Err(io::Error::other("无效的防窥恢复记录"));
    }
    Ok(Some(LeaseOwner {
        session: u32::from_le_bytes(data[..4].try_into().unwrap()),
        logon: i64::from_le_bytes(data[4..].try_into().unwrap()),
    }))
}

pub(super) fn clear() -> io::Result<()> {
    let code = unsafe { RegDeleteKeyW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr()) };
    if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        Ok(())
    } else {
        registry_result(code)
    }
}

pub(super) fn pipe_session(raw: HANDLE) -> io::Result<u32> {
    let mut id = 0;
    if unsafe { GetNamedPipeClientSessionId(raw, &mut id) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if id == 0 || id == u32::MAX {
        return Err(io::Error::other("无效的桌面会话"));
    }
    Ok(id)
}

pub(super) fn owner(raw: HANDLE) -> io::Result<LeaseOwner> {
    let session = pipe_session(raw)?;
    let details = session_details(session)?;
    if details.LogonTime <= 0
        || details.SessionState != WTSActive
        || details.SessionFlags as u32 != WTS_SESSIONSTATE_UNLOCK
    {
        return Err(io::Error::other("请在已解锁的桌面开启防窥"));
    }
    Ok(LeaseOwner {
        session,
        logon: details.LogonTime,
    })
}

pub(super) fn hidden(owner: LeaseOwner) -> Option<bool> {
    match session_details(owner.session) {
        Ok(d)
            if (d.LogonTime > 0 && d.LogonTime != owner.logon)
                || d.SessionState == WTSDisconnected
                || d.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK =>
        {
            Some(true)
        }
        Ok(d)
            if d.LogonTime == owner.logon
                && d.SessionState == WTSActive
                && d.SessionFlags as u32 == WTS_SESSIONSTATE_UNLOCK =>
        {
            Some(false)
        }
        Err(e) if e.raw_os_error() == Some(ERROR_CTX_WINSTATION_NOT_FOUND as i32) => Some(true),
        _ => None,
    }
}

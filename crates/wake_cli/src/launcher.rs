//! Windows does not propagate termination of the npm launcher to its child.
//! A launcher sets `WAKE_LAUNCHER_PID` for its immediate child only. Wake must
//! fail before dispatch if that process has already exited, and release inherited
//! pipes and listening sockets on abrupt launcher death. Direct invocations have
//! no launcher dependency.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

fn creation_time(process: HANDLE) -> io::Result<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the process handle is live and each output points to a distinct FILETIME.
    if unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

pub fn watch_parent() -> io::Result<()> {
    let Some(value) = std::env::var_os("WAKE_LAUNCHER_PID") else {
        return Ok(());
    };
    // SAFETY: Windows only, at startup before any worker or subprocess is created.
    unsafe { std::env::remove_var("WAKE_LAUNCHER_PID") };
    let pid = value
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&id| id != 0 && id != std::process::id())
        .ok_or_else(|| io::Error::other("invalid WAKE_LAUNCHER_PID"))?;
    // SAFETY: request a non-inheritable handle with only query and wait rights.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned an owned, non-null handle.
    let parent = unsafe { OwnedHandle::from_raw_handle(handle) };
    // The launcher may have died during startup and its PID may already belong to a new process.
    // SAFETY: GetCurrentProcess returns a pseudo-handle valid for the lifetime of this process.
    if creation_time(handle)? > creation_time(unsafe { GetCurrentProcess() })? {
        return Err(io::Error::other("launcher PID was reused"));
    }
    // SAFETY: parent owns the process handle throughout both waits.
    match unsafe { WaitForSingleObject(handle, 0) } {
        WAIT_TIMEOUT => {}
        WAIT_OBJECT_0 => return Err(io::Error::other("launcher already exited")),
        _ => return Err(io::Error::last_os_error()),
    }
    std::thread::Builder::new()
        .name("wake-launcher".into())
        .spawn(move || {
            // SAFETY: the thread holds the handle until termination. A failed
            // wait must also stop the CLI to avoid leaving a detached server.
            unsafe { WaitForSingleObject(parent.as_raw_handle(), INFINITE) };
            std::process::exit(1);
        })?;
    Ok(())
}

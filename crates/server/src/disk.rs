//! Freier Platz auf dem Laufwerk des Servers.

use std::path::Path;

use protocol::net::Error;

pub struct Space {
    pub total: u64,
    /// Was der Server selbst noch belegen darf. Einen Rest behält Linux für root.
    pub free: u64,
}

#[cfg(unix)]
pub fn space(path: &Path) -> Result<Space, Error> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut info: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut info) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let block = info.f_frsize as u64;
    Ok(Space {
        total: info.f_blocks as u64 * block,
        free: info.f_bavail as u64 * block,
    })
}

/// Nur für Tests, ausgeliefert wird der Server für Linux.
#[cfg(windows)]
pub fn space(path: &Path) -> Result<Space, Error> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;

    let (mut total, mut free) = (0, 0);
    let path = HSTRING::from(path);
    unsafe { GetDiskFreeSpaceExW(&path, Some(&mut free), Some(&mut total), None)? };
    Ok(Space { total, free })
}

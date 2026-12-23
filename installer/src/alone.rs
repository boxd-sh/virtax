//! Windows has no modes: a file or directory of the state is given an access
//! list that grants the person running the installer alone everything,
//! protected from what the directory above it would give, and, for a
//! directory, given on to what it holds.

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW,
    SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, NO_INHERITANCE,
    PROTECTED_DACL_SECURITY_INFORMATION, SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Whether what the access list is made for is a directory, whose entry is
/// given on to what it holds, or a file.
#[derive(Clone, Copy)]
pub enum Kind {
    Directory,
    File,
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// The person running this process, as their token says: a TOKEN_USER and
/// the buffer its SID points into.
pub struct User {
    buffer: Vec<u8>,
}

impl User {
    pub fn running() -> io::Result<Self> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the process's own pseudo-handle, asked for its token to read; the token lives until closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut length = 0u32;
        // SAFETY: a first call with no buffer, which says how long the answer is.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut length) };
        let mut buffer = vec![0u8; length as usize];
        // SAFETY: the buffer is as long as the first call said, and lives through the call.
        let read = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                length,
                &raw mut length,
            )
        };
        let error = io::Error::last_os_error();
        // SAFETY: the token is ours, opened above.
        unsafe { CloseHandle(token) };
        match read {
            0 => Err(error),
            _ => Ok(Self { buffer }),
        }
    }

    pub fn sid(&self) -> *mut core::ffi::c_void {
        // SAFETY: the buffer holds a TOKEN_USER, as GetTokenInformation wrote it; its SID points into the buffer.
        unsafe { (*self.buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// `path`'s access list replaced by one that grants the running person alone
/// everything.
pub fn own_alone(path: &Path, kind: Kind) -> io::Result<()> {
    let user = User::running()?;
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL,
        grfAccessMode: SET_ACCESS,
        grfInheritance: match kind {
            Kind::Directory => SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Kind::File => NO_INHERITANCE,
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user.sid().cast(),
        },
    };
    let mut acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: one entry, and a new list made from it alone; the list is freed below.
    let made = unsafe { SetEntriesInAclW(1, &raw const access, std::ptr::null(), &raw mut acl) };
    if made != 0 {
        return Err(io::Error::from_raw_os_error(made as i32));
    }
    let mut name = wide(path);
    // SAFETY: the path is a NUL-ended wide string, and the list is the one made above.
    let set = unsafe {
        SetNamedSecurityInfoW(
            name.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            acl,
            std::ptr::null(),
        )
    };
    // SAFETY: the list was allocated by SetEntriesInAclW, which LocalFree frees.
    unsafe { LocalFree(acl.cast()) };
    match set {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// `from` put in place at `to`, replacing a file there, and on disk before
/// this returns: Windows' way of a rename whose directory entry is synced.
/// An empty directory at `to` is taken away first, as a rename on Unix
/// replaces one.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if to.is_dir() && from.is_dir() {
        match std::fs::remove_dir(to) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are NUL-ended wide strings that live through the call.
    let moved = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    match moved {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// What reads `path`, as its access list says in SDDL, beside the running
/// person's SID: what a test compares.
#[cfg(test)]
pub fn access_list(path: &Path) -> io::Result<(String, String)> {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        GetNamedSecurityInfoW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;

    fn taken(text: *mut u16) -> String {
        // SAFETY: a NUL-ended wide string the system allocated, read up to its end, then freed with LocalFree.
        let read = unsafe {
            let length = (0..).take_while(|at| *text.add(*at) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
        };
        // SAFETY: the system allocated it with LocalAlloc.
        unsafe { LocalFree(text.cast()) };
        read
    }

    let user = User::running()?;
    let mut sid: *mut u16 = std::ptr::null_mut();
    // SAFETY: the SID is the token's, alive in `user`; the string is freed by `taken`.
    if unsafe { ConvertSidToStringSidW(user.sid(), &raw mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = taken(sid);
    let name = wide(path);
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the path is a NUL-ended wide string; the descriptor is allocated by the call and freed below.
    let got = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if got != 0 {
        return Err(io::Error::from_raw_os_error(got as i32));
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the descriptor is the one read above; the string is freed by `taken`.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &raw mut text,
            std::ptr::null_mut(),
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: allocated by GetNamedSecurityInfoW.
    unsafe { LocalFree(descriptor) };
    match converted {
        0 => Err(error),
        _ => Ok((taken(text), sid)),
    }
}

/// A SID as SDDL writes it, an alias such as LA or SY included, in its full
/// S-1-… form.
#[cfg(test)]
pub fn full_sid(written: &str) -> io::Result<String> {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSidToSidW,
    };
    let name: Vec<u16> = written.encode_utf16().chain([0]).collect();
    let mut sid: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: a NUL-ended wide string; the SID is allocated by the call and freed below.
    if unsafe { ConvertStringSidToSidW(name.as_ptr(), &raw mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the SID made above; the string is allocated by the call and freed below.
    let converted = unsafe { ConvertSidToStringSidW(sid, &raw mut text) };
    let error = io::Error::last_os_error();
    // SAFETY: allocated by ConvertStringSidToSidW.
    unsafe { LocalFree(sid) };
    if converted == 0 {
        return Err(error);
    }
    // SAFETY: a NUL-ended wide string the system allocated, read up to its end, then freed.
    let full = unsafe {
        let length = (0..).take_while(|at| *text.add(*at) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    };
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe { LocalFree(text.cast()) };
    Ok(full)
}

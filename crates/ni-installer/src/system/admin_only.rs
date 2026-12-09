//! The install folder of a product with unattended updates, whose `uninstall.exe` the update task
//! runs as SYSTEM ([`crate::update_task`]): made admin-only ([`secure_install_dir`]) and checked,
//! with every folder above it, against [`crate::admin_only`]'s rule ([`check_admin_only`], which
//! reads each one with [`read_security`]). The rule itself is platform-free.

use std::path::Path;

use anyhow::bail;
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
    ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
};

use super::permissions::{Acl, Entry, Inherit, OpenDir, Sid, INHERITED};
use super::wide;
use crate::admin_only::{Ace, Kind, Security};
use crate::layout::UNINSTALLER;

/// Make the install folder `dir` admin-only, owned by the Administrators: full control for
/// SYSTEM, the Administrators and TrustedInstaller, read and run for Users, nothing passed down
/// from the folder above (`C:\` passes Modify on to Authenticated Users). Through a handle that
/// refuses a junction or link, and that no one else may hold with delete access; Windows passes
/// the list on to what is inside.
pub fn secure_install_dir(dir: &Path) -> anyhow::Result<()> {
    let (system, admins) = (Sid::system()?, Sid::administrators()?);
    let (installer, users) = (Sid::trusted_installer()?, Sid::users()?);
    let acl = Acl::new(&[
        Entry {
            sid: &system,
            rights: FILE_ALL_ACCESS,
            flags: INHERITED,
        },
        Entry {
            sid: &admins,
            rights: FILE_ALL_ACCESS,
            flags: INHERITED,
        },
        Entry {
            sid: &installer,
            rights: FILE_ALL_ACCESS,
            flags: INHERITED,
        },
        Entry {
            sid: &users,
            rights: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
            flags: INHERITED,
        },
    ])?;
    OpenDir::open(dir)?.set(Some(&admins), &acl, Inherit::Protected)
}

/// `dir`'s uninstaller, `dir` and every folder above it meet [`crate::admin_only`]'s rule.
pub fn check_admin_only(dir: &Path) -> anyhow::Result<()> {
    crate::admin_only::check(dir, &dir.join(UNINSTALLER), read_security)
}

/// A handle closed on drop.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by `read_security`, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `path`'s owner and permissions. A junction or link is refused, never followed: a link on the
/// path would make the folders checked other than the ones the task's command goes through.
pub fn read_security(path: &Path) -> anyhow::Result<Security> {
    let shown = path.display().to_string();
    let name = wide(&shown);
    // SAFETY: a NUL-terminated path; no security attributes or template. OPEN_REPARSE_POINT opens
    // a link itself; BACKUP_SEMANTICS opens a folder. Only the permissions and attributes are
    // read. Closed by `Handle`.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        bail!("opening {shown}: {}", std::io::Error::last_os_error());
    }
    let handle = Handle(handle);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and an out-struct of the right type.
    if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
        bail!("reading {shown}: {}", std::io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!("{shown} is a junction or link");
    }
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: an open handle with READ_CONTROL; the descriptor the API allocates owns `owner`
    // and `dacl`, and is freed below once they are read.
    let status = unsafe {
        GetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "reading the permissions of {shown}: {}",
            std::io::Error::from_raw_os_error(status as i32)
        );
    }
    // SAFETY: the owner SID and the list inside the live descriptor.
    let read = unsafe {
        Sid::copy(owner).string_form().and_then(|owner| {
            let dacl = if dacl.is_null() {
                None
            } else {
                Some(read_aces(dacl)?)
            };
            Ok(Security { owner, dacl })
        })
    };
    // SAFETY: allocated by GetSecurityInfo, freed once.
    unsafe { LocalFree(descriptor) };
    read
}

/// The entries of `acl`.
///
/// # Safety
/// `acl` points at a valid access-control list.
unsafe fn read_aces(acl: *const ACL) -> anyhow::Result<Vec<Ace>> {
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: a valid list (the caller's promise) and an out-struct of the size passed.
    let ok = unsafe {
        GetAclInformation(
            acl,
            (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        bail!("GetAclInformation: {}", std::io::Error::last_os_error());
    }
    let mut aces = Vec::with_capacity(size.AceCount as usize);
    for index in 0..size.AceCount {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: an index below the list's count; the entry stays inside the list.
        if unsafe { GetAce(acl, index, &mut ace) } == 0 {
            bail!("GetAce: {}", std::io::Error::last_os_error());
        }
        // SAFETY: every entry starts with its header, DWORD-aligned.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        let kind = Kind::of(header.AceType);
        // Allowed and denied entries share one layout: the header, the mask, then the SID. The
        // mask sits at the same place in every kind.
        // SAFETY: as above; the entry is at least a header and a mask long.
        let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
        let sid = match header.AceType {
            0 | 1 => {
                let start: PSID = (&allowed.SidStart as *const u32).cast_mut().cast();
                // SAFETY: a plain allowed or denied entry ends with a valid SID.
                unsafe { Sid::copy(start) }.string_form()?
            }
            _ => String::new(),
        };
        aces.push(Ace {
            kind,
            inherit_only: u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0,
            sid,
            mask: allowed.Mask,
        });
    }
    Ok(aces)
}

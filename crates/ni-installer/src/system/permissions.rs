//! Folder permissions Setup sets: the product's data folder ([`secure_data_dir`]), the
//! uninstaller's and the prerequisites' scratch folders ([`secure_admin_only`]), and the folders
//! every user may write to ([`grant_users_modify`]). Every change goes through a handle opened
//! without following a junction or symbolic link, never through a path, so a link planted where
//! a folder should be is refused rather than followed somewhere else.
//!
//! Applying a folder's permissions passes them on to what is inside it; Windows stops at a
//! junction inside the folder (pinned by a test below), so a junction planted there by the
//! app's account cannot redirect the permissions onto another folder.

use std::path::Path;

use anyhow::{bail, Context};
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_INSUFFICIENT_BUFFER, ERROR_NONE_MAPPED, ERROR_SHARING_VIOLATION,
    ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSidToSidW, GetSecurityInfo, SetEntriesInAclW,
    SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
    TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAceEx, CreateWellKnownSid, GetLengthSid, InitializeAcl, LookupAccountNameW,
    WinBuiltinAdministratorsSid, WinBuiltinUsersSid, WinLocalSystemSid, ACCESS_ALLOWED_ACE,
    ACE_FLAGS, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
    INHERIT_ONLY_ACE, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE,
    SID_NAME_USE, UNPROTECTED_DACL_SECURITY_INFORMATION, WELL_KNOWN_SID_TYPE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
    WRITE_OWNER,
};

use super::{from_wide_ptr, wide};

fn win32(code: u32) -> std::io::Error {
    std::io::Error::from_raw_os_error(code as i32)
}

/// The app's account on the data folder itself: list it and make files and folders in it,
/// but not delete or rename it.
const USER_ON_FOLDER: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE;
/// The app's account on everything inside: Modify (read, write, run, delete).
const USER_INSIDE: u32 = USER_ON_FOLDER | DELETE;
/// Passed on to every file and folder inside.
pub(super) const INHERITED: ACE_FLAGS = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;

/// A security identifier, as its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sid(Vec<u8>);

impl Sid {
    /// SYSTEM, the Administrators group, ...
    fn well_known(kind: WELL_KNOWN_SID_TYPE) -> anyhow::Result<Self> {
        let mut sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut len = sid.len() as u32;
        // SAFETY: a buffer of the largest SID's size, its length passed with it.
        if unsafe {
            CreateWellKnownSid(
                kind,
                std::ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut len,
            )
        } == 0
        {
            bail!("CreateWellKnownSid: {}", std::io::Error::last_os_error());
        }
        sid.truncate(len as usize);
        Ok(Self(sid))
    }

    pub(super) fn administrators() -> anyhow::Result<Self> {
        Self::well_known(WinBuiltinAdministratorsSid)
    }

    pub(super) fn system() -> anyhow::Result<Self> {
        Self::well_known(WinLocalSystemSid)
    }

    pub(super) fn users() -> anyhow::Result<Self> {
        Self::well_known(WinBuiltinUsersSid)
    }

    /// `NT SERVICE\TrustedInstaller`, which owns Windows' own folders.
    pub(super) fn trusted_installer() -> anyhow::Result<Self> {
        Self::from_string_form(crate::admin_only::TRUSTED_INSTALLER)
    }

    /// The account `name`: `DOMAIN\user`, or its SID in string form (`S-1-5-21-...`), as Setup
    /// stores the app's account.
    pub(super) fn of_account(name: &str) -> anyhow::Result<Self> {
        if name.starts_with("S-1-") {
            return Self::from_string_form(name);
        }
        let account = wide(name);
        let (mut sid_len, mut domain_len, mut kind) = (0u32, 0u32, SID_NAME_USE::default());
        // SAFETY: null buffers with zero lengths ask for the sizes.
        unsafe {
            LookupAccountNameW(
                std::ptr::null(),
                account.as_ptr(),
                std::ptr::null_mut(),
                &mut sid_len,
                std::ptr::null_mut(),
                &mut domain_len,
                &mut kind,
            )
        };
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NONE_MAPPED as i32) {
            bail!("there is no Windows account named {name}");
        }
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || sid_len == 0 {
            bail!("looking up the Windows account {name}: {error}");
        }
        let mut sid = vec![0u8; sid_len as usize];
        let mut domain = vec![0u16; domain_len.max(1) as usize];
        // SAFETY: buffers of the sizes the first call asked for, their lengths passed with them.
        let ok = unsafe {
            LookupAccountNameW(
                std::ptr::null(),
                account.as_ptr(),
                sid.as_mut_ptr().cast(),
                &mut sid_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            )
        };
        if ok == 0 {
            bail!(
                "looking up the Windows account {name}: {}",
                std::io::Error::last_os_error()
            );
        }
        sid.truncate(sid_len as usize);
        Ok(Self(sid))
    }

    /// A SID from its string form (`S-1-5-21-...`).
    fn from_string_form(text: &str) -> anyhow::Result<Self> {
        let text_wide = wide(text);
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string; the SID the API allocates is copied, then freed.
        if unsafe { ConvertStringSidToSidW(text_wide.as_ptr(), &mut sid) } == 0 {
            bail!(
                "{text} is not a Windows account's SID: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: a valid SID from the API.
        let copied = unsafe { Self::copy(sid) };
        // SAFETY: allocated by ConvertStringSidToSidW, freed once.
        unsafe { LocalFree(sid) };
        Ok(copied)
    }

    /// The SID in string form (`S-1-5-21-...`): what Setup stores and the logon task names.
    pub(super) fn string_form(&self) -> anyhow::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: a valid SID; the string the API allocates is copied, then freed.
        if unsafe { ConvertSidToStringSidW(self.ptr(), &mut text) } == 0 {
            bail!(
                "ConvertSidToStringSidW: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: a NUL-terminated string from the API.
        let copied = unsafe { from_wide_ptr(text) };
        // SAFETY: allocated by ConvertSidToStringSidW, freed once.
        unsafe { LocalFree(text.cast()) };
        copied.context("ConvertSidToStringSidW gave no string")
    }

    /// For the APIs, which take a SID by a mutable pointer but only read it.
    fn ptr(&self) -> PSID {
        self.0.as_ptr() as PSID
    }

    /// A copy of the SID at `sid`.
    ///
    /// # Safety
    /// `sid` points at a valid SID.
    pub(super) unsafe fn copy(sid: PSID) -> Self {
        // SAFETY: the caller guarantees a valid SID, which is GetLengthSid bytes long.
        unsafe {
            let len = GetLengthSid(sid) as usize;
            Self(std::slice::from_raw_parts(sid as *const u8, len).to_vec())
        }
    }
}

/// One entry: who, what, and how it is passed on.
pub(super) struct Entry<'a> {
    pub sid: &'a Sid,
    pub rights: u32,
    pub flags: ACE_FLAGS,
}

/// An access-control list of "allow" entries only, built in our own buffer (DWORD-aligned, as
/// the API requires).
pub(super) struct Acl(Vec<u32>);

impl Acl {
    pub(super) fn new(entries: &[Entry]) -> anyhow::Result<Self> {
        let ace = std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>();
        let bytes =
            std::mem::size_of::<ACL>() + entries.iter().map(|e| ace + e.sid.0.len()).sum::<usize>();
        let words = bytes.div_ceil(4);
        let mut buffer = vec![0u32; words];
        let acl = buffer.as_mut_ptr().cast::<ACL>();
        // SAFETY: a zeroed, DWORD-aligned buffer of the size passed.
        if unsafe { InitializeAcl(acl, (words * 4) as u32, ACL_REVISION) } == 0 {
            bail!("InitializeAcl: {}", std::io::Error::last_os_error());
        }
        for entry in entries {
            // SAFETY: the ACL above, sized for every entry, and a valid SID that outlives the
            // call (it is copied into the ACL).
            let ok = unsafe {
                AddAccessAllowedAceEx(
                    acl,
                    ACL_REVISION,
                    entry.flags,
                    entry.rights,
                    entry.sid.ptr(),
                )
            };
            if ok == 0 {
                bail!("AddAccessAllowedAceEx: {}", std::io::Error::last_os_error());
            }
        }
        Ok(Self(buffer))
    }

    pub(super) fn as_ptr(&self) -> *const ACL {
        self.0.as_ptr().cast()
    }
}

/// The data folder's list: SYSTEM and the Administrators in full everywhere; the app's
/// account may use the folder ([`USER_ON_FOLDER`]) and modify what is in it ([`USER_INSIDE`]),
/// but not delete or rename the folder itself, so it cannot swap the folder for another.
pub(super) fn data_dir_acl(system: &Sid, admins: &Sid, user: &Sid) -> anyhow::Result<Acl> {
    Acl::new(&[
        Entry {
            sid: system,
            rights: FILE_ALL_ACCESS,
            flags: INHERITED,
        },
        Entry {
            sid: admins,
            rights: FILE_ALL_ACCESS,
            flags: INHERITED,
        },
        Entry {
            sid: user,
            rights: USER_ON_FOLDER,
            flags: 0,
        },
        Entry {
            sid: user,
            rights: USER_INSIDE,
            flags: INHERITED | INHERIT_ONLY_ACE,
        },
    ])
}

/// What a folder's own list does with its parent's.
#[derive(Clone, Copy)]
pub(super) enum Inherit {
    /// Only its own entries.
    Protected,
    /// Its own entries and its parent's.
    FromParent,
}

/// A folder opened for reading and changing its owner and permissions. Never a junction or
/// symbolic link: [`OpenDir::open`] refuses one.
pub(super) struct OpenDir {
    handle: HANDLE,
    path: String,
}

impl OpenDir {
    pub(super) fn open(path: &Path) -> anyhow::Result<Self> {
        let shown = path.display().to_string();
        let name = wide(&shown);
        // SAFETY: a NUL-terminated path. OPEN_REPARSE_POINT opens a link itself instead of what
        // it points at; BACKUP_SEMANTICS is what opens a directory. No FILE_SHARE_DELETE: while
        // this handle is open nobody can rename or delete the folder from under it, and a handle
        // someone already holds with delete access makes this open fail. FILE_LIST_DIRECTORY is
        // what makes that hold: Windows skips the sharing check for an open that asks only for
        // security rights. Closed on drop.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_LIST_DIRECTORY | READ_CONTROL | WRITE_DAC | WRITE_OWNER,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                bail!(
                    "{shown} is held open by another program that could move or delete it; close \
                     it (or restart the PC) and run Setup again"
                );
            }
            bail!("opening {shown}: {err}");
        }
        let folder = Self {
            handle,
            path: shown,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: an open handle and an out-struct of the right type.
        if unsafe { GetFileInformationByHandle(folder.handle, &mut info) } == 0 {
            bail!(
                "reading {}: {}",
                folder.path,
                std::io::Error::last_os_error()
            );
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!(
                "{} is a junction or link, not a folder; Setup will not follow it. Delete it and \
                 run Setup again",
                folder.path
            );
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            bail!("{} is a file, not a folder", folder.path);
        }
        Ok(folder)
    }

    pub(super) fn owner(&self) -> anyhow::Result<Sid> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: an open handle with READ_CONTROL; the descriptor the API allocates owns
        // `owner` and is freed below, after the SID is copied out.
        let status = unsafe {
            GetSecurityInfo(
                self.handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            bail!("reading the owner of {}: {}", self.path, win32(status));
        }
        // SAFETY: the owner SID inside the live descriptor.
        let sid = unsafe { Sid::copy(owner) };
        // SAFETY: allocated by GetSecurityInfo, freed once.
        unsafe { LocalFree(descriptor) };
        Ok(sid)
    }

    /// Replace the folder's list with `acl` (and its owner with `owner`); Windows passes the
    /// inheritable entries on to what is inside.
    pub(super) fn set(
        &self,
        owner: Option<&Sid>,
        acl: &Acl,
        inherit: Inherit,
    ) -> anyhow::Result<()> {
        let mut what = DACL_SECURITY_INFORMATION
            | match inherit {
                Inherit::Protected => PROTECTED_DACL_SECURITY_INFORMATION,
                Inherit::FromParent => UNPROTECTED_DACL_SECURITY_INFORMATION,
            };
        if owner.is_some() {
            what |= OWNER_SECURITY_INFORMATION;
        }
        // SAFETY: an open handle with WRITE_DAC and WRITE_OWNER; the SID and ACL outlive the
        // call, which copies them.
        let status = unsafe {
            SetSecurityInfo(
                self.handle,
                SE_FILE_OBJECT,
                what,
                owner.map_or(std::ptr::null_mut(), Sid::ptr),
                std::ptr::null_mut(),
                acl.as_ptr(),
                std::ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            bail!(
                "setting the owner and permissions of {}: {}",
                self.path,
                win32(status)
            );
        }
        Ok(())
    }
}

impl OpenDir {
    /// Add an "allow" entry for `sid` to the folder's list, keeping what is there and whether it
    /// inherits from its parent; Windows passes it on to what is inside.
    fn grant(&self, sid: &Sid, rights: u32, flags: ACE_FLAGS) -> anyhow::Result<()> {
        let mut old: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: an open handle with READ_CONTROL; the descriptor the API allocates owns `old`
        // and is freed below, after the new list is made from it.
        let status = unsafe {
            GetSecurityInfo(
                self.handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut old,
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            bail!(
                "reading the permissions of {}: {}",
                self.path,
                win32(status)
            );
        }
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: flags,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: sid.ptr().cast(),
            },
        };
        let mut new: *mut ACL = std::ptr::null_mut();
        // SAFETY: one entry whose SID outlives the call; `old` is the folder's current list.
        let status = unsafe { SetEntriesInAclW(1, &access, old, &mut new) };
        let result = if status != ERROR_SUCCESS {
            Err(anyhow::anyhow!("SetEntriesInAclW: {}", win32(status)))
        } else {
            // SAFETY: an open handle with WRITE_DAC and the merged list, which outlives the call.
            // DACL_SECURITY_INFORMATION alone keeps the folder's inheritance as it is.
            let status = unsafe {
                SetSecurityInfo(
                    self.handle,
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    new,
                    std::ptr::null(),
                )
            };
            // SAFETY: allocated by SetEntriesInAclW, freed once.
            unsafe { LocalFree(new.cast()) };
            if status == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(anyhow::anyhow!(
                    "setting the permissions of {}: {}",
                    self.path,
                    win32(status)
                ))
            }
        };
        // SAFETY: allocated by GetSecurityInfo, freed once.
        unsafe { LocalFree(descriptor) };
        result
    }
}

impl Drop for OpenDir {
    fn drop(&mut self) {
        // SAFETY: opened by `open`, closed once.
        unsafe { CloseHandle(self.handle) };
    }
}

/// Make the product's data folder `dir` if needed and let only SYSTEM, the Administrators and
/// `user` (`DOMAIN\user`, the app's account) into it, owned by the Administrators.
///
/// What a product keeps there may be readable by any account that can read the file (a secret
/// sealed there with machine-scope DPAPI, say); this is what stops the other accounts on the
/// PC. Because any user may make folders under ProgramData:
/// - the parent (`ProgramData\<publisher>`) is refused if it is a junction or link, and taken
///   back for the Administrators, with only ProgramData's inherited permissions, when another
///   account made it (its maker could otherwise rename the data folder away and plant their own);
/// - the data folder is refused if it is a junction or link, or was made by an account other than
///   SYSTEM, the Administrators or `user` (what they left in it would still be theirs).
///
/// `user` is `DOMAIN\user` or a SID string; returns the account's SID string, which Setup stores
/// as the app's account.
pub fn secure_data_dir(dir: &Path, user: &str) -> anyhow::Result<String> {
    let user = Sid::of_account(user)?;
    let user_sid = user.string_form()?;
    let admins = Sid::administrators()?;
    let system = Sid::system()?;
    let parent = dir
        .parent()
        .with_context(|| format!("{} has no parent folder", dir.display()))?;
    create_folder(parent)?;
    let container = OpenDir::open(parent)?;
    let maker = container.owner()?;
    if maker != admins && maker != system {
        container.set(Some(&admins), &Acl::new(&[])?, Inherit::FromParent)?;
    }
    create_folder(dir)?;
    let folder = OpenDir::open(dir)?;
    let maker = folder.owner()?;
    if maker != admins && maker != system && maker != user {
        bail!(
            "{} was made by another Windows account, so Setup will not trust what is in it. \
             Delete the folder and run Setup again",
            dir.display()
        );
    }
    folder.set(
        Some(&admins),
        &data_dir_acl(&system, &admins, &user)?,
        Inherit::Protected,
    )?;
    Ok(user_sid)
}

/// The SID string of the account `name` (`DOMAIN\user`, or a SID string already): what Setup
/// records as the app's account when the product has no data folder to secure for it.
pub fn account_sid(name: &str) -> anyhow::Result<String> {
    Sid::of_account(name)?.string_form()
}

/// Let every user (`BUILTIN\Users`) modify the existing folder `dir` and what is in it (read,
/// write, run, delete), as Inno Setup's `users-modify` did, for a product whose app writes beside
/// its exe. The folder's other permissions stay. A junction or link in its place is refused.
pub fn grant_users_modify(dir: &Path) -> anyhow::Result<()> {
    let users = Sid::well_known(WinBuiltinUsersSid)?;
    OpenDir::open(dir)?.grant(&users, USER_INSIDE, INHERITED)
}

/// Let only SYSTEM and the Administrators into the existing folder `dir`, owned by the
/// Administrators: where the uninstaller copies itself to run from. Fails unless the folder is
/// empty once secured, so nothing put there before (a DLL to load) is trusted.
pub fn secure_admin_only(dir: &Path) -> anyhow::Result<()> {
    let admins = Sid::administrators()?;
    let system = Sid::system()?;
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
    ])?;
    OpenDir::open(dir)?.set(Some(&admins), &acl, Inherit::Protected)?;
    let mut entries =
        std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    if entries.next().is_some() {
        bail!(
            "{} was not empty once secured; Setup will not run from it",
            dir.display()
        );
    }
    Ok(())
}

/// Make the folder `dir` (not its parents); one that is there already is fine.
fn create_folder(dir: &Path) -> anyhow::Result<()> {
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err).with_context(|| format!("creating {}", dir.display())),
    }
}

#[cfg(test)]
#[path = "permissions_tests.rs"]
mod tests;

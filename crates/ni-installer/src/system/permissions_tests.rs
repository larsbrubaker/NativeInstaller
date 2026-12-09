// Real-Windows tests for `permissions.rs`, on folders under the test's temp dir. Setting an owner
// of Administrators needs an elevated process (CI's runner is); unelevated, the tests that need
// it check that nothing changed instead.

use super::*;
use std::path::PathBuf;
use std::process::Command;
use windows_sys::Win32::Security::Authorization::GetNamedSecurityInfoW;
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, GetSecurityDescriptorControl,
    ACL_SIZE_INFORMATION, INHERITED_ACE, SE_DACL_PROTECTED,
};

/// `(account, rights, flags)` of each entry of `acl`, in order.
fn entries(acl: *const ACL) -> Vec<(Sid, u32, u32)> {
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: a valid ACL and an out-struct of the size passed.
    let ok = unsafe {
        GetAclInformation(
            acl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    (0..info.AceCount)
        .map(|index| {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            // SAFETY: an index below the ACL's count; the entry stays inside the ACL.
            assert_ne!(unsafe { GetAce(acl, index, &mut ace) }, 0);
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: every entry Setup writes is an allow entry; its SID starts at SidStart.
            unsafe {
                assert_eq!((*ace).Header.AceType, 0, "an allow entry");
                (
                    Sid::copy(std::ptr::addr_of_mut!((*ace).SidStart).cast()),
                    (*ace).Mask,
                    u32::from((*ace).Header.AceFlags),
                )
            }
        })
        .collect()
}

/// The path's owner, whether its list is protected, and its entries.
fn security_of(path: &Path) -> (Sid, bool, Vec<(Sid, u32, u32)>) {
    let name = wide(&path.display().to_string());
    let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated path; the descriptor owns `owner` and `dacl` and is freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    assert_eq!(status, ERROR_SUCCESS, "{}", path.display());
    let (mut control, mut revision) = (0u16, 0u32);
    // SAFETY: the live descriptor and two out-values.
    assert_ne!(
        unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) },
        0
    );
    // SAFETY: the owner SID inside the live descriptor.
    let result = (
        unsafe { Sid::copy(owner) },
        control & SE_DACL_PROTECTED != 0,
        entries(dacl),
    );
    // SAFETY: allocated by GetNamedSecurityInfoW, freed once.
    unsafe { LocalFree(descriptor) };
    result
}

fn me() -> Sid {
    Sid::of_account(&super::super::current_user()).unwrap()
}

/// `link` made a junction to `target` (no privilege needed, unlike a symbolic link).
fn junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
}

#[test]
fn the_data_folder_list_is_system_admins_and_the_user_who_cannot_delete_the_folder() {
    let (system, admins, user) = (Sid::system().unwrap(), Sid::administrators().unwrap(), me());
    let acl = data_dir_acl(&system, &admins, &user).unwrap();
    let inherited = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    let found = entries(acl.as_ptr());
    assert_eq!(found.len(), 4);
    assert!(found[0] == (system, FILE_ALL_ACCESS, inherited));
    assert!(found[1] == (admins, FILE_ALL_ACCESS, inherited));
    // On the folder itself: list it and make files and folders, never DELETE (no renaming the
    // folder away), and nothing passed on.
    assert!(found[2].0 == user && found[2].2 == 0);
    assert_eq!(found[2].1 & DELETE, 0);
    assert_eq!(
        found[2].1 & (FILE_GENERIC_READ | FILE_GENERIC_WRITE),
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    );
    // On everything inside, and only there: Modify, DELETE included.
    assert!(found[3].0 == user);
    assert_eq!(found[3].1, found[2].1 | DELETE);
    assert_eq!(found[3].2, inherited | INHERIT_ONLY_ACE);
}

/// What the user can do after the list is applied, and that applying it never follows a
/// junction inside the folder onto another one.
#[test]
fn the_list_reaches_the_files_inside_but_not_through_a_junction() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("SampleApp");
    let elsewhere = scratch.path().join("elsewhere");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(dir.join("before.txt"), "there first").unwrap();
    junction(&dir.join("cache"), &elsewhere);
    let untouched = security_of(&elsewhere);

    let (system, admins, user) = (Sid::system().unwrap(), Sid::administrators().unwrap(), me());
    let acl = data_dir_acl(&system, &admins, &user).unwrap();
    // No owner change, which only an elevated process may make: the list is what is tested.
    OpenDir::open(&dir)
        .unwrap()
        .set(None, &acl, Inherit::Protected)
        .unwrap();

    let (_, protected, found) = security_of(&dir);
    assert!(protected, "nothing comes from the parent any more");
    assert_eq!(found.len(), 4);
    let (_, _, file) = security_of(&dir.join("before.txt"));
    let accounts: Vec<_> = file.iter().map(|(sid, _, _)| sid.clone()).collect();
    assert!(
        accounts == [system, admins, user.clone()],
        "only ours, passed on"
    );
    assert!(file.iter().all(|(_, _, flags)| flags & INHERITED_ACE != 0));
    assert!(
        security_of(&elsewhere) == untouched,
        "the junction was not followed"
    );

    // The app's account still works in the folder.
    std::fs::write(dir.join("settings.txt"), "server = x").unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("before.txt")).unwrap(),
        "there first"
    );
    std::fs::remove_file(dir.join("before.txt")).unwrap();
}

#[test]
fn a_junction_is_refused_as_the_folder_or_its_parent() {
    let scratch = tempfile::tempdir().unwrap();
    let elsewhere = scratch.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let link = scratch.path().join("Example");
    junction(&link, &elsewhere);
    let user = super::super::current_user();

    let err = OpenDir::open(&link).err().unwrap();
    assert!(err.to_string().contains("junction or link"), "{err}");
    let err = secure_data_dir(&link.join("SampleApp"), &user).unwrap_err();
    assert!(err.to_string().contains("junction or link"), "{err}");
    assert!(
        !elsewhere.join("SampleApp").exists(),
        "nothing made through it"
    );

    // The data folder itself as a junction: refused once the parent is trusted, which needs an
    // elevated test (the parent here is the test user's). ELEVATED-ONLY: the `secure_data_dir`
    // assertion below runs only on CI's elevated runner; an unelevated local run checks just
    // `OpenDir::open`'s refusal.
    let parent = scratch.path().join("real");
    std::fs::create_dir(&parent).unwrap();
    junction(&parent.join("SampleApp"), &elsewhere);
    let err = OpenDir::open(&parent.join("SampleApp")).err().unwrap();
    assert!(err.to_string().contains("junction or link"), "{err}");
    if super::super::is_elevated() {
        let err = secure_data_dir(&parent.join("SampleApp"), &user).unwrap_err();
        assert!(err.to_string().contains("junction or link"), "{err:#}");
    }
}

/// Elevated (as Setup always is): both folders end up owned by the Administrators and the data
/// folder carries the list above. Unelevated, Windows refuses the owner, and nothing changes.
/// ELEVATED-ONLY: the ownership and list assertions run only on CI's elevated runner; an
/// unelevated local run checks the refusal branch instead.
#[test]
fn securing_hands_both_folders_to_the_administrators() {
    let scratch = tempfile::tempdir().unwrap();
    let parent = scratch.path().join("Example");
    let dir = parent.join("SampleApp");
    let result = secure_data_dir(&dir, &super::super::current_user());
    let admins = Sid::administrators().unwrap();
    if super::super::is_elevated() {
        assert_eq!(result.unwrap(), me().string_form().unwrap());
        assert!(security_of(&parent).0 == admins);
        let (owner, protected, found) = security_of(&dir);
        assert!(owner == admins && protected);
        assert!(found[2].0 == me() && found[2].1 & DELETE == 0);
    } else {
        let err = result.unwrap_err();
        assert!(err.to_string().contains("setting the owner"), "{err}");
        assert!(security_of(&parent).0 == me(), "the parent is unchanged");
        assert!(
            !dir.exists(),
            "nothing made in a folder Setup could not secure"
        );
    }
}

/// Setup stores the app's account as a SID string and reads it back on an upgrade.
#[test]
fn an_account_is_found_by_its_sid_string_too() {
    let by_name = me();
    let text = by_name.string_form().unwrap();
    // Any authority: a local or domain account is `S-1-5-21-...`, an Entra ID one `S-1-12-1-...`.
    assert!(text.starts_with("S-1-"), "{text}");
    assert!(Sid::of_account(&text).unwrap() == by_name);
    let err = Sid::of_account("S-1-not-a-sid").unwrap_err();
    assert!(
        err.to_string().contains("is not a Windows account's SID"),
        "{err}"
    );
}

/// A folder someone holds open with delete access (about to move it away) is refused.
#[test]
fn a_folder_held_open_for_deleting_is_refused() {
    use std::os::windows::fs::OpenOptionsExt;
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("SampleApp");
    std::fs::create_dir(&dir).unwrap();
    let held = std::fs::OpenOptions::new()
        .access_mode(DELETE | READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&dir)
        .unwrap();
    let err = OpenDir::open(&dir).err().unwrap();
    assert!(
        err.to_string().contains("held open by another program"),
        "{err}"
    );
    drop(held);
    OpenDir::open(&dir).unwrap();
}

#[test]
fn an_unknown_account_changes_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let dir: PathBuf = scratch.path().join("Example").join("SampleApp");
    let err = secure_data_dir(&dir, r"NO-SUCH-PC\no-such-user-ni").unwrap_err();
    assert!(err.to_string().contains("no-such-user-ni"), "{err}");
    assert!(!scratch.path().join("Example").exists());
}

/// Every user may modify the folder and what is in it, the entries it had stay, and a junction in
/// its place is refused.
#[test]
fn every_user_may_modify_a_writable_folder() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path().join("logs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("app.log"), "there first").unwrap();
    let (_, _, before) = security_of(&dir);

    grant_users_modify(&dir).unwrap();
    let users = Sid::well_known(WinBuiltinUsersSid).unwrap();
    let inherited = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    let (_, protected, after) = security_of(&dir);
    assert!(!protected, "it still inherits from its parent");
    assert!(
        after.iter().any(|(sid, rights, flags)| *sid == users
            && *rights == USER_INSIDE
            && *flags == inherited),
        "Users may modify, passed on"
    );
    for entry in &before {
        assert!(after.contains(entry), "an entry it had stays");
    }
    let (_, _, file) = security_of(&dir.join("app.log"));
    assert!(file.iter().any(|(sid, rights, flags)| *sid == users
        && *rights == USER_INSIDE
        && flags & INHERITED_ACE != 0));

    let elsewhere = scratch.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let untouched = security_of(&elsewhere);
    junction(&scratch.path().join("crashes"), &elsewhere);
    let err = grant_users_modify(&scratch.path().join("crashes")).unwrap_err();
    assert!(err.to_string().contains("junction or link"), "{err}");
    assert!(security_of(&elsewhere) == untouched);
}

/// A product without a data folder records its account by the SID this finds.
#[test]
fn an_accounts_sid_string_is_found_by_name_or_sid() {
    let sid = me().string_form().unwrap();
    assert_eq!(account_sid(&super::super::current_user()).unwrap(), sid);
    assert_eq!(account_sid(&sid).unwrap(), sid);
    assert!(account_sid(r"NO-SUCH-PC\no-such-user-ni").is_err());
}

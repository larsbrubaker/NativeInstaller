//! The rule the update task's program must meet before Setup lets an unelevated account have it
//! run as SYSTEM ([`crate::update_task`]): no one but SYSTEM, the Administrators and
//! TrustedInstaller may change the program (`uninstall.exe`), the install folder it is in, or
//! move any folder above it away. Setup makes the install folder so
//! (`system::secure_install_dir`), then checks the whole path with this ([`check`]).
//!
//! The rule works on plain values ([`Security`]: an owner and its "allow" and "deny" entries) so
//! it tests anywhere; reading a file's owner and permissions into them is Windows'
//! (`system::read_security`, which refuses a junction or link anywhere on the path).

use std::path::Path;

pub const SYSTEM: &str = "S-1-5-18";
pub const ADMINISTRATORS: &str = "S-1-5-32-544";
/// `NT SERVICE\TrustedInstaller`, which owns Windows' own folders.
pub const TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// Who may change the program and its path.
pub const TRUSTED: [&str; 3] = [SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER];
/// A template for a new file's owner, which no token holds: it grants nothing itself.
const CREATOR_OWNER: &str = "S-1-3-0";
/// The owner, whoever that is: as trusted as the owner.
const OWNER_RIGHTS: &str = "S-1-3-4";

/// Access rights (winnt.h), here so the rule needs no Windows headers.
pub mod rights {
    /// On a folder: add a file.
    pub const WRITE_DATA: u32 = 0x0002;
    /// On a folder: add a folder.
    pub const APPEND_DATA: u32 = 0x0004;
    pub const WRITE_EA: u32 = 0x0010;
    /// On a folder: delete or rename what is in it.
    pub const DELETE_CHILD: u32 = 0x0040;
    pub const WRITE_ATTRIBUTES: u32 = 0x0100;
    pub const DELETE: u32 = 0x0001_0000;
    pub const WRITE_DAC: u32 = 0x0004_0000;
    pub const WRITE_OWNER: u32 = 0x0008_0000;
    pub const GENERIC_ALL: u32 = 0x1000_0000;
    pub const GENERIC_WRITE: u32 = 0x4000_0000;
}

/// What no one else may do to the program or its folder: change it, add to it, delete or rename
/// it or what is in it, or change its permissions or owner.
pub const ON_PROGRAM: u32 = rights::WRITE_DATA
    | rights::APPEND_DATA
    | rights::WRITE_EA
    | rights::DELETE_CHILD
    | rights::WRITE_ATTRIBUTES
    | rights::DELETE
    | rights::WRITE_DAC
    | rights::WRITE_OWNER
    | rights::GENERIC_ALL
    | rights::GENERIC_WRITE;
/// What no one else may do to a folder above it: move it (or the folder below it) away, or take
/// it over. Making new folders beside it changes nothing it runs, so `C:\`'s "Authenticated Users
/// may create folders" is allowed.
pub const ABOVE_PROGRAM: u32 = rights::DELETE
    | rights::DELETE_CHILD
    | rights::WRITE_DAC
    | rights::WRITE_OWNER
    | rights::GENERIC_ALL;

/// The kind of an access-control entry, by its `AceType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Allow,
    Deny,
    /// One the rule cannot judge (a conditional or object entry): never trusted.
    Other(u8),
}

impl Kind {
    pub fn of(ace_type: u8) -> Self {
        match ace_type {
            0 => Kind::Allow,
            // Denied, denied-object, denied-callback, denied-callback-object: they only take
            // rights away.
            1 | 6 | 10 | 12 => Kind::Deny,
            other => Kind::Other(other),
        }
    }
}

/// One access-control entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    pub kind: Kind,
    /// It only passes on to what is made inside, and grants nothing on this object itself.
    pub inherit_only: bool,
    /// A SID string; empty for an entry whose SID was not read ([`Kind::Other`]).
    pub sid: String,
    pub mask: u32,
}

/// A file's or folder's owner and permissions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Security {
    /// A SID string. The owner may always change the permissions.
    pub owner: String,
    /// `None` for no list at all, which lets everyone do anything.
    pub dacl: Option<Vec<Ace>>,
}

fn trusted(sid: &str, owner_trusted: bool) -> bool {
    TRUSTED.contains(&sid) || (sid == OWNER_RIGHTS && owner_trusted)
}

/// How someone other than SYSTEM, the Administrators and TrustedInstaller could do any of
/// `forbidden` with `security`, in a few words; `None` when no one can.
pub fn others_can(security: &Security, forbidden: u32) -> Option<String> {
    let owner_trusted = TRUSTED.contains(&security.owner.as_str());
    if !owner_trusted {
        return Some(format!(
            "it is owned by {}, who can change its permissions",
            who(&security.owner)
        ));
    }
    let Some(dacl) = &security.dacl else {
        return Some("it has no permissions at all, so anyone may change it".into());
    };
    for ace in dacl.iter().filter(|ace| !ace.inherit_only) {
        match ace.kind {
            Kind::Deny => {}
            Kind::Other(kind) => {
                return Some(format!(
                    "it has a permission of a kind Setup cannot judge (type {kind})"
                ))
            }
            Kind::Allow => {
                if ace.sid != CREATOR_OWNER
                    && !trusted(&ace.sid, owner_trusted)
                    && ace.mask & forbidden != 0
                {
                    return Some(format!(
                        "{} may change it (rights {:#x})",
                        who(&ace.sid),
                        ace.mask & forbidden
                    ));
                }
            }
        }
    }
    None
}

/// A SID as an administrator reads it: the common groups by name.
fn who(sid: &str) -> String {
    match sid {
        "S-1-1-0" => "Everyone".into(),
        "S-1-5-11" => "Authenticated Users".into(),
        "S-1-5-32-545" => "Users".into(),
        "S-1-5-4" => "Interactive users".into(),
        other => other.to_owned(),
    }
}

/// `program` in the install folder `dir`, `dir` itself and every folder above it meet the rule
/// (the module docs), each read with `read`. `Err` says which one does not, and why.
pub fn check(
    dir: &Path,
    program: &Path,
    mut read: impl FnMut(&Path) -> anyhow::Result<Security>,
) -> anyhow::Result<()> {
    let mut judge = |path: &Path, forbidden: u32| -> anyhow::Result<()> {
        let security = read(path)?;
        match others_can(&security, forbidden) {
            None => Ok(()),
            Some(problem) => anyhow::bail!("{}: {problem}", path.display()),
        }
    };
    judge(program, ON_PROGRAM)?;
    judge(dir, ON_PROGRAM)?;
    for above in dir.ancestors().skip(1) {
        if above.as_os_str().is_empty() {
            anyhow::bail!(
                "{} is not a full path, so the folders above it cannot be checked",
                dir.display()
            );
        }
        judge(above, ABOVE_PROGRAM)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const FULL: u32 = 0x001F_01FF;
    /// FILE_GENERIC_READ | FILE_GENERIC_EXECUTE.
    const READ_RUN: u32 = 0x0012_00A9;
    const MODIFY: u32 = 0x0013_01BF;
    const USERS: &str = "S-1-5-32-545";
    const AUTHENTICATED: &str = "S-1-5-11";
    const SOMEONE: &str = "S-1-5-21-1-2-3-1001";

    fn allow(sid: &str, mask: u32) -> Ace {
        Ace {
            kind: Kind::Allow,
            inherit_only: false,
            sid: sid.into(),
            mask,
        }
    }

    fn inherit_only(ace: Ace) -> Ace {
        Ace {
            inherit_only: true,
            ..ace
        }
    }

    fn owned_by(owner: &str, aces: Vec<Ace>) -> Security {
        Security {
            owner: owner.into(),
            dacl: Some(aces),
        }
    }

    /// What Setup gives the install folder: full control for the three, read and run for Users.
    fn install_folder() -> Security {
        owned_by(
            ADMINISTRATORS,
            vec![
                allow(SYSTEM, FULL),
                allow(ADMINISTRATORS, FULL),
                allow(TRUSTED_INSTALLER, FULL),
                allow(USERS, READ_RUN),
            ],
        )
    }

    /// `C:\` as Windows sets it up: Authenticated Users may make folders in it, and Modify only
    /// passes on to what is made.
    fn drive_root() -> Security {
        owned_by(
            TRUSTED_INSTALLER,
            vec![
                allow(ADMINISTRATORS, FULL),
                allow(SYSTEM, FULL),
                allow(USERS, READ_RUN),
                allow(AUTHENTICATED, rights::APPEND_DATA),
                inherit_only(allow(AUTHENTICATED, MODIFY)),
                inherit_only(allow(CREATOR_OWNER, FULL)),
            ],
        )
    }

    #[test]
    fn setups_install_folder_and_the_drive_root_pass() {
        assert_eq!(others_can(&install_folder(), ON_PROGRAM), None);
        assert_eq!(others_can(&drive_root(), ABOVE_PROGRAM), None);
        let mut denied = install_folder();
        denied.dacl.as_mut().unwrap().push(Ace {
            kind: Kind::Deny,
            inherit_only: false,
            sid: SOMEONE.into(),
            mask: FULL,
        });
        assert_eq!(others_can(&denied, ON_PROGRAM), None, "a denial takes away");
    }

    /// The H1 cases: a folder under `C:\` that inherits Modify for Authenticated Users, one
    /// opened to every user (`writable_dirs`), one a user made (and so owns), and no list at all.
    #[test]
    fn a_folder_others_may_change_fails() {
        let inherited = owned_by(
            ADMINISTRATORS,
            vec![allow(SYSTEM, FULL), allow(AUTHENTICATED, MODIFY)],
        );
        assert_eq!(
            others_can(&inherited, ON_PROGRAM),
            Some("Authenticated Users may change it (rights 0x10116)".into())
        );
        let opened = owned_by(ADMINISTRATORS, vec![allow(USERS, MODIFY)]);
        assert!(others_can(&opened, ON_PROGRAM)
            .unwrap()
            .starts_with("Users may change it"));
        let users_made_it = owned_by(SOMEONE, vec![allow(SYSTEM, FULL)]);
        assert_eq!(
            others_can(&users_made_it, ON_PROGRAM),
            Some(format!(
                "it is owned by {SOMEONE}, who can change its permissions"
            ))
        );
        let no_list = Security {
            owner: ADMINISTRATORS.into(),
            dacl: None,
        };
        assert!(others_can(&no_list, ABOVE_PROGRAM).is_some());
        let conditional = owned_by(
            ADMINISTRATORS,
            vec![Ace {
                kind: Kind::of(9),
                inherit_only: false,
                sid: String::new(),
                mask: FULL,
            }],
        );
        assert!(others_can(&conditional, ON_PROGRAM)
            .unwrap()
            .contains("cannot judge"));
        // Only WRITE_DAC, only DELETE: either is enough to take it over or move it away.
        for mask in [rights::WRITE_DAC, rights::DELETE, rights::WRITE_OWNER] {
            let one = owned_by(ADMINISTRATORS, vec![allow(SOMEONE, mask)]);
            assert!(others_can(&one, ABOVE_PROGRAM).is_some(), "{mask:#x}");
        }
        // Above the program, a folder whose child another account may rename fails too.
        let parent = owned_by(ADMINISTRATORS, vec![allow(USERS, rights::DELETE_CHILD)]);
        assert!(others_can(&parent, ABOVE_PROGRAM).is_some());
    }

    #[test]
    fn the_owner_rights_entry_is_as_trusted_as_the_owner() {
        let owner_rights = owned_by(ADMINISTRATORS, vec![allow(OWNER_RIGHTS, FULL)]);
        assert_eq!(others_can(&owner_rights, ON_PROGRAM), None);
    }

    /// The program, its folder, then every folder above it up to the drive, each judged by its
    /// own rule; the first that fails is named.
    #[test]
    fn the_whole_path_is_checked() {
        let dir = PathBuf::from("/Program Files/Example/SampleApp");
        let program = dir.join("uninstall.exe");
        let mut read = Vec::new();
        check(&dir, &program, |path| {
            read.push(path.to_path_buf());
            Ok(if path.parent().is_none() {
                drive_root()
            } else {
                install_folder()
            })
        })
        .expect("admin-only");
        assert_eq!(
            read,
            [
                program.clone(),
                dir.clone(),
                PathBuf::from("/Program Files/Example"),
                PathBuf::from("/Program Files"),
                PathBuf::from("/"),
            ]
        );

        let err = check(&dir, &program, |path| {
            Ok(if path == Path::new("/Program Files") {
                owned_by(ADMINISTRATORS, vec![allow(USERS, rights::DELETE)])
            } else {
                install_folder()
            })
        })
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "/Program Files: Users may change it (rights 0x10000)"
        );

        // What the reader refuses (a junction on the path) is refused.
        let err = check(&dir, &program, |path| {
            if path == dir {
                anyhow::bail!("{} is a junction or link", path.display())
            }
            Ok(install_folder())
        })
        .unwrap_err();
        assert!(err.to_string().ends_with("is a junction or link"));

        assert!(
            check(Path::new("relative"), Path::new("relative/x.exe"), |_| {
                Ok(install_folder())
            })
            .is_err()
        );
    }
}

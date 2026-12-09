//! ni-installer: the engine behind a product's `<Product>Setup-<version>.exe`, which installs,
//! upgrades and (as `uninstall.exe` in the install dir) removes the product.
//!
//! The setup exe is the product's stub binary (a `main` that calls [`run`] with the product's
//! [`InstallerSpec`]) with the product's files appended by its build step (`ni-payload`).
//!
//! - [`spec`]: what the product tells the engine, [`extras`]: the capabilities it may turn on,
//!   and [`layout`]: the names derived from it.
//! - [`run`] (`run.rs`): what this run is (install, uninstall, a bare stub) and the silent paths.
//! - [`args`]: the command line (`/SILENT`, `/VERYSILENT`, `/DIR=`, `/LOG=`, ...).
//! - [`install`] and [`uninstall`]: the steps, against the [`platform::Platform`] trait, with the
//!   file swap in [`staged`], the third-party installers in [`prerequisites`] and taking over
//!   from a replaced installer in [`previous`], and a thumbnail handler's registration in
//!   [`thumbnail`]; [`logon_task`] is the Scheduled Task that starts
//!   the app.
//! - [`apply_update`]: the unattended update's helper (`uninstall.exe /APPLYUPDATE`), run as
//!   SYSTEM by the [`update_task`], for a product that turns unattended updates on; and
//!   [`admin_only`], the rule the task's program and its folders must meet.
//! - [`system`]: the Windows calls (all of the crate's `unsafe`).
//! - [`wizard`]: the agg-gui window a run without `/SILENT` shows, with the product's own pages
//!   ([`wizard::pages`]) when it has any.
//! - [`log`] and [`output`]: where every step's lines go.
//!
//! Exit codes, as Inno Setup's: 0 done, 1 Setup could not start, 2 cancelled before anything
//! changed, 4 the install or uninstall failed.

pub mod admin_only;
pub mod apply_update;
pub mod args;
pub mod deadline;
pub mod extras;
pub mod install;
pub mod layout;
pub mod log;
pub mod logon_task;
pub mod output;
pub mod platform;
pub mod prerequisites;
pub mod previous;
mod run;
pub mod side_panel;
pub mod spec;
pub mod staged;
pub mod system;
pub mod thumbnail;
pub mod uninstall;
pub mod update_task;
pub mod wizard;

pub use apply_update::{PendingUpdate, UpdateResult, UpdateTask};
pub use args::Switches;
pub use extras::{Choices, Extras, FileType, Prerequisite, ThumbnailHandler, WindowIcon};
pub use run::{run, task_user, InstallRun, UninstallRun};
pub use spec::{InstallerSpec, Installing, Magic, PostInstall, PreUninstall, Welcome, Wording};
pub use system::Folder;

pub const OK: u8 = 0;
pub const COULD_NOT_START: u8 = 1;
pub const CANCELLED: u8 = 2;
pub const FAILED: u8 = 4;

//! A product's Windows Explorer thumbnail handler ([`crate::extras::Extras::thumbnail_handler`]):
//! a COM in-process DLL implementing `IThumbnailProvider`, shipped in the payload, that draws the
//! pictures Explorer shows for the product's files. What Setup writes for it under
//! HKLM\Software\Classes and what the uninstaller removes, through the small [`Registry`] trait, so
//! the same code runs against the real registry ([`crate::system`]) and the fake one in tests.
//!
//! Setup registers the handler's class (`CLSID\{clsid}`, its DLL in the install dir, apartment
//! threaded) and names it as the thumbnail handler under each extension it serves
//! (`.sdoc\ShellEx\{e357fccd-...}`). Under the extension, not a ProgID, so Explorer uses it
//! whichever app opens the type. Process isolation is left on (no `DisableProcessIsolation`): the
//! DLL runs in a `dllhost.exe` surrogate, so a fault in it never takes Explorer down.
//!
//! The uninstaller removes the class, and an extension's handler only while it still names this
//! class: another app may have registered its own since, and that one stays.

use std::path::Path;

use crate::install::in_dir;
use crate::layout::CLASSES;

/// The shell's interface id for thumbnail handlers (`IThumbnailProvider`'s ShellEx key).
pub const THUMBNAIL_SHELLEX: &str = "{e357fccd-a995-4576-b01f-234630154e96}";

/// A Windows Explorer thumbnail handler the payload carries ([`crate::extras::Extras`]'s
/// `thumbnail_handler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailHandler {
    /// The handler's COM class id, with braces: `{0A1B2C3D-...}`. Made once per product; never
    /// change it, or an upgrade leaves the old one registered.
    pub clsid: &'static str,
    /// The DLL implementing `IThumbnailProvider`, relative to the install dir (`/` separators):
    /// `sampledraw_thumbnails.dll`. It must be one of the payload's files.
    pub dll: &'static str,
    /// What the class is called in the registry: `SampleDraw Thumbnail Handler`.
    pub description: &'static str,
    /// The extensions it draws thumbnails for, with their dots: `.sdoc`. Each extension's
    /// thumbnail handler becomes this one, whichever handler it had (for the product's own types
    /// that is the point; for a shared one, such as `.stl`, it takes over from another app's).
    pub extensions: &'static [&'static str],
}

/// The registry calls the handler's registration needs, all under HKLM (the 64-bit view).
pub trait Registry {
    /// A REG_SZ value: `Ok(None)` when it or its key does not exist.
    fn read_string(&mut self, key: &str, name: &str) -> std::io::Result<Option<String>>;
    /// Set a REG_SZ value, creating the key if needed.
    fn set_string(&mut self, key: &str, name: &str, data: &str) -> std::io::Result<()>;
    /// Delete a key with everything in it; one that does not exist is not an error.
    fn delete_tree(&mut self, key: &str) -> std::io::Result<()>;
    /// Delete a key only when it holds no values and no subkeys; one that does not exist is not
    /// an error.
    fn delete_if_empty(&mut self, key: &str) -> std::io::Result<()>;
}

impl ThumbnailHandler {
    /// Its names are what they claim to be: a braced GUID, a DLL inside the install dir, and
    /// extensions that each name one key. `false` for a product's mistake, which is never
    /// written ([`crate::extras::Extras::problem`] refuses it before Setup starts).
    pub fn is_plain(&self) -> bool {
        let plain_extension =
            |ext: &str| ext.starts_with('.') && ext.len() > 1 && !ext.contains(['\\', '/']);
        is_guid(self.clsid)
            && !self.dll.is_empty()
            && in_dir(Path::new(r"C:\install"), self.dll).is_some()
            && !self.extensions.is_empty()
            && self.extensions.iter().all(|ext| plain_extension(ext))
    }

    fn class_key(&self) -> String {
        format!(r"{CLASSES}\CLSID\{}", self.clsid)
    }
}

/// The ShellEx key naming `extension`'s thumbnail handler.
pub fn shellex_key(extension: &str) -> String {
    format!(r"{CLASSES}\{extension}\ShellEx\{THUMBNAIL_SHELLEX}")
}

/// Register `handler`, whose DLL is in the install dir `dir`. The class key is written afresh,
/// so an upgrade leaves nothing of an earlier version's registration in it.
pub fn register(
    registry: &mut dyn Registry,
    dir: &Path,
    handler: &ThumbnailHandler,
) -> anyhow::Result<()> {
    if !handler.is_plain() {
        anyhow::bail!("{handler:?} is not a class id, a DLL in the install folder and extensions");
    }
    let dll = in_dir(dir, handler.dll)
        .ok_or_else(|| anyhow::anyhow!("{} is not in {}", handler.dll, dir.display()))?;
    let class = handler.class_key();
    let server = format!(r"{class}\InprocServer32");
    let shellex: Vec<String> = handler.extensions.iter().map(|e| shellex_key(e)).collect();
    let write = |registry: &mut dyn Registry, key: &str, name: &str, data: &str| {
        registry
            .set_string(key, name, data)
            .map_err(|err| anyhow::anyhow!(r"writing HKLM\{key}: {err}"))
    };
    registry
        .delete_tree(&class)
        .map_err(|err| anyhow::anyhow!(r"replacing HKLM\{class}: {err}"))?;
    write(registry, &class, "", handler.description)?;
    write(registry, &server, "", &dll.display().to_string())?;
    write(registry, &server, "ThreadingModel", "Apartment")?;
    for key in &shellex {
        write(registry, key, "", handler.clsid)?;
    }
    Ok(())
}

/// Remove what [`register`] wrote: the class, and each extension's handler that still names it,
/// with its `ShellEx` key when nothing else is left in it. Never another app's handler. Every
/// part is tried, though one fails; the failures are reported together.
pub fn unregister(registry: &mut dyn Registry, handler: &ThumbnailHandler) -> anyhow::Result<()> {
    if !handler.is_plain() {
        // Nothing was written for it.
        return Ok(());
    }
    let mut failed = Vec::new();
    for extension in handler.extensions {
        let key = shellex_key(extension);
        match registry.read_string(&key, "") {
            Ok(Some(named)) if named.eq_ignore_ascii_case(handler.clsid) => {
                if let Err(err) = registry.delete_tree(&key) {
                    failed.push(format!(r"HKLM\{key}: {err}"));
                    continue;
                }
                let parent = format!(r"{CLASSES}\{extension}\ShellEx");
                if let Err(err) = registry.delete_if_empty(&parent) {
                    failed.push(format!(r"HKLM\{parent}: {err}"));
                }
            }
            Ok(_) => {}
            Err(err) => failed.push(format!(r"reading HKLM\{key}: {err}")),
        }
    }
    let class = handler.class_key();
    if let Err(err) = registry.delete_tree(&class) {
        failed.push(format!(r"HKLM\{class}: {err}"));
    }
    if !failed.is_empty() {
        anyhow::bail!("removing {}", failed.join("; "));
    }
    Ok(())
}

/// `{8-4-4-4-12 hex digits}`.
fn is_guid(text: &str) -> bool {
    let Some(inner) = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        return false;
    };
    let groups: Vec<&str> = inner.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// An in-memory HKLM for tests: keys (each with its parents) and their string values, matched
/// case-insensitively as Windows does.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct MemoryRegistry {
    /// Every key that exists, lower-cased.
    pub keys: std::collections::BTreeSet<String>,
    /// `(key, value name)`, lower-cased, to the data.
    pub values: std::collections::BTreeMap<(String, String), String>,
}

#[cfg(test)]
impl MemoryRegistry {
    /// The value `name` of `key`, if set.
    pub fn get(&self, key: &str, name: &str) -> Option<&str> {
        self.values
            .get(&(key.to_lowercase(), name.to_lowercase()))
            .map(String::as_str)
    }

    pub fn has_key(&self, key: &str) -> bool {
        self.keys.contains(&key.to_lowercase())
    }

    fn below(key: &str, of: &str) -> bool {
        key.strip_prefix(of)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
}

#[cfg(test)]
impl Registry for MemoryRegistry {
    fn read_string(&mut self, key: &str, name: &str) -> std::io::Result<Option<String>> {
        Ok(self.get(key, name).map(str::to_owned))
    }

    fn set_string(&mut self, key: &str, name: &str, data: &str) -> std::io::Result<()> {
        let key = key.to_lowercase();
        let mut path = String::new();
        for part in key.split('\\') {
            if !path.is_empty() {
                path.push('\\');
            }
            path.push_str(part);
            self.keys.insert(path.clone());
        }
        self.values
            .insert((key, name.to_lowercase()), data.to_owned());
        Ok(())
    }

    fn delete_tree(&mut self, key: &str) -> std::io::Result<()> {
        let key = key.to_lowercase();
        self.keys.retain(|k| *k != key && !Self::below(k, &key));
        self.values
            .retain(|(k, _), _| *k != key && !Self::below(k, &key));
        Ok(())
    }

    fn delete_if_empty(&mut self, key: &str) -> std::io::Result<()> {
        let key = key.to_lowercase();
        let empty = !self.keys.iter().any(|k| Self::below(k, &key))
            && !self.values.keys().any(|(k, _)| *k == key);
        if empty {
            self.keys.remove(&key);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLSID: &str = "{6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6F}";
    const HANDLER: ThumbnailHandler = ThumbnailHandler {
        clsid: CLSID,
        dll: "sample_thumbnails.dll",
        description: "Sample Thumbnail Handler",
        extensions: &[".sdoc", ".stl"],
    };

    #[test]
    fn a_handler_is_its_class_and_one_shellex_value_per_extension() {
        let mut registry = MemoryRegistry::default();
        let dir = Path::new(r"C:\Program Files\Sample");
        register(&mut registry, dir, &HANDLER).unwrap();
        let class = format!(r"SOFTWARE\Classes\CLSID\{CLSID}");
        assert_eq!(registry.get(&class, ""), Some("Sample Thumbnail Handler"));
        let server = format!(r"{class}\InprocServer32");
        assert_eq!(
            registry.get(&server, ""),
            Some(r"C:\Program Files\Sample\sample_thumbnails.dll")
        );
        assert_eq!(registry.get(&server, "ThreadingModel"), Some("Apartment"));
        assert_eq!(registry.get(&class, "DisableProcessIsolation"), None);
        for ext in [".sdoc", ".stl"] {
            assert_eq!(
                registry.get(
                    &format!(
                        r"SOFTWARE\Classes\{ext}\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}}"
                    ),
                    ""
                ),
                Some(CLSID)
            );
        }
        assert_eq!(registry.values.len(), 5, "{registry:?}");
    }

    /// An upgrade writes the class afresh: what an earlier version put in it goes.
    #[test]
    fn registering_again_replaces_the_class() {
        let mut registry = MemoryRegistry::default();
        let class = format!(r"SOFTWARE\Classes\CLSID\{CLSID}");
        registry
            .set_string(&class, "DisableProcessIsolation", "1")
            .unwrap();
        registry
            .set_string(&format!(r"{class}\InprocServer32"), "", r"C:\Old\old.dll")
            .unwrap();
        let dir = Path::new(r"C:\Program Files\Sample");
        register(&mut registry, dir, &HANDLER).unwrap();
        register(&mut registry, dir, &HANDLER).unwrap();
        assert_eq!(registry.get(&class, "DisableProcessIsolation"), None);
        assert_eq!(registry.values.len(), 5, "{registry:?}");
    }

    /// Uninstall removes the class and our handler, with the ShellEx key once empty; another
    /// app's handler for an extension, and whatever else is under ShellEx, stays.
    #[test]
    fn unregistering_leaves_another_apps_handler() {
        let mut registry = MemoryRegistry::default();
        register(&mut registry, Path::new(r"C:\Sample"), &HANDLER).unwrap();
        let other = "{11111111-2222-3333-4444-555555555555}";
        registry
            .set_string(&shellex_key(".stl"), "", other)
            .unwrap();
        let context_menu = r"SOFTWARE\Classes\.sdoc\ShellEx\ContextMenuHandlers\Other";
        registry.set_string(context_menu, "", other).unwrap();
        registry
            .set_string(r"SOFTWARE\Classes\.sdoc\OpenWithProgids", "Sample.sdoc", "")
            .unwrap();

        unregister(&mut registry, &HANDLER).unwrap();
        assert!(!registry.has_key(&format!(r"SOFTWARE\Classes\CLSID\{CLSID}")));
        assert!(!registry.has_key(&shellex_key(".sdoc")));
        assert_eq!(registry.get(context_menu, ""), Some(other));
        assert_eq!(registry.get(&shellex_key(".stl"), ""), Some(other));

        // With nothing else under it, the ShellEx key goes too; the extension's key stays.
        let mut registry = MemoryRegistry::default();
        register(&mut registry, Path::new(r"C:\Sample"), &HANDLER).unwrap();
        unregister(&mut registry, &HANDLER).unwrap();
        assert!(!registry.has_key(r"SOFTWARE\Classes\.sdoc\ShellEx"));
        assert!(registry.has_key(r"SOFTWARE\Classes\.sdoc"));
        assert!(registry.values.is_empty(), "{registry:?}");
    }

    /// A handler whose names could reach other keys or another folder is never written.
    #[test]
    fn a_handler_with_names_that_reach_elsewhere_is_refused() {
        assert!(HANDLER.is_plain());
        for bad in [
            ThumbnailHandler {
                clsid: "6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6F",
                ..HANDLER
            },
            ThumbnailHandler {
                clsid: r"{6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6F}\..",
                ..HANDLER
            },
            ThumbnailHandler {
                clsid: "{6F0A9D2E-3B1C-4E5A-9C7D-1A2B3C4D5E6G}",
                ..HANDLER
            },
            ThumbnailHandler { dll: "", ..HANDLER },
            ThumbnailHandler {
                dll: "../evil.dll",
                ..HANDLER
            },
            ThumbnailHandler {
                dll: r"C:\evil.dll",
                ..HANDLER
            },
            ThumbnailHandler {
                extensions: &[],
                ..HANDLER
            },
            ThumbnailHandler {
                extensions: &["sdoc"],
                ..HANDLER
            },
            ThumbnailHandler {
                extensions: &[r".sdoc\shell"],
                ..HANDLER
            },
        ] {
            assert!(!bad.is_plain(), "{bad:?}");
            let mut registry = MemoryRegistry::default();
            assert!(register(&mut registry, Path::new(r"C:\Sample"), &bad).is_err());
            assert!(registry.keys.is_empty());
        }
    }
}

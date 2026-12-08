//! The running app's update identity: which build it is and where it is
//! installed. Both come from the bundle's `Info.plist`; the binary itself
//! stays identical across builds so CI can cache it, and only packaging
//! stamps the build number. A binary outside an `.app` bundle — a cargo
//! build, a CLI install — has no identity and never updates.

use std::path::{Path, PathBuf};

pub const BUNDLE_ID: &str = "io.github.shubho0908.meridian";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The `.app` bundle directory, e.g. `/Applications/Meridian.app`.
    pub bundle: PathBuf,
    pub bundle_id: String,
    /// The monotonic build number packaging stamped, zero for a local build.
    pub build: u64,
    pub version: String,
}

/// Reads the identity of the bundle at `bundle`, or `None` when it is not
/// a Meridian bundle. Exported for tests; production resolution starts
/// from the running executable instead.
pub fn read_bundle(bundle: &Path) -> Option<Identity> {
    let plist = bundle.join("Contents/Info.plist");
    let value = plist::Value::from_file(&plist).ok()?;
    let table = value.as_dictionary()?;
    let bundle_id = table.get("CFBundleIdentifier")?.as_string()?;
    if bundle_id != BUNDLE_ID {
        return None;
    }
    let build = table.get("MeridianBuildNumber")?.as_unsigned_integer()?;
    let version = table
        .get("CFBundleShortVersionString")
        .and_then(plist::Value::as_string)
        .unwrap_or("0.0.0")
        .to_owned();
    Some(Identity {
        bundle: bundle.to_path_buf(),
        bundle_id: bundle_id.to_owned(),
        build,
        version,
    })
}

/// Resolves the identity of the running app by walking from the executable
/// at `<bundle>.app/Contents/MacOS/meridian` up to its bundle. Returns
/// `None` when the process does not run from a Meridian bundle.
pub fn current() -> Option<Identity> {
    resolve_from_exe(&std::env::current_exe().ok()?)
}

fn resolve_from_exe(exe: &Path) -> Option<Identity> {
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    if bundle.extension() != Some(std::ffi::OsStr::new("app")) {
        return None;
    }
    read_bundle(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn write_bundle(bundle: &Path, build: u64, bundle_id: &str) {
        let contents = bundle.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>{bundle_id}</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>MeridianBuildNumber</key><integer>{build}</integer>
</dict>
</plist>
"#
        );
        std::fs::write(contents.join("Info.plist"), plist).unwrap();
    }

    #[test]
    fn a_bundle_reads_back_its_identity() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Meridian.app");
        write_bundle(&bundle, 4242, BUNDLE_ID);
        let identity = read_bundle(&bundle).unwrap();
        assert_eq!(identity.build, 4242);
        assert_eq!(identity.version, "0.1.0");
        assert_eq!(identity.bundle_id, BUNDLE_ID);
        assert_eq!(identity.bundle, bundle);
    }

    #[test]
    fn foreign_bundles_and_missing_keys_have_no_identity() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Meridian.app");
        write_bundle(&bundle, 42, "com.example.other");
        assert_eq!(read_bundle(&bundle), None);
        write_bundle(&bundle, 42, BUNDLE_ID);
        std::fs::write(bundle.join("Contents/Info.plist"), b"not a plist").unwrap();
        assert_eq!(read_bundle(&bundle), None);
        std::fs::remove_file(bundle.join("Contents/Info.plist")).unwrap();
        assert_eq!(read_bundle(&bundle), None);
    }

    #[test]
    fn resolution_walks_up_only_from_inside_a_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Meridian.app");
        write_bundle(&bundle, 7, BUNDLE_ID);
        let exe = bundle.join("Contents/MacOS/meridian");
        assert_eq!(
            resolve_from_exe(&exe).map(|identity| identity.build),
            Some(7)
        );
        for outside in [
            directory.path().join("meridian"),
            directory.path().join("Contents/MacOS/meridian"),
            directory.path().join("Fake/MacOS/meridian"),
        ] {
            assert_eq!(resolve_from_exe(&outside), None, "{}", outside.display());
        }
    }
}

// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0

//! Host-selected storage root and telemetry opt-out for a local instance.
//!
//! The SDK starts the instance with a minimal, fixed environment. Without a
//! storage root the instance resolves its stores from the account's home
//! directory, shared by every tenant and project the host serves. A host that
//! needs per-tenant or per-project isolation names one directory; the SDK
//! derives the instance's four store variables from it and points the home
//! and XDG base variables inside it, so the instance has no other place to
//! write.
//!
//! This is an allowlisted mapping, not an environment passthrough: only the
//! names below are ever set, and only from these two options.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::errors::{boxed, ConfigurationError, SdkResult};

/// Subdirectory of the storage root -> the instance variable that selects it.
const STORE_DIRS: [(&str, &str); 4] = [
    ("config", "LEAN_CTX_CONFIG_DIR"),
    ("data", "LEAN_CTX_DATA_DIR"),
    ("state", "LEAN_CTX_STATE_DIR"),
    ("cache", "LEAN_CTX_CACHE_DIR"),
];
const HOME_DIR: &str = "home";
/// Home-relative base directories, so nothing resolved from the home
/// directory (XDG defaults, legacy `~/.lean-ctx`, platform data dirs) leaves
/// the root.
const HOME_BASES: [(&str, &[&str]); 4] = [
    ("XDG_CONFIG_HOME", &[".config"]),
    ("XDG_DATA_HOME", &[".local", "share"]),
    ("XDG_STATE_HOME", &[".local", "state"]),
    ("XDG_CACHE_HOME", &[".cache"]),
];
#[cfg(windows)]
const WINDOWS_HOME_BASES: [(&str, &[&str]); 2] = [
    ("APPDATA", &["AppData", "Roaming"]),
    ("LOCALAPPDATA", &["AppData", "Local"]),
];

/// Every name a storage root may set. Nothing else reaches the instance from it.
#[cfg(test)]
pub(crate) const STORAGE_ENV_NAMES: [&str; 12] = [
    "LEAN_CTX_CONFIG_DIR",
    "LEAN_CTX_DATA_DIR",
    "LEAN_CTX_STATE_DIR",
    "LEAN_CTX_CACHE_DIR",
    "HOME",
    "USERPROFILE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "APPDATA",
    "LOCALAPPDATA",
];

/// What the telemetry opt-out sets.
const TELEMETRY_ENV: [(&str, &str); 2] = [("DO_NOT_TRACK", "1"), ("LEAN_CTX_TELEMETRY", "0")];

/// The two host options: where the instance keeps its stores and whether it
/// may send telemetry. The default (no root, telemetry on) adds nothing to
/// the instance environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstanceStorage {
    root: Option<PathBuf>,
    telemetry: bool,
}

impl Default for InstanceStorage {
    fn default() -> Self {
        Self {
            root: None,
            telemetry: true,
        }
    }
}

impl InstanceStorage {
    /// Validates `root` (see [`validate_storage_root`]) and keeps both options.
    pub(crate) fn new(root: Option<&Path>, telemetry: bool) -> SdkResult<Self> {
        Ok(Self {
            root: root.map(validate_storage_root).transpose()?,
            telemetry,
        })
    }

    pub(crate) fn with_telemetry(self, telemetry: bool) -> Self {
        Self { telemetry, ..self }
    }

    pub(crate) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub(crate) fn telemetry(&self) -> bool {
        self.telemetry
    }

    /// The variables to add for these options; empty for the defaults.
    ///
    /// Creates the root and its subdirectories (0700) on each call, so a root
    /// a host removed between runs is recreated rather than resolved
    /// elsewhere.
    pub(crate) fn environment(&self) -> SdkResult<Vec<(&'static str, OsString)>> {
        let mut env: Vec<(&'static str, OsString)> = Vec::new();
        if let Some(root) = &self.root {
            private_dir(root)?;
            for (name, variable) in STORE_DIRS {
                let dir = root.join(name);
                private_dir(&dir)?;
                env.push((variable, dir.into_os_string()));
            }
            let home = root.join(HOME_DIR);
            private_dir(&home)?;
            env.push(("HOME", home.clone().into_os_string()));
            env.push(("USERPROFILE", home.clone().into_os_string()));
            let bases = HOME_BASES.iter();
            #[cfg(windows)]
            let bases = bases.chain(WINDOWS_HOME_BASES.iter());
            for (variable, parts) in bases {
                let mut path = home.clone();
                for part in parts.iter() {
                    path.push(part);
                }
                env.push((variable, path.into_os_string()));
            }
        }
        if !self.telemetry {
            for (name, value) in TELEMETRY_ENV {
                env.push((name, OsString::from(value)));
            }
        }
        Ok(env)
    }

    /// Adds [`Self::environment`] to `command`; later values replace earlier
    /// ones, so this replaces any inherited store variable.
    pub(crate) fn apply(&self, command: &mut Command) -> SdkResult<()> {
        for (name, value) in self.environment()? {
            command.env(name, value);
        }
        Ok(())
    }
}

fn configuration(message: &str) -> Box<dyn std::error::Error + Send + Sync> {
    boxed(ConfigurationError::new(message))
}

/// Returns the absolute storage root, with a leading `~` expanded.
pub(crate) fn validate_storage_root(root: &Path) -> SdkResult<PathBuf> {
    let text = root.as_os_str();
    if text.is_empty() || text.as_encoded_bytes().contains(&0) {
        return Err(configuration("storage_root must be a non-empty path"));
    }
    let root = expand_user(root);
    if !root.is_absolute() {
        return Err(configuration("storage_root must be an absolute path"));
    }
    if !root.parent().is_some_and(Path::is_dir) {
        return Err(configuration("storage_root's parent directory must exist"));
    }
    Ok(root)
}

/// `~` and `~/…` against the home directory, like Python's `expanduser`
/// for the current user. Any other path is returned unchanged.
fn expand_user(path: &Path) -> PathBuf {
    let mut components = path.components();
    let is_tilde = matches!(
        components.next(),
        Some(std::path::Component::Normal(first)) if first == "~"
    );
    if !is_tilde {
        return path.to_owned();
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    match home {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(components.as_path()),
        _ => path.to_owned(),
    }
}

/// Creates `path` as a private directory owned by this user, or refuses it.
fn private_dir(path: &Path) -> SdkResult<()> {
    let prepared = || configuration("storage_root could not be prepared");
    match create_private(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(prepared()),
    }
    let info = fs::symlink_metadata(path).map_err(|_| prepared())?;
    if !info.file_type().is_dir() {
        return Err(configuration(
            "storage_root entries must be real directories",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if info.uid() != nix::unistd::getuid().as_raw() {
            return Err(configuration(
                "storage_root must be owned by the current user",
            ));
        }
        if info.mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|_| configuration("storage_root could not be made private"))?;
        }
    }
    Ok(())
}

fn create_private(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn temp_root(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "leanctx-storage-{label}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).expect("temp root");
        fs::canonicalize(&path).expect("canonical temp root")
    }

    fn mapping(storage: &InstanceStorage) -> BTreeMap<&'static str, OsString> {
        storage
            .environment()
            .expect("environment")
            .into_iter()
            .collect()
    }

    #[test]
    fn the_defaults_add_nothing() {
        assert!(InstanceStorage::default()
            .environment()
            .expect("environment")
            .is_empty());
    }

    #[test]
    fn telemetry_opt_out_alone_sets_only_the_two_flags() {
        let env = mapping(&InstanceStorage::new(None, false).expect("options"));
        let expected: BTreeMap<&str, OsString> = [
            ("DO_NOT_TRACK", OsString::from("1")),
            ("LEAN_CTX_TELEMETRY", OsString::from("0")),
        ]
        .into_iter()
        .collect();
        assert_eq!(env, expected);
    }

    #[test]
    fn a_storage_root_maps_exactly_the_allowlisted_names() {
        let base = temp_root("map");
        let store = base.join("store");
        let env = mapping(&InstanceStorage::new(Some(&store), true).expect("options"));
        for (sub, name) in STORE_DIRS {
            assert_eq!(env[name], store.join(sub).into_os_string());
        }
        let home = store.join("home");
        assert_eq!(env["HOME"], home.clone().into_os_string());
        assert_eq!(env["USERPROFILE"], home.clone().into_os_string());
        assert_eq!(
            env["XDG_CONFIG_HOME"],
            home.join(".config").into_os_string()
        );
        assert_eq!(
            env["XDG_DATA_HOME"],
            home.join(".local/share").into_os_string()
        );
        assert_eq!(
            env["XDG_STATE_HOME"],
            home.join(".local/state").into_os_string()
        );
        assert_eq!(env["XDG_CACHE_HOME"], home.join(".cache").into_os_string());
        assert!(env.keys().all(|name| STORAGE_ENV_NAMES.contains(name)));
        assert!(!env.contains_key("DO_NOT_TRACK"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for sub in ["", "config", "data", "state", "cache", "home"] {
                let mode = fs::symlink_metadata(store.join(sub))
                    .expect("store dir")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o700, "{sub}");
            }
        }
        let _ = fs::remove_dir_all(base);
    }

    /// The exact environment of the one-shot instance command.
    fn command_env(client: &crate::SubprocessInstanceClient) -> BTreeMap<String, String> {
        let root = std::env::temp_dir();
        let command = client
            .command(
                Path::new("lean-ctx"),
                "context-view",
                &root,
                &root.join("request.json"),
            )
            .expect("command");
        command
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value
                        .expect("set, not removed")
                        .to_string_lossy()
                        .into_owned(),
                )
            })
            .collect()
    }

    fn fixed_env() -> BTreeMap<String, String> {
        [
            ("LANG", "C"),
            ("LC_ALL", "C"),
            ("LEAN_CTX_SESSION_CONTAINMENT", "1"),
            ("PYTHONHASHSEED", "0"),
            ("TZ", "UTC"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
    }

    #[test]
    fn the_instance_command_environment_is_exact() {
        let client = crate::SubprocessInstanceClient::default_client().expect("client");
        assert_eq!(command_env(&client), fixed_env(), "default unchanged");

        let mut expected = fixed_env();
        expected.insert("DO_NOT_TRACK".into(), "1".into());
        expected.insert("LEAN_CTX_TELEMETRY".into(), "0".into());
        assert_eq!(command_env(&client.clone().with_telemetry(false)), expected);

        let base = temp_root("command");
        let store = base.join("store");
        let client = client
            .with_storage_root(&store)
            .expect("root")
            .with_telemetry(false);
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let home = store.join("home");
        for (name, sub) in STORE_DIRS.iter().map(|(sub, name)| (*name, *sub)) {
            expected.insert(name.into(), text(store.join(sub)));
        }
        expected.insert("HOME".into(), text(home.clone()));
        expected.insert("USERPROFILE".into(), text(home.clone()));
        for (name, parts) in HOME_BASES {
            expected.insert(
                name.into(),
                text(parts.iter().fold(home.clone(), |p, s| p.join(s))),
            );
        }
        #[cfg(windows)]
        for (name, parts) in WINDOWS_HOME_BASES {
            expected.insert(
                name.into(),
                text(parts.iter().fold(home.clone(), |p, s| p.join(s))),
            );
        }
        assert_eq!(command_env(&client), expected);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn invalid_roots_are_refused() {
        let base = temp_root("invalid");
        for root in [
            PathBuf::from("relative/store"),
            PathBuf::new(),
            base.join("missing").join("store"),
        ] {
            let error = InstanceStorage::new(Some(&root), true).expect_err("refused");
            assert!(error.is::<ConfigurationError>(), "{root:?}");
        }
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_or_shared_store_dir_is_refused_or_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_root("link");
        let store = base.join("store");
        fs::create_dir(&store).expect("store");
        std::os::unix::fs::symlink(&base, store.join("data")).expect("link");
        let storage = InstanceStorage::new(Some(&store), true).expect("options");
        let error = storage.environment().expect_err("link refused");
        assert!(error.is::<ConfigurationError>());
        assert_eq!(
            error.to_string(),
            "storage_root entries must be real directories"
        );

        fs::remove_file(store.join("data")).expect("unlink");
        fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).expect("chmod");
        storage.environment().expect("private again");
        let mode = fs::metadata(&store).expect("store").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn a_tilde_root_is_expanded() {
        let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        else {
            return;
        };
        let root = validate_storage_root(Path::new("~/leanctx-store")).expect("expanded");
        assert_eq!(root, PathBuf::from(home).join("leanctx-store"));
    }
}

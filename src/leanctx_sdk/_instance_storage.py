# SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
"""Host-selected storage root and telemetry opt-out for a local instance.

The SDK starts the instance with a minimal, fixed environment. Without a
storage root the instance resolves its stores from the account's home
directory, shared by every tenant and project the host serves. A host that
needs per-tenant or per-project isolation names one directory; the SDK derives
the instance's four store variables from it and points the home and XDG base
variables inside it, so the instance has no other place to write.

This is an allowlisted mapping, not an environment passthrough: only the names
below are ever set, and only from these two options.
"""

from __future__ import annotations

import os
import stat
from pathlib import Path
from typing import Dict, Optional, Union

from .errors import ConfigurationError

# Subdirectory of the storage root -> the instance variable that selects it.
_STORE_DIRS = (
    ("config", "LEAN_CTX_CONFIG_DIR"),
    ("data", "LEAN_CTX_DATA_DIR"),
    ("state", "LEAN_CTX_STATE_DIR"),
    ("cache", "LEAN_CTX_CACHE_DIR"),
)
_HOME = "home"
# Home-relative base directories, so nothing resolved from the home directory
# (XDG defaults, legacy `~/.lean-ctx`, platform data dirs) leaves the root.
_HOME_BASES = (
    ("XDG_CONFIG_HOME", (".config",)),
    ("XDG_DATA_HOME", (".local", "share")),
    ("XDG_STATE_HOME", (".local", "state")),
    ("XDG_CACHE_HOME", (".cache",)),
)
_WINDOWS_HOME_BASES = (
    ("APPDATA", ("AppData", "Roaming")),
    ("LOCALAPPDATA", ("AppData", "Local")),
)

#: Every name this module may set. Nothing else reaches the instance from it.
STORAGE_ENV_NAMES = frozenset(
    [name for _, name in _STORE_DIRS]
    + ["HOME", "USERPROFILE"]
    + [name for name, _ in _HOME_BASES]
    + [name for name, _ in _WINDOWS_HOME_BASES]
)
TELEMETRY_ENV = {"DO_NOT_TRACK": "1", "LEAN_CTX_TELEMETRY": "0"}


def _private_dir(path: Path) -> None:
    """Create `path` as a private directory owned by this user, or refuse it."""
    try:
        path.mkdir(mode=0o700, exist_ok=True)
        info = os.lstat(path)
    except OSError as exc:
        raise ConfigurationError("storage_root could not be prepared") from exc
    if not stat.S_ISDIR(info.st_mode):
        raise ConfigurationError("storage_root entries must be real directories")
    if os.name != "nt":
        if info.st_uid != os.getuid():
            raise ConfigurationError("storage_root must be owned by the current user")
        if stat.S_IMODE(info.st_mode) & 0o077:
            try:
                os.chmod(path, 0o700)
            except OSError as exc:
                raise ConfigurationError("storage_root could not be made private") from exc


def validate_storage_root(
    storage_root: Optional[Union[str, "os.PathLike[str]"]],
) -> Optional[str]:
    """Return the absolute storage root, or None when the host chose none."""
    if storage_root is None:
        return None
    if isinstance(storage_root, bytes) or not isinstance(storage_root, (str, os.PathLike)):
        raise ConfigurationError("storage_root must be a path")
    text = os.fspath(storage_root)
    if not isinstance(text, str) or not text or "\x00" in text:
        raise ConfigurationError("storage_root must be a non-empty path")
    root = Path(text).expanduser()
    if not root.is_absolute():
        raise ConfigurationError("storage_root must be an absolute path")
    if not root.parent.is_dir():
        raise ConfigurationError("storage_root's parent directory must exist")
    return str(root)


def validate_telemetry(telemetry: object) -> bool:
    if not isinstance(telemetry, bool):
        raise ConfigurationError("telemetry must be boolean")
    return telemetry


def instance_environment(storage_root: Optional[str], telemetry: bool) -> Dict[str, str]:
    """The variables to add for these options; empty for the defaults.

    Creates the root and its subdirectories (0700) on each call, so a root a
    host removed between runs is recreated rather than resolved elsewhere.
    """
    env: Dict[str, str] = {}
    if storage_root is not None:
        root = Path(storage_root)
        _private_dir(root)
        for name, variable in _STORE_DIRS:
            _private_dir(root / name)
            env[variable] = str(root / name)
        home = root / _HOME
        _private_dir(home)
        env["HOME"] = str(home)
        env["USERPROFILE"] = str(home)
        bases = _HOME_BASES + (_WINDOWS_HOME_BASES if os.name == "nt" else ())
        for variable, parts in bases:
            env[variable] = str(home.joinpath(*parts))
    if not telemetry:
        env.update(TELEMETRY_ENV)
    return env

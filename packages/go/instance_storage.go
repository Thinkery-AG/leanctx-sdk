// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0

package leanctx

// Host-selected storage root and telemetry opt-out for a local instance.
//
// The SDK starts the instance with a minimal, fixed environment. Without a
// storage root the instance resolves its stores from the account's home
// directory, shared by every tenant and project the host serves. A host that
// needs per-tenant or per-project isolation names one directory; the SDK
// derives the instance's four store variables from it and points the home and
// XDG base variables inside it, so the instance has no other place to write.
//
// This is an allowlisted mapping, not an environment passthrough: only the
// names below are ever set, and only from these two options.

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"strings"
)

type storageDir struct{ sub, variable string }

type homeBase struct {
	variable string
	parts    []string
}

// Subdirectory of the storage root -> the instance variable that selects it.
var storageStoreDirs = []storageDir{
	{"config", "LEAN_CTX_CONFIG_DIR"},
	{"data", "LEAN_CTX_DATA_DIR"},
	{"state", "LEAN_CTX_STATE_DIR"},
	{"cache", "LEAN_CTX_CACHE_DIR"},
}

const storageHome = "home"

// Home-relative base directories, so nothing resolved from the home directory
// (XDG defaults, legacy `~/.lean-ctx`, platform data dirs) leaves the root.
var storageHomeBases = []homeBase{
	{"XDG_CONFIG_HOME", []string{".config"}},
	{"XDG_DATA_HOME", []string{".local", "share"}},
	{"XDG_STATE_HOME", []string{".local", "state"}},
	{"XDG_CACHE_HOME", []string{".cache"}},
}

var storageWindowsHomeBases = []homeBase{
	{"APPDATA", []string{"AppData", "Roaming"}},
	{"LOCALAPPDATA", []string{"AppData", "Local"}},
}

// StorageEnvNames lists every variable a storage root may set. Nothing else
// reaches the instance from it.
var StorageEnvNames = []string{
	"LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR",
	"HOME", "USERPROFILE",
	"XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
	"APPDATA", "LOCALAPPDATA",
}

// telemetryOptOutEnv is what DisableTelemetry sets, in this order.
var telemetryOptOutEnv = [][2]string{{"DO_NOT_TRACK", "1"}, {"LEAN_CTX_TELEMETRY", "0"}}

// privateDir creates path as a private directory owned by this user, or
// refuses it.
func privateDir(path string) error {
	if err := os.Mkdir(path, 0o700); err != nil {
		// exist_ok: an existing entry is accepted only when it resolves to a
		// directory; the lstat below then refuses a link to one.
		if !errors.Is(err, fs.ErrExist) {
			return NewConfigurationError("storage_root could not be prepared")
		}
		if info, statErr := os.Stat(path); statErr != nil || !info.IsDir() {
			return NewConfigurationError("storage_root could not be prepared")
		}
	}
	info, err := os.Lstat(path)
	if err != nil {
		return NewConfigurationError("storage_root could not be prepared")
	}
	if !info.Mode().IsDir() {
		return NewConfigurationError("storage_root entries must be real directories")
	}
	if runtime.GOOS != "windows" {
		if !ownedByCurrentUser(info) {
			return NewConfigurationError("storage_root must be owned by the current user")
		}
		if info.Mode().Perm()&0o077 != 0 {
			if err := os.Chmod(path, 0o700); err != nil {
				return NewConfigurationError("storage_root could not be made private")
			}
		}
	}
	return nil
}

// normalizeStoragePath mirrors pathlib's normalisation: repeated separators
// and "." components are dropped, ".." is kept as written.
func normalizeStoragePath(path string) string {
	if runtime.GOOS == "windows" {
		return filepath.Clean(path)
	}
	parts := strings.Split(path, "/")
	kept := make([]string, 0, len(parts))
	for _, part := range parts {
		if part != "" && part != "." {
			kept = append(kept, part)
		}
	}
	prefix := ""
	if strings.HasPrefix(path, "/") {
		prefix = "/"
	}
	joined := prefix + strings.Join(kept, "/")
	if joined == "" {
		return "."
	}
	return joined
}

// validateStorageRoot returns the absolute storage root, or "" when the host
// chose none (an empty StorageRoot).
func validateStorageRoot(storageRoot string) (string, error) {
	if storageRoot == "" {
		return "", nil
	}
	if strings.IndexByte(storageRoot, 0) >= 0 {
		return "", NewConfigurationError("storage_root must be a non-empty path")
	}
	text := storageRoot
	if text == "~" || strings.HasPrefix(text, "~/") || (runtime.GOOS == "windows" && strings.HasPrefix(text, `~\`)) {
		home, err := os.UserHomeDir()
		if err != nil || home == "" {
			return "", NewConfigurationError("storage_root must be an absolute path")
		}
		text = home + text[1:]
	}
	root := normalizeStoragePath(text)
	if !filepath.IsAbs(root) {
		return "", NewConfigurationError("storage_root must be an absolute path")
	}
	parent, err := os.Stat(filepath.Dir(root))
	if err != nil || !parent.IsDir() {
		return "", NewConfigurationError("storage_root's parent directory must exist")
	}
	return root, nil
}

// instanceEnvironment returns the variables to add for these options, in a
// fixed order; empty for the defaults. It creates the root and its
// subdirectories (0700) on each call, so a root a host removed between runs is
// recreated rather than resolved elsewhere.
func instanceEnvironment(storageRoot string, disableTelemetry bool) ([][2]string, error) {
	var env [][2]string
	if storageRoot != "" {
		if err := privateDir(storageRoot); err != nil {
			return nil, err
		}
		for _, store := range storageStoreDirs {
			path := filepath.Join(storageRoot, store.sub)
			if err := privateDir(path); err != nil {
				return nil, err
			}
			env = append(env, [2]string{store.variable, path})
		}
		home := filepath.Join(storageRoot, storageHome)
		if err := privateDir(home); err != nil {
			return nil, err
		}
		env = append(env, [2]string{"HOME", home}, [2]string{"USERPROFILE", home})
		bases := storageHomeBases
		if runtime.GOOS == "windows" {
			bases = append(append([]homeBase(nil), storageHomeBases...), storageWindowsHomeBases...)
		}
		for _, base := range bases {
			env = append(env, [2]string{base.variable, filepath.Join(append([]string{home}, base.parts...)...)})
		}
	}
	if disableTelemetry {
		env = append(env, telemetryOptOutEnv...)
	}
	return env, nil
}

// withInstanceEnvironment applies the storage and telemetry variables to a
// command environment: each one replaces an entry of the same name, so an
// inherited store variable cannot shadow the host's choice. For the defaults
// the environment is returned unchanged.
func withInstanceEnvironment(environment []string, storageRoot string, disableTelemetry bool) ([]string, error) {
	extra, err := instanceEnvironment(storageRoot, disableTelemetry)
	if err != nil || len(extra) == 0 {
		return environment, err
	}
	replaced := make(map[string]bool, len(extra))
	for _, entry := range extra {
		replaced[entry[0]] = true
	}
	result := make([]string, 0, len(environment)+len(extra))
	for _, entry := range environment {
		name, _, _ := strings.Cut(entry, "=")
		if !replaced[name] {
			result = append(result, entry)
		}
	}
	for _, entry := range extra {
		result = append(result, entry[0]+"="+entry[1])
	}
	return result, nil
}

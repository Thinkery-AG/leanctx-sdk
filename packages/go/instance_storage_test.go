// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0

//go:build !windows

package leanctx

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"sort"
	"strings"
	"testing"
	"time"
)

// StorageRoot and DisableTelemetry: what the instance is started with. The
// recorder stand-in prints its environment; the shell adds PWD, SHLVL and _
// on its own, and macOS adds its text-encoding hint to every process.
var shellAddedEnv = map[string]bool{"PWD": true, "SHLVL": true, "_": true, "OLDPWD": true, "__CF_USER_TEXT_ENCODING": true}

func realTempDir(t *testing.T) string {
	t.Helper()
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return root
}

func parseRecordedEnv(t *testing.T, raw []byte) map[string]string {
	t.Helper()
	env := map[string]string{}
	for _, line := range strings.Split(strings.TrimRight(string(raw), "\n"), "\n") {
		name, value, ok := strings.Cut(line, "=")
		if !ok {
			t.Fatalf("unexpected env line %q", line)
		}
		if !shellAddedEnv[name] {
			env[name] = value
		}
	}
	return env
}

func recordedInstanceEnv(t *testing.T, root string, options SubprocessInstanceClientOptions) (map[string]string, error) {
	t.Helper()
	options.InstanceBinary = writeTestExecutable(t, "#!/bin/sh\nexec /usr/bin/env\n")
	options.Timeout = 10 * time.Second
	client, err := NewSubprocessInstanceClient(options)
	if err != nil {
		return nil, err
	}
	raw, err := client.run(context.Background(), "context-view", root, filepath.Join(root, "request.json"))
	if err != nil {
		return nil, err
	}
	return parseRecordedEnv(t, raw), nil
}

func requireConfigurationError(t *testing.T, err error, label string) {
	t.Helper()
	var configuration *ConfigurationError
	if !errors.As(err, &configuration) {
		t.Fatalf("%s: error = %T %v, want ConfigurationError", label, err, err)
	}
}

func TestInstanceStorageDefaultEnvironmentIsUnchanged(t *testing.T) {
	env, err := recordedInstanceEnv(t, realTempDir(t), SubprocessInstanceClientOptions{})
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{"LANG": "C", "LC_ALL": "C", "LEAN_CTX_SESSION_CONTAINMENT": "1", "PYTHONHASHSEED": "0", "TZ": "UTC"}
	if !reflect.DeepEqual(env, want) {
		t.Fatalf("env = %#v", env)
	}
	// And the slice the command is given is the same value, in the same order.
	base := []string{"LC_ALL=C", "LANG=C", "TZ=UTC", "PYTHONHASHSEED=0"}
	got, err := withInstanceEnvironment(append([]string(nil), base...), "", false)
	if err != nil || !reflect.DeepEqual(got, base) {
		t.Fatalf("default environment = %#v, %v", got, err)
	}
}

func TestInstanceStorageRootPlacesEveryStoreInPrivateDirectories(t *testing.T) {
	root := realTempDir(t)
	store := filepath.Join(root, "store")
	env, err := recordedInstanceEnv(t, root, SubprocessInstanceClientOptions{StorageRoot: store, DisableTelemetry: true})
	if err != nil {
		t.Fatal(err)
	}
	home := filepath.Join(store, "home")
	want := map[string]string{
		"LANG": "C", "LC_ALL": "C", "LEAN_CTX_SESSION_CONTAINMENT": "1", "PYTHONHASHSEED": "0", "TZ": "UTC",
		"LEAN_CTX_CONFIG_DIR": filepath.Join(store, "config"),
		"LEAN_CTX_DATA_DIR":   filepath.Join(store, "data"),
		"LEAN_CTX_STATE_DIR":  filepath.Join(store, "state"),
		"LEAN_CTX_CACHE_DIR":  filepath.Join(store, "cache"),
		"HOME":                home,
		"USERPROFILE":         home,
		"XDG_CONFIG_HOME":     filepath.Join(home, ".config"),
		"XDG_DATA_HOME":       filepath.Join(home, ".local", "share"),
		"XDG_STATE_HOME":      filepath.Join(home, ".local", "state"),
		"XDG_CACHE_HOME":      filepath.Join(home, ".cache"),
		"DO_NOT_TRACK":        "1",
		"LEAN_CTX_TELEMETRY":  "0",
	}
	// An allowlist: exactly these names, nothing else from this process.
	if !reflect.DeepEqual(env, want) {
		t.Fatalf("env = %#v", env)
	}
	for _, name := range []string{"LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR", "HOME"} {
		info, err := os.Lstat(env[name])
		if err != nil || !info.IsDir() || info.Mode().Perm() != 0o700 {
			t.Fatalf("%s = %v, %v", name, info, err)
		}
	}
	if info, err := os.Lstat(store); err != nil || info.Mode().Perm() != 0o700 {
		t.Fatalf("store = %v, %v", info, err)
	}
	// An existing root that is too open is made private again.
	if err := os.Chmod(filepath.Join(store, "data"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := recordedInstanceEnv(t, root, SubprocessInstanceClientOptions{StorageRoot: store}); err != nil {
		t.Fatal(err)
	}
	if info, _ := os.Lstat(filepath.Join(store, "data")); info.Mode().Perm() != 0o700 {
		t.Fatalf("data mode = %v", info.Mode())
	}
}

func TestInstanceStorageTelemetryOptOutAloneKeepsTheDefaultStores(t *testing.T) {
	env, err := recordedInstanceEnv(t, realTempDir(t), SubprocessInstanceClientOptions{DisableTelemetry: true})
	if err != nil {
		t.Fatal(err)
	}
	if env["DO_NOT_TRACK"] != "1" || env["LEAN_CTX_TELEMETRY"] != "0" {
		t.Fatalf("env = %#v", env)
	}
	for _, name := range StorageEnvNames {
		if _, ok := env[name]; ok {
			t.Fatalf("%s set without a storage root", name)
		}
	}
}

func TestInstanceStorageInvalidOptionsAreRefused(t *testing.T) {
	root := realTempDir(t)
	for _, value := range []string{"relative/store", "store\x00x", filepath.Join(root, "missing", "store")} {
		_, err := NewSubprocessInstanceClient(SubprocessInstanceClientOptions{StorageRoot: value})
		requireConfigurationError(t, err, value)
		_, err = NewContextSession("t", SessionOptions{ProjectRoot: root, StorageRoot: value})
		requireConfigurationError(t, err, "session "+value)
		_, err = NewAgentContext(root, AgentContextOptions{InstanceBinary: "/nonexistent", StorageRoot: value})
		requireConfigurationError(t, err, "agent "+value)
		_, err = NewAsyncAgentContext(root, AgentContextOptions{StorageRoot: value})
		requireConfigurationError(t, err, "async agent "+value)
	}
	// A parent that is a file is not a directory.
	file := filepath.Join(root, "file")
	if err := os.WriteFile(file, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	_, err := NewSubprocessInstanceClient(SubprocessInstanceClientOptions{StorageRoot: filepath.Join(file, "store")})
	requireConfigurationError(t, err, "file parent")
	// A root that is a file cannot be prepared.
	_, err = recordedInstanceEnv(t, root, SubprocessInstanceClientOptions{StorageRoot: file})
	requireConfigurationError(t, err, "file root")
	// A store directory that is a link elsewhere is refused before the start.
	store := filepath.Join(root, "store")
	if err := os.Mkdir(store, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(root, filepath.Join(store, "data")); err != nil {
		t.Fatal(err)
	}
	_, err = recordedInstanceEnv(t, root, SubprocessInstanceClientOptions{StorageRoot: store})
	requireConfigurationError(t, err, "linked store")
	// The options configure the default client only.
	client, err := NewSubprocessInstanceClient()
	if err != nil {
		t.Fatal(err)
	}
	_, err = NewContextSession("t", SessionOptions{ProjectRoot: root, Instance: client, StorageRoot: store})
	requireConfigurationError(t, err, "session with instance")
	_, err = NewContextSession("t", SessionOptions{ProjectRoot: root, Engine: client, DisableTelemetry: true})
	requireConfigurationError(t, err, "session with engine")
}

func TestInstanceStorageRootIsNormalized(t *testing.T) {
	root := realTempDir(t)
	client, err := NewSubprocessInstanceClient(SubprocessInstanceClientOptions{StorageRoot: root + "//./store/"})
	if err != nil {
		t.Fatal(err)
	}
	if client.StorageRoot != filepath.Join(root, "store") {
		t.Fatalf("storage root = %q", client.StorageRoot)
	}
	home, err := os.UserHomeDir()
	if err != nil {
		t.Skip("no home directory")
	}
	client, err = NewSubprocessInstanceClient(SubprocessInstanceClientOptions{StorageRoot: "~/leanctx-storage-root-test"})
	if err != nil || client.StorageRoot != filepath.Join(home, "leanctx-storage-root-test") {
		t.Fatalf("expanded root = %v, %v", client, err)
	}
}

func TestInstanceStorageAgentContextReplacesInheritedStores(t *testing.T) {
	root := realTempDir(t)
	record := filepath.Join(root, "instance.env")
	binary := writeTestExecutable(t, "#!/bin/sh\n/usr/bin/env > "+shellQuote(record)+"\nexit 3\n")
	t.Setenv("LEAN_CTX_DATA_DIR", filepath.Join(root, "inherited"))
	t.Setenv("DO_NOT_TRACK", "0")
	store := filepath.Join(root, "store")
	_, err := NewAgentContext(root, AgentContextOptions{InstanceBinary: binary, Timeout: 5 * time.Second, StorageRoot: store, DisableTelemetry: true})
	if err == nil {
		t.Fatal("the recorder is not an instance")
	}
	raw, err := os.ReadFile(record)
	if err != nil {
		t.Fatal(err)
	}
	env := parseRecordedEnv(t, raw)
	if env["LEAN_CTX_DATA_DIR"] != filepath.Join(store, "data") || env["HOME"] != filepath.Join(store, "home") || env["DO_NOT_TRACK"] != "1" || env["LEAN_CTX_TELEMETRY"] != "0" {
		t.Fatalf("env = %#v", env)
	}
	// Each name appears once: the host's choice replaces the inherited value.
	count := 0
	for _, line := range strings.Split(string(raw), "\n") {
		if strings.HasPrefix(line, "LEAN_CTX_DATA_DIR=") {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("LEAN_CTX_DATA_DIR appears %d times:\n%s", count, raw)
	}
}

// Real instance, same convention as TestOptionalRealInstanceV1RoundTrip:
// skipped unless LEANCTX_INSTANCE_BIN is set. The test process runs with a
// temporary HOME and XDG dirs, and every file the run leaves must be inside
// the storage root (or the project the source lives in).
func TestOptionalRealInstanceKeepsTheViewAndItsReceiptsInsideTheRoot(t *testing.T) {
	binary := instanceEnv("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN")
	if binary == "" {
		t.Skip("LEANCTX_INSTANCE_BIN is not set")
	}
	accountHome, _ := os.UserHomeDir()
	root := realTempDir(t)
	fakeHome := filepath.Join(root, "process-home")
	for _, dir := range []string{fakeHome, filepath.Join(root, "process-tmp")} {
		if err := os.Mkdir(dir, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("HOME", fakeHome)
	t.Setenv("TMPDIR", filepath.Join(root, "process-tmp"))
	for _, name := range []string{"XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR"} {
		t.Setenv(name, filepath.Join(fakeHome, "inherited-"+strings.ToLower(name)))
	}
	project := filepath.Join(root, "project")
	if err := os.Mkdir(project, 0o700); err != nil {
		t.Fatal(err)
	}
	var nonce [16]byte
	if _, err := rand.Read(nonce[:]); err != nil {
		t.Fatal(err)
	}
	marker := "storage-root " + hex.EncodeToString(nonce[:])
	if err := os.WriteFile(filepath.Join(project, "README.md"), []byte(marker+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	store := filepath.Join(root, "store")
	session, err := NewContextSession("inspect", SessionOptions{ProjectRoot: project, StorageRoot: store, DisableTelemetry: true})
	if err != nil {
		t.Fatal(err)
	}
	session.engine.(*SubprocessInstanceClient).InstanceBinary = binary
	source, err := NewContextSource("README.md", ContextSourceOptions{ProjectRoot: project})
	if err != nil {
		t.Fatal(err)
	}
	view, err := session.Prepare(source)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(view.RequireTextValue(t), marker) {
		t.Fatal("the view does not hold the source text")
	}
	receipt, err := session.Complete(map[string]any{"ok": true}, HostOutcomeCompleted)
	if err != nil || !receipt.Verify() {
		t.Fatalf("receipt = %v, %v", receipt, err)
	}
	// Every file under the temporary tree is in the store or the project.
	var outside, holding []string
	err = filepath.WalkDir(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.IsDir() {
			return nil
		}
		switch {
		case strings.HasPrefix(path, store+string(filepath.Separator)):
			if data, err := os.ReadFile(path); err == nil && bytes.Contains(data, []byte(marker)) {
				holding = append(holding, filepath.Base(path))
			}
		case path == filepath.Join(project, "README.md"):
		default:
			outside = append(outside, path)
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	sort.Strings(outside)
	if len(outside) != 0 {
		t.Fatalf("written outside the storage root: %v", outside)
	}
	if len(holding) == 0 {
		t.Fatal("the view text was not kept under the storage root")
	}
	if entries, err := os.ReadDir(filepath.Join(store, "home")); err != nil || len(entries) != 0 {
		t.Fatalf("store home = %v, %v", entries, err)
	}
	// The same content-addressed view is absent from every default store of
	// the account the instance could have resolved without a root.
	if accountHome != "" {
		for _, base := range []string{".lean-ctx", ".local/share/lean-ctx", "Library/Application Support/lean-ctx"} {
			for _, name := range holding {
				path := filepath.Join(accountHome, base, "engine-interface", "v1", "outputs", name)
				if _, err := os.Lstat(path); err == nil {
					t.Fatalf("view also stored at %s", path)
				}
			}
		}
	}
}

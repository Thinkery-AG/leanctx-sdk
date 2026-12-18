// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
package com.thinkery.leanctx;

import java.io.IOException;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.nio.file.attribute.PosixFileAttributeView;
import java.nio.file.attribute.PosixFileAttributes;
import java.nio.file.attribute.PosixFilePermission;
import java.nio.file.attribute.PosixFilePermissions;
import java.nio.file.attribute.UserPrincipal;
import java.util.EnumSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Host-selected storage root and telemetry opt-out for a local instance.
 *
 * <p>The SDK starts the instance with a minimal, fixed environment. Without a
 * storage root the instance resolves its stores from the account's home
 * directory, shared by every tenant and project the host serves. A host that
 * needs per-tenant or per-project isolation names one directory; the SDK derives
 * the instance's four store variables from it and points the home and XDG base
 * variables inside it, so the instance has no other place to write.
 *
 * <p>This is an allowlisted mapping, not an environment passthrough: only the
 * names in {@link #STORAGE_ENV_NAMES} and {@link #TELEMETRY_ENV} are ever set,
 * and only from these two options. Mirrors the Python SDK's
 * {@code _instance_storage} module.
 */
final class InstanceStorage {
    /** Subdirectory of the storage root and the instance variable that selects it. */
    private static final List<String[]> STORE_DIRS = List.of(
            new String[] {"config", "LEAN_CTX_CONFIG_DIR"},
            new String[] {"data", "LEAN_CTX_DATA_DIR"},
            new String[] {"state", "LEAN_CTX_STATE_DIR"},
            new String[] {"cache", "LEAN_CTX_CACHE_DIR"});
    private static final String HOME = "home";
    /** Home-relative base directories, so nothing resolved from the home directory leaves the root. */
    private static final List<String[]> HOME_BASES = List.of(
            new String[] {"XDG_CONFIG_HOME", ".config"},
            new String[] {"XDG_DATA_HOME", ".local", "share"},
            new String[] {"XDG_STATE_HOME", ".local", "state"},
            new String[] {"XDG_CACHE_HOME", ".cache"});
    private static final List<String[]> WINDOWS_HOME_BASES = List.of(
            new String[] {"APPDATA", "AppData", "Roaming"},
            new String[] {"LOCALAPPDATA", "AppData", "Local"});

    /** Every name a storage root may set. Nothing else reaches the instance from it. */
    static final Set<String> STORAGE_ENV_NAMES = Set.of(
            "LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR",
            "HOME", "USERPROFILE",
            "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
            "APPDATA", "LOCALAPPDATA");
    /** What {@code telemetry = false} sets. */
    static final Map<String, String> TELEMETRY_ENV = Map.of("DO_NOT_TRACK", "1", "LEAN_CTX_TELEMETRY", "0");

    private static final Set<PosixFilePermission> PRIVATE = EnumSet.of(
            PosixFilePermission.OWNER_READ, PosixFilePermission.OWNER_WRITE,
            PosixFilePermission.OWNER_EXECUTE);

    private InstanceStorage() {
    }

    private static boolean windows() {
        return System.getProperty("os.name", "").toLowerCase(java.util.Locale.ROOT).startsWith("windows");
    }

    /** Returns the absolute storage root, or null when the host chose none. */
    static Path validateStorageRoot(String storageRoot) {
        if (storageRoot == null) {
            return null;
        }
        if (storageRoot.isEmpty() || storageRoot.indexOf('\0') >= 0) {
            throw new ConfigurationError("storage_root must be a non-empty path");
        }
        String text = storageRoot;
        if (text.equals("~") || text.startsWith("~/")
                || (windows() && text.startsWith("~\\"))) {
            String home = System.getenv(windows() ? "USERPROFILE" : "HOME");
            if (home == null || home.isEmpty()) {
                home = System.getProperty("user.home");
            }
            text = home + text.substring(1);
        }
        Path root;
        try {
            root = Path.of(text);
        } catch (InvalidPathException exception) {
            throw new ConfigurationError("storage_root must be a path", exception);
        }
        if (!root.isAbsolute()) {
            throw new ConfigurationError("storage_root must be an absolute path");
        }
        Path parent = root.getParent() == null ? root : root.getParent();
        if (!Files.isDirectory(parent)) {
            throw new ConfigurationError("storage_root's parent directory must exist");
        }
        return root;
    }

    /** Returns the absolute storage root, or null when the host chose none. */
    static Path validateStorageRoot(Path storageRoot) {
        return storageRoot == null ? null : validateStorageRoot(storageRoot.toString());
    }

    /** Creates {@code path} as a private directory owned by this user, or refuses it. */
    private static void privateDir(Path path) {
        boolean posix = Files.getFileAttributeView(path.getParent() == null ? path : path.getParent(),
                PosixFileAttributeView.class) != null;
        try {
            try {
                if (posix) {
                    Files.createDirectory(path, PosixFilePermissions.asFileAttribute(PRIVATE));
                } else {
                    Files.createDirectory(path);
                }
            } catch (FileAlreadyExistsException exists) {
                // Like mkdir(exist_ok=True): an existing directory (or a link to one) is fine
                // here; anything else cannot be prepared.
                if (!Files.isDirectory(path)) {
                    throw exists;
                }
            }
        } catch (IOException | UnsupportedOperationException | SecurityException exception) {
            throw new ConfigurationError("storage_root could not be prepared", exception);
        }
        BasicFileAttributes info;
        try {
            info = Files.readAttributes(path, BasicFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        } catch (IOException | SecurityException exception) {
            throw new ConfigurationError("storage_root could not be prepared", exception);
        }
        if (!info.isDirectory() || info.isSymbolicLink()) {
            throw new ConfigurationError("storage_root entries must be real directories");
        }
        if (!posix || windows()) {
            return;
        }
        PosixFileAttributes attributes;
        try {
            attributes = Files.readAttributes(path, PosixFileAttributes.class, LinkOption.NOFOLLOW_LINKS);
        } catch (IOException | UnsupportedOperationException | SecurityException exception) {
            throw new ConfigurationError("storage_root could not be prepared", exception);
        }
        if (!ownedByCurrentUser(path, attributes.owner())) {
            throw new ConfigurationError("storage_root must be owned by the current user");
        }
        Set<PosixFilePermission> permissions = attributes.permissions();
        if (!PRIVATE.containsAll(permissions)) {
            try {
                Files.setPosixFilePermissions(path, PRIVATE);
            } catch (IOException | UnsupportedOperationException | SecurityException exception) {
                throw new ConfigurationError("storage_root could not be made private", exception);
            }
        }
    }

    /** Compares the owner's uid with this process's uid; the name only where uids are unavailable. */
    private static boolean ownedByCurrentUser(Path path, UserPrincipal owner) {
        Long current = currentUid();
        if (current != null) {
            try {
                Object uid = Files.getAttribute(path, "unix:uid", LinkOption.NOFOLLOW_LINKS);
                if (uid instanceof Integer value) {
                    return value.longValue() == current;
                }
            } catch (IOException | UnsupportedOperationException | IllegalArgumentException
                     | SecurityException ignored) {
                // Fall through to the name comparison.
            }
        }
        try {
            UserPrincipal self = path.getFileSystem().getUserPrincipalLookupService()
                    .lookupPrincipalByName(System.getProperty("user.name"));
            return self.equals(owner);
        } catch (IOException | UnsupportedOperationException | SecurityException exception) {
            return false;
        }
    }

    private static Long currentUid() {
        try {
            Class<?> type = Class.forName("com.sun.security.auth.module.UnixSystem");
            Object system = type.getConstructor().newInstance();
            return (Long) type.getMethod("getUid").invoke(system);
        } catch (ReflectiveOperationException | LinkageError | RuntimeException unavailable) {
            return null;
        }
    }

    /**
     * The variables to add for these options; empty for the defaults.
     *
     * <p>Creates the root and its subdirectories (0700) on each call, so a root a
     * host removed between runs is recreated rather than resolved elsewhere.
     */
    static Map<String, String> instanceEnvironment(Path storageRoot, boolean telemetry) {
        Map<String, String> env = new LinkedHashMap<>();
        if (storageRoot != null) {
            privateDir(storageRoot);
            for (String[] entry : STORE_DIRS) {
                Path directory = storageRoot.resolve(entry[0]);
                privateDir(directory);
                env.put(entry[1], directory.toString());
            }
            Path home = storageRoot.resolve(HOME);
            privateDir(home);
            env.put("HOME", home.toString());
            env.put("USERPROFILE", home.toString());
            putBases(env, home, HOME_BASES);
            if (windows()) {
                putBases(env, home, WINDOWS_HOME_BASES);
            }
        }
        if (!telemetry) {
            env.put("DO_NOT_TRACK", TELEMETRY_ENV.get("DO_NOT_TRACK"));
            env.put("LEAN_CTX_TELEMETRY", TELEMETRY_ENV.get("LEAN_CTX_TELEMETRY"));
        }
        return env;
    }

    private static void putBases(Map<String, String> env, Path home, List<String[]> bases) {
        for (String[] entry : bases) {
            Path base = home;
            for (int index = 1; index < entry.length; index++) {
                base = base.resolve(entry[index]);
            }
            env.put(entry[0], base.toString());
        }
    }
}

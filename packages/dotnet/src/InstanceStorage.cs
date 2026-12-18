using System.Runtime.InteropServices;

namespace Thinkery.LeanCtx;

/// <summary>
/// Host options for a local LeanCTX instance: where it keeps its stores and
/// whether it may send telemetry. The defaults leave the instance's
/// environment exactly as without the options.
/// </summary>
/// <remarks>
/// The SDK starts the instance with a minimal, fixed environment. Without a
/// storage root the instance resolves its stores from the account's home
/// directory, shared by every tenant and project the host serves. A host that
/// needs per-tenant or per-project isolation names one directory; the SDK
/// derives the instance's four store variables from it and points the home and
/// XDG base variables inside it, so the instance has no other place to write.
/// This is an allowlisted mapping, not an environment passthrough: only the
/// names in <see cref="StorageEnvironmentNames"/> and
/// <see cref="TelemetryEnvironment"/> are ever set, and only from these options.
/// </remarks>
public sealed record InstanceOptions
{
    private readonly string? storageRoot;

    /// <summary>
    /// Absolute directory the instance keeps every store in (config, data,
    /// state, cache, and a private home), or null for the account's default
    /// locations. A leading <c>~</c> is expanded; the parent must exist. The
    /// root and its subdirectories are created (0700 on Unix) before every
    /// instance start and refused when they are links, not directories, or
    /// (on Unix) owned by another user.
    /// </summary>
    public string? StorageRoot
    {
        get => storageRoot;
        init => storageRoot = InstanceStorage.ValidateStorageRoot(value);
    }

    /// <summary>False sets <c>DO_NOT_TRACK=1</c> and <c>LEAN_CTX_TELEMETRY=0</c> for the instance.</summary>
    public bool Telemetry { get; init; } = true;

    /// <summary>Every name a storage root may set. Nothing else reaches the instance from it.</summary>
    public static IReadOnlySet<string> StorageEnvironmentNames => InstanceStorage.StorageEnvironmentNames;

    /// <summary>The variables <c>Telemetry = false</c> sets.</summary>
    public static IReadOnlyDictionary<string, string> TelemetryEnvironment => InstanceStorage.TelemetryEnvironment;

    internal bool IsDefault => storageRoot is null && Telemetry;
}

/// <summary>Validation and the allowlisted environment mapping of <see cref="InstanceOptions"/>.</summary>
internal static class InstanceStorage
{
    // Subdirectory of the storage root -> the instance variable that selects it.
    private static readonly (string Directory, string Variable)[] StoreDirectories =
    {
        ("config", "LEAN_CTX_CONFIG_DIR"),
        ("data", "LEAN_CTX_DATA_DIR"),
        ("state", "LEAN_CTX_STATE_DIR"),
        ("cache", "LEAN_CTX_CACHE_DIR"),
    };

    private const string HomeDirectory = "home";

    // Home-relative base directories, so nothing resolved from the home directory
    // (XDG defaults, legacy `~/.lean-ctx`, platform data dirs) leaves the root.
    private static readonly (string Variable, string[] Parts)[] HomeBases =
    {
        ("XDG_CONFIG_HOME", new[] { ".config" }),
        ("XDG_DATA_HOME", new[] { ".local", "share" }),
        ("XDG_STATE_HOME", new[] { ".local", "state" }),
        ("XDG_CACHE_HOME", new[] { ".cache" }),
    };

    private static readonly (string Variable, string[] Parts)[] WindowsHomeBases =
    {
        ("APPDATA", new[] { "AppData", "Roaming" }),
        ("LOCALAPPDATA", new[] { "AppData", "Local" }),
    };

    internal static readonly IReadOnlySet<string> StorageEnvironmentNames = new HashSet<string>(
        StoreDirectories.Select(item => item.Variable)
            .Concat(new[] { "HOME", "USERPROFILE" })
            .Concat(HomeBases.Select(item => item.Variable))
            .Concat(WindowsHomeBases.Select(item => item.Variable)),
        StringComparer.Ordinal);

    internal static readonly IReadOnlyDictionary<string, string> TelemetryEnvironment =
        new System.Collections.ObjectModel.ReadOnlyDictionary<string, string>(
            new Dictionary<string, string>(StringComparer.Ordinal)
            {
                ["DO_NOT_TRACK"] = "1",
                ["LEAN_CTX_TELEMETRY"] = "0",
            });

    /// <summary>The absolute storage root, or null when the host chose none.</summary>
    internal static string? ValidateStorageRoot(string? storageRoot)
    {
        if (storageRoot is null)
            return null;
        if (storageRoot.Length == 0 || storageRoot.Contains('\0'))
            throw new ConfigurationError("storage_root must be a non-empty path");
        var root = ExpandUser(storageRoot);
        // As Python's Path: a trailing separator is not part of the name.
        var trimmed = Path.TrimEndingDirectorySeparator(root);
        if (trimmed.Length != 0) root = trimmed;
        if (!Path.IsPathFullyQualified(root))
            throw new ConfigurationError("storage_root must be an absolute path");
        var parent = Path.GetDirectoryName(root);
        if (parent is null || !Directory.Exists(parent))
            throw new ConfigurationError("storage_root's parent directory must exist");
        return root;
    }

    /// <summary>
    /// The variables to add for these options; empty for the defaults. Creates the
    /// root and its subdirectories (0700) on each call, so a root a host removed
    /// between runs is recreated rather than resolved elsewhere.
    /// </summary>
    internal static IReadOnlyList<KeyValuePair<string, string>> Environment(string? storageRoot, bool telemetry)
    {
        var env = new List<KeyValuePair<string, string>>();
        if (storageRoot is not null)
        {
            PrivateDirectory(storageRoot);
            foreach (var (directory, variable) in StoreDirectories)
            {
                var path = Path.Combine(storageRoot, directory);
                PrivateDirectory(path);
                env.Add(new(variable, path));
            }
            var home = Path.Combine(storageRoot, HomeDirectory);
            PrivateDirectory(home);
            env.Add(new("HOME", home));
            env.Add(new("USERPROFILE", home));
            var bases = OperatingSystem.IsWindows() ? HomeBases.Concat(WindowsHomeBases) : HomeBases;
            foreach (var (variable, parts) in bases)
                env.Add(new(variable, Path.Combine(new[] { home }.Concat(parts).ToArray())));
        }
        if (!telemetry)
            env.AddRange(TelemetryEnvironment);
        return env;
    }

    internal static void Apply(IDictionary<string, string?> target, string? storageRoot, bool telemetry)
    {
        foreach (var (name, value) in Environment(storageRoot, telemetry))
            target[name] = value;
    }

    private static string ExpandUser(string path)
    {
        // Python's expanduser for the current user; `~name` stays as written and is
        // then refused as not absolute.
        if (path != "~" && !path.StartsWith("~/", StringComparison.Ordinal) &&
            !(OperatingSystem.IsWindows() && path.StartsWith("~\\", StringComparison.Ordinal)))
            return path;
        var home = System.Environment.GetEnvironmentVariable(OperatingSystem.IsWindows() ? "USERPROFILE" : "HOME");
        if (string.IsNullOrEmpty(home))
            home = System.Environment.GetFolderPath(System.Environment.SpecialFolder.UserProfile);
        if (string.IsNullOrEmpty(home))
            return path;
        return path.Length == 1 ? home : Path.Join(home, path[2..]);
    }

    /// <summary>Create <paramref name="path"/> as a private directory owned by this user, or refuse it.</summary>
    /// <remarks>
    /// Unix: lstat-based like the Python SDK — a real directory (not a link),
    /// owned by the effective user, group/other bits removed. Windows: a real
    /// directory that is not a reparse point (symbolic link or junction); owner
    /// and ACLs are not checked or changed, the directory inherits its parent's ACL.
    /// </remarks>
    private static void PrivateDirectory(string path)
    {
        try
        {
            // Like mkdir without parents: a missing parent is not recreated.
            var parent = Path.GetDirectoryName(Path.TrimEndingDirectorySeparator(path));
            if (parent is null || !Directory.Exists(parent))
                throw new DirectoryNotFoundException(path);
            if (!Directory.Exists(path) && !File.Exists(path) && !IsLink(path))
            {
                if (OperatingSystem.IsWindows())
                    Directory.CreateDirectory(path);
                else
                    Directory.CreateDirectory(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            throw new ConfigurationError("storage_root could not be prepared", error);
        }
        if (OperatingSystem.IsWindows())
        {
            FileAttributes attributes;
            try { attributes = File.GetAttributes(path); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                throw new ConfigurationError("storage_root could not be prepared", error);
            }
            if ((attributes & FileAttributes.Directory) == 0 || (attributes & FileAttributes.ReparsePoint) != 0)
                throw new ConfigurationError("storage_root entries must be real directories");
            return;
        }
        var status = UnixStatus.LStat(path)
            ?? throw new ConfigurationError("storage_root could not be prepared");
        if ((status.Mode & UnixStatus.TypeMask) != UnixStatus.TypeDirectory)
            throw new ConfigurationError("storage_root entries must be real directories");
        if (status.Uid != UnixStatus.EffectiveUid())
            throw new ConfigurationError("storage_root must be owned by the current user");
        if ((status.Mode & 0x3F) != 0)
        {
            try
            {
                File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                throw new ConfigurationError("storage_root could not be made private", error);
            }
        }
    }

    private static bool IsLink(string path)
    {
        try { return new FileInfo(path).LinkTarget is not null; }
        catch (IOException) { return false; }
    }
}

/// <summary>
/// lstat(2) and geteuid(2) through the .NET runtime's own native shim
/// (libSystem.Native, shipped with every .NET runtime on Unix), whose
/// <c>FileStatus</c> starts with <c>Flags, Mode, Uid, Gid</c> as 32-bit fields.
/// Only those leading fields are read; the buffer is oversized for later fields.
/// </summary>
internal static class UnixStatus
{
    internal const int TypeMask = 0xF000;
    internal const int TypeDirectory = 0x4000;

    [StructLayout(LayoutKind.Sequential, Size = 512)]
    private struct FileStatus
    {
        public int Flags;
        public int Mode;
        public uint Uid;
        public uint Gid;
    }

    [DllImport("libSystem.Native", EntryPoint = "SystemNative_LStat", SetLastError = true)]
    private static extern int LStatNative([MarshalAs(UnmanagedType.LPUTF8Str)] string path, out FileStatus output);

    [DllImport("libSystem.Native", EntryPoint = "SystemNative_GetEUid")]
    private static extern uint GetEUidNative();

    internal readonly record struct Status(int Mode, uint Uid);

    internal static Status? LStat(string path) =>
        LStatNative(path, out var status) == 0 ? new Status(status.Mode, status.Uid) : null;

    internal static uint EffectiveUid() => GetEUidNative();
}

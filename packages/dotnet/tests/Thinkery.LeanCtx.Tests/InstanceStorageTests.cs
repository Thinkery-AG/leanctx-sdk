using System.Text;
using System.Text.Json;
using Thinkery.LeanCtx;

/// <summary>
/// StorageRoot and Telemetry: what the instance is started with (the Python
/// SDK's InstanceStorageTests). The recorder is a POSIX Python script; the
/// last case needs a real instance (LEANCTX_INSTANCE_BIN).
/// </summary>
internal static class InstanceStorageTests
{
    private static readonly UnixFileMode Private =
        UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute;

    private static readonly Dictionary<string, string> BaseEnvironment = new(StringComparer.Ordinal)
    {
        ["LANG"] = "C",
        ["LC_ALL"] = "C",
        ["LEAN_CTX_SESSION_CONTAINMENT"] = "1",
        ["PYTHONHASHSEED"] = "0",
        ["TZ"] = "UTC",
    };

    public static void Run()
    {
        InvalidOptionsAreRefused();
        if (OperatingSystem.IsWindows() || Python is null)
        {
            Console.WriteLine("SKIP instance-storage process cases (POSIX recorder needs python3)");
            return;
        }
        DefaultEnvironmentIsUnchanged();
        StorageRootPlacesEveryStoreInPrivateDirectories();
        TelemetryOptOutAloneKeepsTheDefaultStores();
        LinksAndForeignOwnersAreRefusedBeforeTheStart();
        AgentContextStorageRootReplacesInheritedStores();
        RealInstanceWritesNothingOutsideTheRoot();
    }

    /// <summary>
    /// A python3 that adds nothing to the environment it records: macOS's
    /// /usr/bin/python3 is an Xcode shim that sets SDKROOT and friends.
    /// </summary>
    private static readonly string? Python = FindPython();

    private static string? FindPython()
    {
        foreach (var directory in (Environment.GetEnvironmentVariable("PATH") ?? string.Empty)
            .Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
        {
            var candidate = Path.Combine(directory, "python3");
            if (!File.Exists(candidate)) continue;
            var resolved = new FileInfo(candidate).ResolveLinkTarget(true)?.FullName ?? candidate;
            if (OperatingSystem.IsMacOS() && resolved == "/usr/bin/python3") continue;
            return resolved;
        }
        return null;
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
    }

    private static void Refused(Action action, string what)
    {
        try { action(); }
        catch (ConfigurationError) { return; }
        throw new Exception("not refused: " + what);
    }

    private static string Scratch()
    {
        var directory = Path.Combine(Path.GetTempPath(), "leanctx-storage-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(directory);
        return new DirectoryInfo(directory).ResolveLinkTarget(true)?.FullName ?? directory;
    }

    private static void InvalidOptionsAreRefused()
    {
        var root = Scratch();
        try
        {
            foreach (var value in new[] { "relative/store", "", "store\0x", Path.Combine(root, "missing", "store") })
            {
                Refused(() => _ = new InstanceOptions { StorageRoot = value }, "InstanceOptions " + value);
                Refused(() => _ = new SubprocessInstanceClient("lean-ctx") { StorageRoot = value }, "client " + value);
                Refused(() => _ = new ContextSession("t", root) { StorageRoot = value }, "session " + value);
                Refused(() => _ = new AsyncAgentContext(root) { StorageRoot = value }, "async agent " + value);
            }
            // The options configure the default client only, as in the Python SDK.
            var explicitClient = new SubprocessInstanceClient("lean-ctx");
            Refused(() => _ = new ContextSession("t", root, engine: explicitClient)
                { StorageRoot = Path.Combine(root, "store") }, "session with explicit engine");
            Refused(() => _ = new ContextSession("t", root, engine: explicitClient) { Telemetry = false },
                "telemetry with explicit engine");
            var kept = new ContextSession("t", root, engine: explicitClient) { Telemetry = true };
            Require(ReferenceEquals(kept.Instance, explicitClient), "the default options keep the explicit client");

            // A trailing separator is not part of the name; `~` is the user's home.
            Require(new InstanceOptions { StorageRoot = Path.Combine(root, "store") + "/" }.StorageRoot
                == Path.Combine(root, "store"), "trailing separator");
            var home = Environment.GetEnvironmentVariable(OperatingSystem.IsWindows() ? "USERPROFILE" : "HOME");
            if (!string.IsNullOrEmpty(home) && Directory.Exists(home))
                Require(new InstanceOptions { StorageRoot = "~/leanctx-store" }.StorageRoot
                    == Path.Join(home, "leanctx-store"), "~ expands to the home directory");
            // Validation does not create anything; the start does.
            Require(!Directory.Exists(Path.Combine(root, "store")), "validation created the root");
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static string Recorder(string directory, string record) =>
        Script(directory, "env-recorder.py", "#!" + Python + "\nimport json, os, sys\n"
            + "json.dump(dict(os.environ), open(" + JsonSerializer.Serialize(record) + ", 'w'))\n"
            + "sys.exit(3)\n");

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static string Script(string directory, string name, string source)
    {
        var path = Path.Combine(directory, name);
        File.WriteAllText(path, source, new UTF8Encoding(false));
        File.SetUnixFileMode(path, Private);
        return path;
    }

    /// <summary>Starts the recorder once through the client and returns what it saw.</summary>
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static Dictionary<string, string> RecordedEnvironment(string root, Func<string, SubprocessInstanceClient> client)
    {
        var record = Path.Combine(root, "env.json");
        File.Delete(record);
        File.WriteAllText(Path.Combine(root, "README.md"), "fixture\n");
        var instance = client(Recorder(root, record));
        try
        {
            instance.ContextView(new ContextPlan("storage-session", "storage-task", "inspect",
                new ContextSource("README.md", root)));
        }
        catch (InstanceError) { /* the recorder exits non-zero after recording */ }
        var env = JsonSerializer.Deserialize<Dictionary<string, string>>(File.ReadAllText(record))!;
        // macOS adds its text-encoding hint to every process it starts.
        env.Remove("__CF_USER_TEXT_ENCODING");
        return env;
    }

    private static void RequireEnvironment(Dictionary<string, string> expected, Dictionary<string, string> actual)
    {
        var want = string.Join("\n", expected.OrderBy(item => item.Key, StringComparer.Ordinal));
        var got = string.Join("\n", actual.OrderBy(item => item.Key, StringComparer.Ordinal));
        Require(want == got, $"environment differs\nexpected:\n{want}\nactual:\n{got}");
    }

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void DefaultEnvironmentIsUnchanged()
    {
        var root = Scratch();
        try
        {
            RequireEnvironment(BaseEnvironment, RecordedEnvironment(root, binary => new SubprocessInstanceClient(binary, 10)));
            RequireEnvironment(BaseEnvironment, RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { InstanceOptions = new InstanceOptions() }));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void StorageRootPlacesEveryStoreInPrivateDirectories()
    {
        var root = Scratch();
        try
        {
            var store = Path.Combine(root, "store");
            // A pre-existing root with group/other bits is made private.
            Directory.CreateDirectory(store, Private | UnixFileMode.GroupRead | UnixFileMode.GroupExecute
                | UnixFileMode.OtherRead | UnixFileMode.OtherExecute);
            File.SetUnixFileMode(store, Private | UnixFileMode.GroupRead | UnixFileMode.OtherRead);
            var env = RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = store, Telemetry = false });
            var home = Path.Combine(store, "home");
            var expected = new Dictionary<string, string>(BaseEnvironment, StringComparer.Ordinal)
            {
                ["LEAN_CTX_CONFIG_DIR"] = Path.Combine(store, "config"),
                ["LEAN_CTX_DATA_DIR"] = Path.Combine(store, "data"),
                ["LEAN_CTX_STATE_DIR"] = Path.Combine(store, "state"),
                ["LEAN_CTX_CACHE_DIR"] = Path.Combine(store, "cache"),
                ["HOME"] = home,
                ["USERPROFILE"] = home,
                ["XDG_CONFIG_HOME"] = Path.Combine(home, ".config"),
                ["XDG_DATA_HOME"] = Path.Combine(home, ".local", "share"),
                ["XDG_STATE_HOME"] = Path.Combine(home, ".local", "state"),
                ["XDG_CACHE_HOME"] = Path.Combine(home, ".cache"),
                ["DO_NOT_TRACK"] = "1",
                ["LEAN_CTX_TELEMETRY"] = "0",
            };
            RequireEnvironment(expected, env);
            foreach (var path in new[] { store, Path.Combine(store, "config"), Path.Combine(store, "data"),
                Path.Combine(store, "state"), Path.Combine(store, "cache"), home })
                Require(File.GetUnixFileMode(path) == Private, $"{path} is not 0700");
            // Only the allowlisted names: nothing else from this process reaches the instance.
            Require(env.Keys.All(name => BaseEnvironment.ContainsKey(name)
                || InstanceOptions.StorageEnvironmentNames.Contains(name)
                || InstanceOptions.TelemetryEnvironment.ContainsKey(name)), "a name outside the allowlist");

            // A root the host removed between runs is recreated, not resolved elsewhere.
            Directory.Delete(store, recursive: true);
            RecordedEnvironment(root, binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = store });
            Require(Directory.Exists(Path.Combine(store, "data")), "the removed root was not recreated");
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void TelemetryOptOutAloneKeepsTheDefaultStores()
    {
        var root = Scratch();
        try
        {
            var expected = new Dictionary<string, string>(BaseEnvironment, StringComparer.Ordinal)
            {
                ["DO_NOT_TRACK"] = "1",
                ["LEAN_CTX_TELEMETRY"] = "0",
            };
            RequireEnvironment(expected, RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { Telemetry = false }));
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void LinksAndForeignOwnersAreRefusedBeforeTheStart()
    {
        var root = Scratch();
        try
        {
            var record = Path.Combine(root, "env.json");
            var store = Path.Combine(root, "store");
            Directory.CreateDirectory(store);
            // A store directory that is a link elsewhere is refused before the start.
            File.CreateSymbolicLink(Path.Combine(store, "data"), root);
            Refused(() => RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = store }), "linked data dir");
            Require(!File.Exists(record), "the instance was started despite a linked store");
            // The root itself as a link.
            var linked = Path.Combine(root, "linked-store");
            File.CreateSymbolicLink(linked, store);
            Refused(() => RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = linked }), "linked root");
            // A file where a store directory belongs.
            var fileStore = Path.Combine(root, "file-store");
            Directory.CreateDirectory(fileStore);
            File.WriteAllText(Path.Combine(fileStore, "config"), "");
            Refused(() => RecordedEnvironment(root,
                binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = fileStore }), "file as store dir");
            // A directory owned by another user (root-owned /usr) is refused.
            if (UnixStatus.EffectiveUid() != 0 && Directory.Exists("/usr"))
                Refused(() => RecordedEnvironment(root,
                    binary => new SubprocessInstanceClient(binary, 10) { StorageRoot = "/usr" }), "foreign owner");
            Require(!File.Exists(record), "the instance was started despite a refused root");
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }

    private const string Hello =
        "{\"agent_tools_interface_version\":\"1.0.0\",\"allow_exec\":false,\"allow_write\":false," +
        "\"capabilities\":[\"ctx_compose\",\"ctx_glob\",\"ctx_read\",\"ctx_search\",\"ctx_symbol\",\"ctx_tree\"]," +
        "\"engine_version\":\"3.11.0\",\"schema_version\":1,\"transport_version\":1}";

    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void AgentContextStorageRootReplacesInheritedStores()
    {
        var root = Scratch();
        var inherited = Environment.GetEnvironmentVariable("LEAN_CTX_DATA_DIR");
        var inheritedTrack = Environment.GetEnvironmentVariable("DO_NOT_TRACK");
        try
        {
            var record = Path.Combine(root, "instance.env");
            var standIn = Script(root, "stand-in-engine.py", "#!" + Python + "\nimport json, os, sys\n"
                + "json.dump(dict(os.environ), open(" + JsonSerializer.Serialize(record) + ", 'w'))\n"
                + "line = sys.stdin.readline()\n"
                + "sys.stdout.write(json.dumps({'id': json.loads(line)['id'], 'ok': True, 'result': "
                + "json.loads(" + JsonSerializer.Serialize(Hello) + ")}) + '\\n')\nsys.stdout.flush()\n"
                + "line = sys.stdin.readline()\n"
                + "if line:\n"
                + "    sys.stdout.write(json.dumps({'id': json.loads(line)['id'], 'ok': True, 'result': {}}) + '\\n')\n"
                + "    sys.stdout.flush()\n");
            var store = Path.Combine(root, "store");
            Environment.SetEnvironmentVariable("LEAN_CTX_DATA_DIR", Path.Combine(root, "inherited"));
            Environment.SetEnvironmentVariable("DO_NOT_TRACK", "0");

            // Without options the host-selected inherited values still pass (unchanged behaviour).
            var plain = AgentContext.Open(root, engineBinary: standIn, timeout: 10);
            try
            {
                var env = JsonSerializer.Deserialize<Dictionary<string, string>>(File.ReadAllText(record))!;
                Require(env["LEAN_CTX_DATA_DIR"] == Path.Combine(root, "inherited"), "inherited store kept by default");
                Require(!env.ContainsKey("HOME") && !env.ContainsKey("LEAN_CTX_TELEMETRY"), "default adds nothing");
            }
            finally { plain.Close(); }

            var options = new InstanceOptions { StorageRoot = store, Telemetry = false };
            var context = AgentContext.Open(root, null, null, null, standIn, 10, null, options);
            try
            {
                foreach (var check in new[] { "open", "reconnect" })
                {
                    var env = JsonSerializer.Deserialize<Dictionary<string, string>>(File.ReadAllText(record))!;
                    Require(env["LEAN_CTX_DATA_DIR"] == Path.Combine(store, "data"), check + ": data dir");
                    Require(env["HOME"] == Path.Combine(store, "home"), check + ": home");
                    Require(env["DO_NOT_TRACK"] == "1" && env["LEAN_CTX_TELEMETRY"] == "0", check + ": telemetry");
                    if (check == "open")
                    {
                        File.Delete(record);
                        context = context.Reconnect();
                    }
                }
                Require(context.StorageRoot == store && !context.Telemetry, "options are reported");
            }
            finally { context.Close(); }

            File.Delete(record);
            var lazy = new AsyncAgentContext(root, engineBinary: standIn, timeout: 10) { StorageRoot = store, Telemetry = false };
            lazy.OpenAsync().GetAwaiter().GetResult();
            try
            {
                var env = JsonSerializer.Deserialize<Dictionary<string, string>>(File.ReadAllText(record))!;
                Require(env["LEAN_CTX_STATE_DIR"] == Path.Combine(store, "state"), "async: state dir");
                Require(env["LEAN_CTX_TELEMETRY"] == "0", "async: telemetry");
            }
            finally { lazy.DisposeAsync().AsTask().GetAwaiter().GetResult(); }
        }
        finally
        {
            Environment.SetEnvironmentVariable("LEAN_CTX_DATA_DIR", inherited);
            Environment.SetEnvironmentVariable("DO_NOT_TRACK", inheritedTrack);
            Directory.Delete(root, recursive: true);
        }
    }

    private static SortedSet<string> Tree(string directory) =>
        Directory.Exists(directory)
            ? new SortedSet<string>(Directory.EnumerateFileSystemEntries(directory, "*", new EnumerationOptions
                { RecurseSubdirectories = true, AttributesToSkip = 0, IgnoreInaccessible = true })
                .Select(path => Path.GetRelativePath(directory, path)), StringComparer.Ordinal)
            : new SortedSet<string>(StringComparer.Ordinal);

    /// <summary>
    /// A real LeanCTX instance keeps the view and its receipts inside the root
    /// and writes nothing outside it: not into the project beyond the source,
    /// not next to the root, and not into this process's HOME (run the suite
    /// with a temporary HOME to make that check meaningful).
    /// </summary>
    [System.Runtime.Versioning.UnsupportedOSPlatform("windows")]
    private static void RealInstanceWritesNothingOutsideTheRoot()
    {
        var binary = Program.TestEnvironment("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN");
        if (string.IsNullOrEmpty(binary) || !File.Exists(binary))
        {
            Console.WriteLine("SKIP instance-storage real instance (LEANCTX_INSTANCE_BIN unavailable)");
            return;
        }
        var root = Scratch();
        try
        {
            var project = Path.Combine(root, "project");
            Directory.CreateDirectory(project);
            var marker = "storage-root " + Guid.NewGuid().ToString("N");
            File.WriteAllText(Path.Combine(project, "README.md"), marker + "\n", new UTF8Encoding(false));
            var store = Path.Combine(root, "store");
            var home = Environment.GetEnvironmentVariable("HOME") ?? string.Empty;
            var homeBefore = Tree(home);

            var session = new ContextSession("inspect", project) { StorageRoot = store, Telemetry = false };
            Require(((SubprocessInstanceClient)session.Instance).InstanceBinary == binary, "the instance under test");
            var view = session.Prepare(new ContextSource("README.md", project))!;
            Require(view.RequireText().Contains(marker), "the view carries the source");
            Require(session.Complete(new Dictionary<string, object?> { ["ok"] = true }, "completed").Verify(),
                "the receipt verifies");

            var written = Directory.EnumerateFiles(store, "*", SearchOption.AllDirectories).ToList();
            var holding = written.Where(path => Encoding.UTF8.GetString(File.ReadAllBytes(path)).Contains(marker)).ToList();
            Require(holding.Count > 0, "the view text was not kept under the storage root");
            Require(Tree(Path.Combine(store, "home")).Count == 0, "the instance wrote into the private home");
            var outside = Tree(root).Where(path => path != "store"
                && !path.StartsWith("store" + Path.DirectorySeparatorChar, StringComparison.Ordinal)).ToList();
            Require(outside.SequenceEqual(new[] { "project", Path.Combine("project", "README.md") }),
                "written outside the root: " + string.Join(", ", outside));
            var homeAfter = Tree(home);
            homeAfter.ExceptWith(homeBefore);
            Require(homeAfter.Count == 0, "written into HOME: " + string.Join(", ", homeAfter));
            // The same content-addressed view is absent from every default store.
            var names = holding.Select(Path.GetFileName).ToHashSet();
            foreach (var defaultStore in new[] { Path.Combine(home, ".lean-ctx"),
                Path.Combine(home, ".local", "share", "lean-ctx"),
                Path.Combine(home, "Library", "Application Support", "lean-ctx") })
                foreach (var name in names)
                    Require(!File.Exists(Path.Combine(defaultStore, "engine-interface", "v1", "outputs", name!)),
                        "view found in " + defaultStore);
            Console.WriteLine($"instance-storage real instance: {written.Count} file(s) under the root, 0 outside");
        }
        finally
        {
            Directory.Delete(root, recursive: true);
        }
    }
}

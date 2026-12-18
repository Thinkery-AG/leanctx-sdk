using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Thinkery.LeanCtx;

internal static class Program
{
    private static int failures;

    private static void Main()
    {
        Run("constants", ConstantsTest);
        Run("product-golden-hashes", ProductGoldenHashes);
        Run("validation-and-path-jail", ValidationAndPathJail);
        Run("engine-parser-negatives", EngineParserNegatives);
        Run("engine-process-error-codes", EngineProcessErrorCodes);
        Run("agent-permission-negative", AgentPermissionNegative);
        Run("agent-gitlab-source", AgentGitLabSource);
        Run("agent-reconnect-task", AgentReconnectTask);
        Run("agent-protocol-negative", AgentProtocolNegative);
        Run("agent-timeout-negative", AgentTimeoutNegative);
        Run("agent-terminal-conditions", AgentTerminalConditionsTests.Run);
        Run("session-containment", SessionContainmentTests.Run);
        Run("instance-storage", InstanceStorageTests.Run);
        Run("engine-v1-fixture", EngineV1Fixture);
        Run("engine-v1-optional", EngineV1Optional);
        Run("enterprise-http-transport-contract", EnterpriseHttpContractTests.Run);
        Run("gateway-preview", GatewayPreviewTests.Run);
        Run("context-store-preview", ContextStorePreviewTests.Run);
        Run("deprecated-engine-names", DeprecatedNamesTests.Run);
        if (failures != 0)
            throw new Exception($"{failures} test group(s) failed");
        Console.WriteLine("all .NET SDK tests passed");
    }

    /// <summary>Test harness variable; the pre-1.3 name is read when the new one is unset.</summary>
    internal static string? TestEnvironment(string name, string deprecatedName)
    {
        var value = Environment.GetEnvironmentVariable(name);
        return string.IsNullOrEmpty(value) ? Environment.GetEnvironmentVariable(deprecatedName) : value;
    }

    private static void Run(string name, Action action)
    {
        try
        {
            action();
            Console.WriteLine($"PASS {name}");
        }
        catch (Exception error)
        {
            failures++;
            Console.Error.WriteLine($"FAIL {name}: {error}");
        }
    }

    private static void ConstantsTest()
    {
        Equal("1.3.0", Constants.__version__);
        Equal("1.0.0", Constants.ENGINE_INTERFACE_VERSION);
        Equal("1.0.0", Constants.AGENT_TOOLS_INTERFACE_VERSION);
        Equal("3.12.23", Constants.SUPPORTED_AGENT_TOOLS_ENGINE_VERSION);
        Equal(1, Constants.SCHEMA_VERSION);
        Equal(1, Constants.TRANSPORT_VERSION);
    }

    private static void ProductGoldenHashes()
    {
        var source = new ContextSource("fixture/source.txt", "/PROJECT");
        var plan = new ContextPlan("session-fixed", "task-fixed", "inspect", source);
        var text = "fresh synthetic view\n";
        var sourceText = "fresh synthetic source\n";
        var outputDigest = Digest(text);
        var sourceDigest = Digest(sourceText);
        var sourceRef = "source:synthetic-path-sha256:" + new string('a', 64);
        var inputRef = "input:synthetic-request-sha256:" + new string('b', 64);
        var invocationId = "engine-invocation-synthetic";
        var measurements = new List<ContextMeasurement>
        {
            new("input_tokens", "token", "measured", 1),
            new("output_tokens", "token", "measured", 2),
        };
        var receiptLink = new ContextReceiptLink(1, "engine-receipt-synthetic",
            "receipt:sha256:" + new string('d', 64), "sha256:" + new string('d', 64),
            invocationId);
        var invocation = Dict(
            ("schema_version", 1L),
            ("invocation_id", invocationId),
            ("engine", Dict(("engine_id", "lean-ctx-local"), ("engine_version", "3.9.20"))),
            ("operation", Dict(("capability_id", "capability://leanctx/context-optimization"),
                ("capability_version", "1.0.0"))),
            ("input_ref", inputRef),
            ("input_digest", "sha256:" + new string('c', 64)),
            ("source_refs", new List<object?> { inputRef, sourceRef }),
            ("policy_admission", Dict(("policy_ref", "policy:synthetic"), ("decision", "admitted"))));
        var observation = Dict(
            ("schema_version", 1L),
            ("invocation_id", invocationId),
            ("status", "succeeded"),
            ("output_ref", "output:" + outputDigest[7..]),
            ("output_digest", outputDigest),
            ("source_lineage", new List<object?> { inputRef, sourceRef }),
            ("measurements", measurements),
            ("failure", null),
            ("receipt_link", receiptLink));
        var view = new ContextView(source, text, "output:" + outputDigest[7..], outputDigest,
            sourceRef, sourceDigest, inputRef, InstanceStatus.Succeeded, measurements, null,
            receiptLink, invocation, observation);
        var receipt = new ContextReceipt("session-fixed", "task-fixed", plan.PlanId, view,
            HostOutcome.Completed, Integrity.Sealed, usage: Dict(("requests", 1L)));
        var session = new ContextSession("inspect", "/PROJECT", "session-fixed", "task-fixed");
        var actual = new Dictionary<string, string>
        {
            ["ContextSource"] = Fingerprint(source.ToDictionary()),
            ["ContextPlan"] = Fingerprint(plan.ToDictionary()),
            ["ContextView"] = Fingerprint(view.ToDictionary()),
            ["ContextReceipt"] = Fingerprint(receipt.ToDictionary()),
            ["ContextSession"] = Fingerprint(Dict(
                ("session_id", session.SessionId), ("task_id", session.TaskId),
                ("task", session.Task), ("state", "created"))),
        };
        using var fixture = JsonDocument.Parse(File.ReadAllText(Path.Combine(
            AppContext.BaseDirectory, "fixtures", "serialization-sha256.json")));
        foreach (var (name, fingerprint) in actual)
            Equal(fixture.RootElement.GetProperty(name).GetString()!, fingerprint);
        Equal("plan:sha256:25f29db61cbb19986896152ecf2c8b1b60a1187c83a8e4ceefb0b7203542296e",
            new ContextPlan("fixture-session-r1", "fixture-task-r1", "inspect the synthetic fixture", source).PlanId);
    }

    private static void ValidationAndPathJail()
    {
        Throws<ValidationError>(() => new ContextSource("../escape.txt", "/PROJECT"));
        Throws<ValidationError>(() => new ContextSource("fixture\0.txt", "/PROJECT"));
        Throws<ConfigurationError>(() => new SubprocessInstanceClient(timeout: 0.09));
        Throws<ValidationError>(() => new ContextMeasurement("Input", "token", "measured", 1));
        Throws<ValidationError>(() => new ContextReceiptLink(1, "receipt", "bad", "sha256:" + new string('a', 64), "i"));
        Throws<ValidationError>(() => new ExecutionPolicy(allowedEnv: new[] { "PATH" }));
        foreach (var name in new[] { "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "ld_library_path", "dYlD_LiBrArY_PaTh" })
            Throws<ValidationError>(() => new ExecutionPolicy(allowedEnv: new[] { name }));
        Equal("LANG", new ExecutionPolicy(allowedEnv: new[] { "LANG" }).AllowedEnv[0]);
        Throws<ConfigurationError>(() => new AgentContext("/missing-leanctx-root"));
        using var root = new TemporaryDirectory();
        using var outside = new TemporaryDirectory();
        var escape = Path.Combine(root.Path, "escape-link");
        Directory.CreateSymbolicLink(escape, outside.Path);
        True(!AgentContext.IsSafeDirectory(root.Path, escape));
        Equal("{\"\":2,\"𐀀\":1}", WireJson.CanonicalJson(Dict(("𐀀", 1L), ("", 2L))));
        Throws<ValidationError>(() => WireJson.CanonicalBytes(Dict(("value", 1.5))));
    }

    private static void EngineParserNegatives()
    {
        var malformed = Encoding.UTF8.GetBytes("{\"schema_version\":1,\"schema_version\":1}");
        Throws<InstanceProtocolError>(() => SubprocessInstanceClient.ParseForTest(malformed));
        var unknown = "{\"engine_interface_version\":\"1.0.0\",\"invocation\":null,\"observation\":null,\"recovery\":{},\"schema_version\":1,\"transport_version\":1,\"view\":{},\"extra\":1}";
        Throws<InstanceProtocolError>(() => SubprocessInstanceClient.ParseForTest(Encoding.UTF8.GetBytes(unknown)));
    }

    private static void AgentPermissionNegative()
    {
        using var root = new TemporaryDirectory();
        var fake = FakeAgent(root.Path, "good");
        using var context = AgentContext.Open(root.Path, engineBinary: fake);
        var result = context.Read("README.md");
        Equal("ctx_read:ok", result.Text);
        Equal(1L, context.Metrics.ToolCalls);
        Throws<AgentPermissionError>(() => context.Run(new[] { "echo" }));
        Throws<AgentPermissionError>(() => context.Patch(Dict(("path", "x"), ("op", "create"))));
        context.Close();
        if (Directory.EnumerateDirectories(root.Path, ".leanctx-agent-*", SearchOption.TopDirectoryOnly).Any())
            throw new Exception("Agent policy directory was not cleaned");
    }

    private static void AgentReconnectTask()
    {
        using var root = new TemporaryDirectory();
        var binary = FakeAgent(root.Path, "good");
        Throws<ValidationError>(() => AgentContext.Open(root.Path, task: "", engineBinary: binary));
        foreach (var task in new string?[] { null, "investigate authentication" })
        {
            using var original = AgentContext.Open(root.Path, task: task, engineBinary: binary);
            using var reconnected = original.Reconnect();
            Equal(task ?? string.Empty, reconnected.Task);
            Equal("ctx_read:ok", reconnected.Read("README.md").Text);
            Throws<AgentPermissionError>(() => reconnected.Run(new[] { "echo" }));
        }
    }

    private static void AgentGitLabSource()
    {
        var glab = Path.GetFullPath(Path.Combine(Path.GetTempPath(), "glab"));
        var configDir = Path.GetFullPath(Path.Combine(Path.GetTempPath(), "glab-config"));
        var source = new GitLabSource("gitlab.example", 17, "group/project", glab, configDir);
        Throws<ValidationError>(() => new GitLabSource("gitlab.example\n", 17,
            "group/project", glab));
        Throws<ValidationError>(() => new GitLabSource("gitlab.example", 0,
            "group/project", glab));
        Throws<ValidationError>(() => new GitLabSource("gitlab.example", 17,
            "group/project", "glab"));

        using var root = new TemporaryDirectory();
        var ordinary = AgentContext.Open(root.Path, engineBinary: FakeAgent(root.Path, "good"));
        using (ordinary)
        {
            using var policy = JsonDocument.Parse(File.ReadAllText(
                Path.Combine(root.Path, ".observed-policy.json")));
            True(!policy.RootElement.TryGetProperty("selected_gitlab", out _));
        }
        var binary = FakeAgent(root.Path, "gitlab");
        using var selected = AgentContext.OpenWithGitLabSourceAsync(root.Path, source, binary, 5)
            .GetAwaiter().GetResult();
        True(selected.Capabilities.Contains("ctx_provider", StringComparer.Ordinal));
        Equal("gitlab.example", selected.GitLabSource!.Host);
        Equal("ctx_read:ok", selected.Call("ctx_provider", new Dictionary<string, object?>
        {
            ["action"] = "query",
            ["provider"] = "gitlab",
            ["resource"] = "issues",
            ["mode"] = "snapshot",
            ["project"] = 17L,
            ["limit"] = 1L,
        }).Text);
        using var selectedPolicy = JsonDocument.Parse(File.ReadAllText(
            Path.Combine(root.Path, ".observed-policy.json")));
        var gitlab = selectedPolicy.RootElement.GetProperty("selected_gitlab");
        Equal("gitlab.example", gitlab.GetProperty("host").GetString());
        Equal(17, gitlab.GetProperty("project").GetInt64());
        Equal("group/project", gitlab.GetProperty("namespace").GetString());
        Equal(glab, gitlab.GetProperty("glab").GetString());
        Equal(configDir, gitlab.GetProperty("config_dir").GetString());
    }

    private static void AgentProtocolNegative()
    {
        using var root = new TemporaryDirectory();
        var fake = FakeAgent(root.Path, "bad-hello");
        Throws<InstanceProtocolError>(() => AgentContext.Open(root.Path, engineBinary: fake));
        if (Directory.EnumerateDirectories(root.Path, ".leanctx-agent-*", SearchOption.TopDirectoryOnly).Any())
            throw new Exception("startup failure left policy state");
        var oversized = FakeAgent(root.Path, "oversized");
        Throws<InstanceProtocolError>(() => AgentContext.Open(root.Path, engineBinary: oversized));
    }

    private static void AgentTimeoutNegative()
    {
        using var root = new TemporaryDirectory();
        var fake = FakeAgent(root.Path, "hang");
        // This deadline also covers process startup; allow normal launch latency.
        using var context = AgentContext.Open(root.Path, engineBinary: fake, timeout: 2);
        Throws<InstanceTimeout>(() => context.Read("README.md"));
        Throws<InstanceCrashed>(() => context.Read("README.md"));
    }

    private static void EngineV1Fixture()
    {
        if (!File.Exists("/usr/bin/python3"))
        {
            Console.WriteLine("SKIP engine-v1-optional (python3 unavailable)");
            return;
        }
        using var root = new TemporaryDirectory();
        var sourcePath = Path.Combine(root.Path, "source.txt");
        File.WriteAllText(sourcePath, "engine fixture\n");
        var fake = FakeEngine(root.Path);
        var source = new ContextSource("source.txt", root.Path);
        var client = new SubprocessInstanceClient(fake, timeout: 5);
        var view = client.ContextView(new ContextPlan("s", "t", "inspect", source));
        True(view.Verify());
        Throws<InstanceProtocolError>(() => client.Recover(
            root.Path, "../source.txt", view.RecoveryRef!, view.SourceRef, view.SourceDigest));
        var recovered = client.Recover(root.Path, "source.txt", view.RecoveryRef!, view.SourceRef, view.SourceDigest);
        Equal("engine fixture\n", recovered.Text);
    }

    private static void EngineV1Optional()
    {
        var binary = Program.TestEnvironment("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN");
        if (string.IsNullOrEmpty(binary) || !File.Exists(binary))
        {
            Console.WriteLine("SKIP engine-v1-optional (LEANCTX_INSTANCE_BIN unavailable)");
            return;
        }
        using var root = new TemporaryDirectory();
        File.WriteAllText(Path.Combine(root.Path, "source.txt"), "real engine fixture\n");
        var source = new ContextSource("source.txt", root.Path);
        var client = new SubprocessInstanceClient(binary, timeout: 30);
        var view = client.ContextView(new ContextPlan("real-engine", "real-task", "inspect", source));
        True(view.Status is InstanceStatus.Succeeded or InstanceStatus.Degraded);
        True(view.Verify());
        // B16: a real Engine on POSIX starts the one-shot behind its session
        // starter and says so on the first line. (On Windows the Engine answers
        // from a job of its own, which a host job may forbid: not asserted.)
        if (!OperatingSystem.IsWindows())
            Equal(SessionContainment.InstanceStarter, client.LastSessionContainment);
    }

    private static void EngineProcessErrorCodes()
    {
        using var root = new TemporaryDirectory();
        File.WriteAllText(Path.Combine(root.Path, "source.txt"), "source\n");
        var plan = new ContextPlan("error-session", "error-task", "inspect",
            new ContextSource("source.txt", root.Path));
        foreach (var (diagnostic, expected, policy) in new[]
        {
            ("engine: policy_rejected\n", "LeanCTX instance rejected request: policy_rejected", true),
            ("private diagnostic /secret/path\nengine: egress_observation_unavailable\n",
                "LeanCTX instance process failed: egress_observation_unavailable", false),
            ("engine: egress_observation_unavailable /secret/path\n",
                "LeanCTX instance process failed: nonzero_exit_2", false),
            ("private diagnostic /secret/path\n", "LeanCTX instance process failed: nonzero_exit_2", false),
        })
        {
            var path = Path.Combine(root.Path, "error-engine.py");
            File.WriteAllText(path, "#!/usr/bin/python3\nimport sys\nsys.stderr.write(" +
                JsonSerializer.Serialize(diagnostic) + ")\nsys.exit(2)\n", new UTF8Encoding(false));
            SetExecutable(path);
            Exception? failure = null;
            try { new SubprocessInstanceClient(path).ContextView(plan); }
            catch (InstanceError error) { failure = error; }
            True(failure is not null);
            True(policy ? failure is PolicyAdmissionError : failure is InstanceExecutionError);
            Equal(expected, failure!.Message);
        }
    }

    private static string FakeAgent(string root, string behavior)
    {
        var path = Path.Combine(root, "fake-agent.sh");
        string script;
        if (behavior == "oversized")
        {
            script = """
#!/bin/sh
IFS= read -r line
/usr/bin/head -c 16777217 /dev/zero | /usr/bin/tr '\000' x
""";
        }
        else if (behavior == "bad-hello")
        {
            script = """
#!/bin/sh
IFS= read -r line
id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
printf '{"id":"%s","ok":true,"result":{"agent_tools_interface_version":"1.0.0","allow_exec":false,"allow_write":false,"capabilities":[],"engine_version":"3.12.23","schema_version":1,"transport_version":1}}\n' "$id"
while :; do sleep 10; done
""";
        }
        else if (behavior == "hang")
        {
            script = """
#!/bin/sh
IFS= read -r line
printf '{"id":"1","ok":true,"result":{"agent_tools_interface_version":"1.0.0","allow_exec":false,"allow_write":false,"capabilities":["ctx_compose","ctx_glob","ctx_read","ctx_search","ctx_symbol","ctx_tree"],"engine_version":"3.12.23","schema_version":1,"transport_version":1}}\n'
IFS= read -r line
while :; do sleep 10; done
""";
        }
        else if (behavior == "gitlab")
        {
            script = """
#!/bin/sh
policy=''
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--policy-file" ]; then policy="$2"; shift; fi
  shift
done
[ -f "$policy" ] || exit 17
IFS= read -r policy_json < "$policy"
printf '%s\n' "$policy_json" > .observed-policy.json
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"hello"'*) printf '{"id":"%s","ok":true,"result":{"agent_tools_interface_version":"1.0.0","allow_exec":false,"allow_write":false,"capabilities":["ctx_compose","ctx_glob","ctx_provider","ctx_read","ctx_search","ctx_symbol","ctx_tree"],"engine_version":"3.12.23","schema_version":1,"transport_version":1}}\n' "$id" ;;
    *'"op":"close"'*) printf '{"id":"%s","ok":true,"result":{}}\n' "$id"; exit 0 ;;
    *) printf '{"id":"%s","ok":true,"result":{"text":"ctx_read:ok","content_blocks":[],"original_tokens":10,"output_tokens":4,"saved_tokens":6,"mode":null,"changed":false,"shell":null}}\n' "$id" ;;
  esac
done
""";
        }
        else
        {
            script = """
#!/bin/sh
policy=''
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--policy-file" ]; then policy="$2"; shift; fi
  shift
done
[ -f "$policy" ] || exit 17
IFS= read -r policy_json < "$policy"
printf '%s\n' "$policy_json" > .observed-policy.json
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"hello"'*) printf '{"id":"%s","ok":true,"result":{"agent_tools_interface_version":"1.0.0","allow_exec":false,"allow_write":false,"capabilities":["ctx_compose","ctx_glob","ctx_read","ctx_search","ctx_symbol","ctx_tree"],"engine_version":"3.12.23","schema_version":1,"transport_version":1}}\n' "$id" ;;
    *'"op":"close"'*) printf '{"id":"%s","ok":true,"result":{}}\n' "$id"; exit 0 ;;
    *) printf '{"id":"%s","ok":true,"result":{"text":"ctx_read:ok","content_blocks":[],"original_tokens":10,"output_tokens":4,"saved_tokens":6,"mode":null,"changed":false,"shell":null}}\n' "$id" ;;
  esac
done
""";
        }
        File.WriteAllText(path, script, new UTF8Encoding(false));
        SetExecutable(path);
        return path;
    }

    private static string FakeEngine(string root)
    {
        var path = Path.Combine(root, "fake-engine.py");
        var script = """
#!/usr/bin/python3
import hashlib, json, os, sys
args = sys.argv[1:]
op = args[1]
root = args[args.index('--project-root') + 1]
request = json.load(open(args[args.index('--json-file') + 1]))
if op == 'context-view':
    rel = request['path']; text = open(os.path.join(root, rel)).read()
    source_digest = 'sha256:' + hashlib.sha256(text.encode()).hexdigest()
    source_ref = 'source:fixture-' + 'a' * 64
    recovery_ref = 'input:fixture-' + 'b' * 64
    invocation_id = 'engine-invocation-fixture'
    output_digest = 'sha256:' + hashlib.sha256(text.encode()).hexdigest()
    invocation = {'schema_version':1,'invocation_id':invocation_id,'engine':{'engine_id':'lean-ctx-local','engine_version':'3.10.5'},'operation':{'capability_id':'capability://leanctx/context-optimization','capability_version':'1.0.0'},'input_ref':recovery_ref,'input_digest':'sha256:'+'c'*64,'source_refs':[recovery_ref,source_ref],'policy_admission':{'policy_ref':'policy:fixture','decision':'admitted'}}
    receipt = {'schema_version':1,'receipt_id':'engine-receipt-fixture','receipt_ref':'receipt:sha256:'+'d'*64,'receipt_digest':'sha256:'+'d'*64,'invocation_id':invocation_id}
    observation = {'schema_version':1,'invocation_id':invocation_id,'status':'succeeded','output_ref':'output:'+output_digest[7:],'output_digest':output_digest,'source_lineage':[recovery_ref,source_ref],'measurements':[],'failure':None,'receipt_link':receipt}
    response = {'schema_version':1,'transport_version':1,'engine_interface_version':'1.0.0','view':{'text':text,'output_ref':'output:'+output_digest[7:],'output_digest':output_digest},'invocation':invocation,'observation':observation,'recovery':{'recovery_ref':recovery_ref,'source_ref':source_ref,'source_digest':source_digest}}
else:
    text = open(os.path.join(root, request['path'])).read()
    digest = 'sha256:' + hashlib.sha256(text.encode()).hexdigest()
    response = {'schema_version':1,'transport_version':1,'engine_interface_version':'1.0.0','view':{'text':text,'output_ref':'output:'+digest[7:],'output_digest':digest},'invocation':None,'observation':None,'recovery':{'recovery_ref':request['recovery_ref'],'source_ref':request['source_ref'],'source_digest':request['source_digest']}}
print(json.dumps(response, separators=(',',':')))
""";
        File.WriteAllText(path, script, new UTF8Encoding(false));
        SetExecutable(path);
        return path;
    }

    private static Dictionary<string, object?> Dict(params (string Key, object? Value)[] values) =>
        values.ToDictionary(item => item.Key, item => item.Value, StringComparer.Ordinal);

    private static string Digest(string value) =>
        "sha256:" + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(value))).ToLowerInvariant();

    private static string Fingerprint(object value) =>
        WireJson.Sha256Digest(WireJson.CanonicalBytes(value))[7..];

    private static void SetExecutable(string path)
    {
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
    }

    private static void Equal<T>(T expected, T actual)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
            throw new Exception($"expected {expected}, got {actual}");
    }

    private static void True(bool value)
    {
        if (!value) throw new Exception("expected true");
    }

    private static void Throws<T>(Action action) where T : Exception
    {
        try
        {
            action();
        }
        catch (T) { return; }
        catch (Exception error)
        {
            throw new Exception($"expected {typeof(T).Name}, got {error.GetType().Name}: {error}", error);
        }
        throw new Exception($"expected {typeof(T).Name}");
    }

    private sealed class TemporaryDirectory : IDisposable
    {
        public TemporaryDirectory() { Path = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "leanctx-dotnet-" + Guid.NewGuid().ToString("N")); Directory.CreateDirectory(Path); File.WriteAllText(System.IO.Path.Combine(Path, "README.md"), "test\n"); }
        public string Path { get; }
        public void Dispose() { try { Directory.Delete(Path, true); } catch { } }
    }
}

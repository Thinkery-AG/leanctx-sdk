package com.thinkery.leanctx;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Collectors;
import java.util.stream.Stream;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.condition.DisabledOnOs;
import org.junit.jupiter.api.condition.OS;
import org.junit.jupiter.api.io.TempDir;

/**
 * Session containment (Q13): what the SDK asks of the Engine binary and what it
 * reports. Stand-ins follow {@code AgentTerminalConditionsTest}: POSIX shell
 * scripts in a temp root. Nothing here starts a LeanCTX instance except the last
 * test, which needs {@code LEANCTX_INSTANCE_BIN}.
 */
@DisabledOnOs(value = OS.WINDOWS, disabledReason = "POSIX shell stand-in; session containment is requested on POSIX only")
class SessionContainmentTest {
    private static final String ACK = "{\"leanctx_session_containment\":1}";
    private static final String HELLO = "{\"agent_tools_interface_version\":\"1.0.0\",\"allow_exec\":false,"
            + "\"allow_write\":false,\"capabilities\":[\"ctx_compose\",\"ctx_glob\",\"ctx_read\",\"ctx_search\","
            + "\"ctx_symbol\",\"ctx_tree\"],\"engine_version\":\"3.11.0\",\"schema_version\":1,\"transport_version\":1}";

    @TempDir Path root;

    private Path script(String name, String source) throws Exception {
        Path script = root.resolve(name);
        Files.writeString(script, source, StandardCharsets.UTF_8);
        assertEquals(0, new ProcessBuilder("/bin/sh", "-n", script.toString()).start().waitFor(), source);
        assertTrue(script.toFile().setExecutable(true));
        return script;
    }

    /** Answers the hello and one further request (the close); optionally acknowledges first. */
    private Path agentStandIn(boolean acknowledge) throws Exception {
        return script("stand-in-engine.sh", "#!/bin/sh\n"
                + (acknowledge ? "printf '%s\\n' '" + ACK + "'\n" : "")
                + "IFS= read -r line\n"
                + "printf '%s\\n' '{\"id\":\"1\",\"ok\":true,\"result\":" + HELLO + "}'\n"
                + "IFS= read -r line\n"
                + "printf '%s\\n' '{\"id\":\"2\",\"ok\":true,\"result\":{}}'\n");
    }

    private AgentContext open(Path binary) throws Exception {
        return new AgentContext(root.toRealPath().toString(), "containment", new AgentPermissions(),
                new ExecutionPolicy(), binary.toString(), 10.0);
    }

    private static void closeQuietly(AgentContext context) {
        try {
            context.close();
        } catch (RuntimeException ignored) {
            // The subject of these tests is the reported state, not the close.
        }
    }

    @Test
    void agentWithoutAcknowledgementIsUnavailable() throws Exception {
        AgentContext context = open(agentStandIn(false));
        try {
            assertEquals(SessionContainment.UNAVAILABLE, context.sessionContainment());
            assertEquals(6, context.capabilities().size());
        } finally {
            closeQuietly(context);
        }
    }

    @Test
    void agentAcknowledgementIsReportedAndIsNotAResponse() throws Exception {
        AgentContext context = open(agentStandIn(true));
        try {
            assertEquals(SessionContainment.ENGINE_STARTER, context.sessionContainment());
            // The hello that followed the acknowledgement was accepted unchanged.
            assertEquals(6, context.capabilities().size());
            assertEquals("engine-starter", context.sessionContainment().wireName());
        } finally {
            closeQuietly(context);
        }
    }

    @Test
    void oneShotOutputWithoutAcknowledgementIsLeftAlone() {
        byte[] payload = "{\"payload\":\"é\",\"n\":1}\n".getBytes(StandardCharsets.UTF_8);
        assertEquals(0, SessionContainment.ackPrefixLength(payload));
        assertEquals(0, SessionContainment.ackPrefixLength(new byte[0]));
        // The line alone, without its newline, is not a complete acknowledgement.
        assertEquals(0, SessionContainment.ackPrefixLength(ACK.getBytes(StandardCharsets.UTF_8)));
        assertFalse(SessionContainment.isAck(payload));
    }

    @Test
    void oneShotAcknowledgementIsStrippedAndThePayloadIsIdentical() {
        byte[] payload = "{\"payload\":\"é\",\"n\":1}\n".getBytes(StandardCharsets.UTF_8);
        byte[] output = (ACK + "\n" + new String(payload, StandardCharsets.UTF_8)).getBytes(StandardCharsets.UTF_8);
        int prefix = SessionContainment.ackPrefixLength(output);
        assertEquals(ACK.length() + 1, prefix);
        assertArrayEquals(payload, Arrays.copyOfRange(output, prefix, output.length));
        assertTrue(SessionContainment.isAck(ACK.getBytes(StandardCharsets.UTF_8)));
    }

    private ContextPlan plan() throws Exception {
        Files.writeString(root.resolve("README.md"), "fixture\n", StandardCharsets.UTF_8);
        return new ContextPlan("fixture-session", "fixture-task", "inspect",
                new ContextSource("README.md", root));
    }

    private static final String VIEW_TEXT = "fresh synthetic view\n";

    /**
     * A complete, valid {@code context-view} response: the same synthetic
     * values as {@code ProductConformanceTest.serializationFixtureView}, in
     * the wire form {@code EngineProtocol.parseResponse} accepts.
     */
    private static String succeedingResponse() {
        String outputDigest = Protocol.sha256Digest(VIEW_TEXT);
        String outputRef = "output:" + outputDigest.substring("sha256:".length());
        String sourceDigest = Protocol.sha256Digest("fresh synthetic source\n");
        String sourceRef = "source:synthetic-path-sha256:" + "a".repeat(64);
        String inputRef = "input:synthetic-request-sha256:" + "b".repeat(64);
        String refs = "[\"" + inputRef + "\",\"" + sourceRef + "\"]";
        return "{\"schema_version\":" + LeanCtx.SCHEMA_VERSION
                + ",\"transport_version\":" + LeanCtx.TRANSPORT_VERSION
                + ",\"engine_interface_version\":\"" + LeanCtx.ENGINE_INTERFACE_VERSION + "\""
                + ",\"view\":{\"text\":\"fresh synthetic view\\n\",\"output_ref\":\"" + outputRef
                + "\",\"output_digest\":\"" + outputDigest + "\"}"
                + ",\"invocation\":{\"schema_version\":1,\"invocation_id\":\"engine-invocation-synthetic\""
                + ",\"engine\":{\"engine_id\":\"lean-ctx-local\",\"engine_version\":\"3.9.20\"}"
                + ",\"operation\":{\"capability_id\":\"capability://leanctx/context-optimization\""
                + ",\"capability_version\":\"1.0.0\"}"
                + ",\"input_ref\":\"" + inputRef + "\",\"input_digest\":\"sha256:" + "c".repeat(64) + "\""
                + ",\"source_refs\":" + refs
                + ",\"policy_admission\":{\"policy_ref\":\"policy:synthetic\",\"decision\":\"admitted\"}}"
                + ",\"observation\":{\"schema_version\":1,\"invocation_id\":\"engine-invocation-synthetic\""
                + ",\"status\":\"succeeded\",\"output_ref\":\"" + outputRef
                + "\",\"output_digest\":\"" + outputDigest + "\""
                + ",\"source_lineage\":" + refs
                + ",\"measurements\":[{\"name\":\"input_tokens\",\"unit\":\"token\",\"classification\":\"measured\",\"value\":1}"
                + ",{\"name\":\"output_tokens\",\"unit\":\"token\",\"classification\":\"measured\",\"value\":2}]"
                + ",\"failure\":null"
                + ",\"receipt_link\":{\"schema_version\":1,\"receipt_id\":\"engine-receipt-synthetic\""
                + ",\"receipt_ref\":\"receipt:sha256:" + "d".repeat(64) + "\""
                + ",\"receipt_digest\":\"sha256:" + "d".repeat(64) + "\""
                + ",\"invocation_id\":\"engine-invocation-synthetic\"}}"
                + ",\"recovery\":{\"recovery_ref\":\"" + inputRef + "\",\"source_ref\":\"" + sourceRef
                + "\",\"source_digest\":\"" + sourceDigest + "\"}}";
    }

    /** Writes the response from a file, so no JSON passes through shell quoting. */
    private Path succeedingStandIn(boolean acknowledge) throws Exception {
        Path response = root.resolve("response.json");
        Files.writeString(response, succeedingResponse(), StandardCharsets.UTF_8);
        return script(acknowledge ? "one-shot-ack.sh" : "one-shot-plain.sh", "#!/bin/sh\n"
                + (acknowledge ? "printf '%s\\n' '" + ACK + "'\n" : "")
                + "cat '" + response + "'\n");
    }

    /**
     * B16: a successful one-shot run end to end. With and without the
     * acknowledgement the client hands the same payload to the parser — the
     * view verifies against its digest either way — and reports what the
     * first line said.
     */
    @Test
    void oneShotSuccessfulRunStripsAndRecordsTheAcknowledgement() throws Exception {
        ContextPlan plan = plan();

        SubprocessInstanceClient plain = new SubprocessInstanceClient(succeedingStandIn(false), 10.0);
        ContextView unacknowledged = plain.contextView(plan);
        assertEquals(VIEW_TEXT, unacknowledged.text());
        assertEquals(SessionContainment.UNAVAILABLE, plain.lastSessionContainment());

        SubprocessInstanceClient contained = new SubprocessInstanceClient(succeedingStandIn(true), 10.0);
        assertEquals(SessionContainment.UNAVAILABLE, contained.lastSessionContainment());
        ContextView acknowledged = contained.contextView(plan);
        assertEquals(SessionContainment.ENGINE_STARTER, contained.lastSessionContainment());
        assertEquals(VIEW_TEXT, acknowledged.text());
        assertEquals(unacknowledged.outputDigest(), acknowledged.outputDigest());
        assertEquals(Integrity.SEALED.value(), acknowledged.integrityStatus().value());
    }

    @Test
    void oneShotFailedRunStillRecordsTheAcknowledgement() throws Exception {
        Path failing = script("one-shot-engine.sh", "#!/bin/sh\n"
                + "printf '%s\\n' '" + ACK + "'\n"
                + "echo 'engine: nonzero_exit' >&2\n"
                + "exit 3\n");
        SubprocessInstanceClient client = new SubprocessInstanceClient(failing, 10.0);
        assertEquals(SessionContainment.UNAVAILABLE, client.lastSessionContainment());
        ContextPlan plan = plan();
        assertThrows(InstanceError.class, () -> client.contextView(plan));
        assertEquals(SessionContainment.ENGINE_STARTER, client.lastSessionContainment());
    }

    @Test
    void oneShotFailedRunWithoutAcknowledgementStaysUnavailable() throws Exception {
        Path failing = script("one-shot-engine.sh", "#!/bin/sh\n"
                + "echo 'engine: nonzero_exit' >&2\n"
                + "exit 3\n");
        SubprocessInstanceClient client = new SubprocessInstanceClient(failing, 10.0);
        ContextPlan plan = plan();
        assertThrows(InstanceError.class, () -> client.contextView(plan));
        assertEquals(SessionContainment.UNAVAILABLE, client.lastSessionContainment());
    }

    /** Real Engine; skipped without it, as {@code GatewayPreviewTest} does for its variable. */
    @Test
    void realEngineSessionStarterAcknowledges() throws Exception {
        String engine = TestEnv.get(TestEnv.INSTANCE_BIN);
        assumeTrue(engine != null && !engine.isEmpty(), "needs a real LeanCTX instance (LEANCTX_INSTANCE_BIN)");
        Path standIn = agentStandIn(false);
        // The stand-in is started through the real binary's session starter.
        Path wrapper = script("contained-engine.sh", "#!/bin/sh\n"
                + "exec '" + Path.of(engine).toRealPath() + "' __session-starter --ack --watch-parent -- '"
                + standIn + "' \"$@\"\n");
        AgentContext context = open(wrapper);
        try {
            assertEquals(SessionContainment.ENGINE_STARTER, context.sessionContainment());
        } finally {
            closeQuietly(context);
        }
    }

    // ---- storage root and telemetry: what the instance is started with ----

    private static final Set<String> DEFAULT_NAMES =
            Set.of("LANG", "LC_ALL", "LEAN_CTX_SESSION_CONTAINMENT", "PYTHONHASHSEED", "TZ");
    /** Names a POSIX shell or macOS adds to every process it starts; not the SDK's. */
    private static final Set<String> SHELL_NAMES = Set.of("PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING");

    private static Map<String, String> readEnv(Path record) throws Exception {
        Map<String, String> env = new HashMap<>();
        for (String entry : new String(Files.readAllBytes(record), StandardCharsets.UTF_8).split("\0")) {
            int equals = entry.indexOf('=');
            if (equals > 0 && !SHELL_NAMES.contains(entry.substring(0, equals))) {
                env.put(entry.substring(0, equals), entry.substring(equals + 1));
            }
        }
        return env;
    }

    /** Runs one instance operation through a recorder and returns the environment it was given. */
    private Map<String, String> recordedEnv(SubprocessInstanceClient.Builder options) throws Exception {
        Path record = root.resolve("env.record");
        Path recorder = script("env-recorder.sh", "#!/bin/sh\n/usr/bin/env -0 > '" + record + "'\n");
        SubprocessInstanceClient client = options.instanceBinary(recorder).timeout(10.0).build();
        try {
            client.runPayload("context-view", root.toRealPath().toString(), "{}".getBytes(StandardCharsets.UTF_8));
        } catch (InstanceError ignored) {
            // The recorder answers nothing; only what it was started with matters.
        }
        return readEnv(record);
    }

    private Map<String, String> expectedStorage(Path store) {
        Path home = store.resolve("home");
        Map<String, String> expected = new HashMap<>();
        expected.put("LEAN_CTX_CONFIG_DIR", store.resolve("config").toString());
        expected.put("LEAN_CTX_DATA_DIR", store.resolve("data").toString());
        expected.put("LEAN_CTX_STATE_DIR", store.resolve("state").toString());
        expected.put("LEAN_CTX_CACHE_DIR", store.resolve("cache").toString());
        expected.put("HOME", home.toString());
        expected.put("USERPROFILE", home.toString());
        expected.put("XDG_CONFIG_HOME", home.resolve(".config").toString());
        expected.put("XDG_DATA_HOME", home.resolve(".local/share").toString());
        expected.put("XDG_STATE_HOME", home.resolve(".local/state").toString());
        expected.put("XDG_CACHE_HOME", home.resolve(".cache").toString());
        return expected;
    }

    @Test
    void storageDefaultEnvironmentIsUnchanged() throws Exception {
        assertEquals(Map.of("LANG", "C", "LC_ALL", "C", "LEAN_CTX_SESSION_CONTAINMENT", "1",
                "PYTHONHASHSEED", "0", "TZ", "UTC"), recordedEnv(SubprocessInstanceClient.builder()));
    }

    @Test
    void storageRootPlacesEveryStoreInPrivateDirectories() throws Exception {
        Path store = root.toRealPath().resolve("store");
        Map<String, String> env = recordedEnv(SubprocessInstanceClient.builder()
                .storageRoot(store).telemetry(false));
        Map<String, String> expected = expectedStorage(store);
        expected.put("DO_NOT_TRACK", "1");
        expected.put("LEAN_CTX_TELEMETRY", "0");
        expected.putAll(Map.of("LANG", "C", "LC_ALL", "C", "LEAN_CTX_SESSION_CONTAINMENT", "1",
                "PYTHONHASHSEED", "0", "TZ", "UTC"));
        // An allowlist: exactly these names, nothing else from this process.
        assertEquals(expected, env);
        for (String directory : List.of("", "config", "data", "state", "cache", "home")) {
            assertEquals("rwx------", PosixFilePermissions.toString(Files.getPosixFilePermissions(
                    store.resolve(directory), LinkOption.NOFOLLOW_LINKS)), directory);
        }
        Set<String> names = new HashSet<>(env.keySet());
        names.removeAll(DEFAULT_NAMES);
        names.removeAll(InstanceStorage.STORAGE_ENV_NAMES);
        assertEquals(InstanceStorage.TELEMETRY_ENV.keySet(), names);
    }

    @Test
    void storageTelemetryOptOutAloneKeepsTheDefaultStores() throws Exception {
        Map<String, String> env = recordedEnv(SubprocessInstanceClient.builder().telemetry(false));
        assertEquals(Map.of("LANG", "C", "LC_ALL", "C", "LEAN_CTX_SESSION_CONTAINMENT", "1",
                "PYTHONHASHSEED", "0", "TZ", "UTC", "DO_NOT_TRACK", "1", "LEAN_CTX_TELEMETRY", "0"), env);
    }

    @Test
    void storageLooseRootIsMadePrivateAndRecreatedWhenRemoved() throws Exception {
        Path store = root.toRealPath().resolve("store");
        Files.createDirectory(store, PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwxr-xr-x")));
        SubprocessInstanceClient.Builder options = SubprocessInstanceClient.builder().storageRoot(store);
        recordedEnv(options);
        assertEquals("rwx------", PosixFilePermissions.toString(Files.getPosixFilePermissions(store)));
        try (Stream<Path> tree = Files.walk(store)) {
            List<Path> entries = tree.sorted(java.util.Comparator.reverseOrder()).collect(Collectors.toList());
            for (Path entry : entries) {
                Files.delete(entry);
            }
        }
        assertEquals(expectedStorage(store).get("LEAN_CTX_DATA_DIR"), recordedEnv(options).get("LEAN_CTX_DATA_DIR"));
        assertTrue(Files.isDirectory(store.resolve("data")));
    }

    @Test
    void storageInvalidOptionsAreRefused() throws Exception {
        Path real = root.toRealPath();
        for (String invalid : List.of("relative/store", "", real.resolve("missing").resolve("store").toString(),
                real + "/st\0re")) {
            assertThrows(ConfigurationError.class,
                    () -> SubprocessInstanceClient.builder().storageRoot(invalid), invalid);
        }
        for (Path invalid : List.of(Path.of("relative/store"), real.resolve("missing").resolve("store"))) {
            assertThrows(ConfigurationError.class,
                    () -> new SubprocessInstanceClient("lean-ctx", 30.0, invalid, true), invalid.toString());
            assertThrows(ConfigurationError.class, () -> AgentContext.builder(real).storageRoot(invalid).open());
        }
        // A store directory that is a link elsewhere, or a file, is refused before the start.
        Path store = real.resolve("store");
        Files.createDirectory(store);
        Files.createSymbolicLink(store.resolve("data"), real);
        ConfigurationError link = assertThrows(ConfigurationError.class,
                () -> recordedEnv(SubprocessInstanceClient.builder().storageRoot(store)));
        assertEquals("storage_root entries must be real directories", link.getMessage());
        Files.delete(store.resolve("data"));
        Files.writeString(store.resolve("data"), "not a directory");
        ConfigurationError file = assertThrows(ConfigurationError.class,
                () -> recordedEnv(SubprocessInstanceClient.builder().storageRoot(store)));
        assertEquals("storage_root could not be prepared", file.getMessage());
        // The options configure the default client; with an explicit client they are refused.
        for (ContextSession.Builder session : List.of(
                ContextSession.builder("t").instance(new SubprocessInstanceClient()).storageRoot(store),
                ContextSession.builder("t").instance(new SubprocessInstanceClient()).telemetry(false))) {
            assertThrows(ConfigurationError.class, session::build);
        }
    }

    @Test
    void storageContextSessionConfiguresItsDefaultClient() throws Exception {
        Path store = root.toRealPath().resolve("store");
        ContextSession session = ContextSession.builder("t").storageRoot(store).telemetry(false).build();
        SubprocessInstanceClient client = (SubprocessInstanceClient) session.instance();
        assertEquals(store, client.storageRoot());
        assertFalse(client.telemetry());
        SubprocessInstanceClient plain = (SubprocessInstanceClient) new ContextSession("t").instance();
        assertEquals(null, plain.storageRoot());
        assertTrue(plain.telemetry());
    }

    @Test
    void storageAgentContextStartsTheInstanceInsideTheRoot() throws Exception {
        Path record = root.resolve("agent-env.record");
        Path standIn = script("recording-engine.sh", "#!/bin/sh\n"
                + "/usr/bin/env -0 > '" + record + "'\n"
                + "IFS= read -r line\n"
                + "printf '%s\\n' '{\"id\":\"1\",\"ok\":true,\"result\":" + HELLO + "}'\n"
                + "IFS= read -r line\n"
                + "printf '%s\\n' '{\"id\":\"2\",\"ok\":true,\"result\":{}}'\n");
        Path store = root.toRealPath().resolve("store");
        AgentContext context = AgentContext.builder(root.toRealPath()).task("storage")
                .instanceBinary(standIn).timeout(10.0).storageRoot(store).telemetry(false).open();
        try {
            assertEquals(store, context.storageRoot());
        } finally {
            closeQuietly(context);
        }
        Map<String, String> env = readEnv(record);
        Map<String, String> expected = expectedStorage(store);
        expected.put("DO_NOT_TRACK", "1");
        expected.put("LEAN_CTX_TELEMETRY", "0");
        for (Map.Entry<String, String> entry : expected.entrySet()) {
            assertEquals(entry.getValue(), env.get(entry.getKey()), entry.getKey());
        }
        // No execute permission: nothing beyond the fixed names, the inherited
        // store variables (replaced above) and the containment request.
        Set<String> names = new HashSet<>(env.keySet());
        names.removeAll(DEFAULT_NAMES);
        names.removeAll(InstanceStorage.STORAGE_ENV_NAMES);
        names.removeAll(InstanceStorage.TELEMETRY_ENV.keySet());
        assertEquals(Set.of(), names);
    }

    /**
     * Real instance: the view and its receipt are kept under the storage root,
     * the private home stays empty, and the default stores of the account's
     * home hold none of them. Skipped without {@code LEANCTX_INSTANCE_BIN}.
     */
    @Test
    void storageRealInstanceKeepsTheViewAndItsReceiptsInsideTheRoot() throws Exception {
        String engine = TestEnv.get(TestEnv.INSTANCE_BIN);
        assumeTrue(engine != null && !engine.isEmpty(), "needs a real LeanCTX instance (LEANCTX_INSTANCE_BIN)");
        Path real = root.toRealPath();
        Path project = Files.createDirectory(real.resolve("project"));
        String marker = "storage-root " + java.util.UUID.randomUUID();
        Files.writeString(project.resolve("README.md"), marker + "\n", StandardCharsets.UTF_8);
        Path store = real.resolve("store");
        ContextSession session = ContextSession.builder("inspect").projectRoot(project)
                .instance(new SubprocessInstanceClient(Path.of(engine), 60.0, store, false)).build();
        ContextView view = session.prepare(new ContextSource("README.md", project));
        assertTrue(view.requireText().contains(marker));
        assertTrue(session.complete(Map.of("ok", true), HostOutcome.COMPLETED, null).verify());
        List<Path> written;
        try (Stream<Path> tree = Files.walk(store)) {
            written = tree.filter(Files::isRegularFile).collect(Collectors.toList());
        }
        byte[] needle = marker.getBytes(StandardCharsets.UTF_8);
        List<Path> holding = written.stream().filter(path -> contains(path, needle)).collect(Collectors.toList());
        assertFalse(holding.isEmpty(), "the view text was not kept under the storage root");
        try (Stream<Path> home = Files.list(store.resolve("home"))) {
            assertEquals(List.of(), home.collect(Collectors.toList()), "the private home stays empty");
        }
        // Nothing outside the root: the project holds only its file, and the
        // same content-addressed outputs are absent from every default store.
        try (Stream<Path> files = Files.list(project)) {
            assertEquals(List.of(project.resolve("README.md")), files.collect(Collectors.toList()));
        }
        Path home = Path.of(System.getProperty("user.home"));
        for (Path defaults : List.of(home.resolve(".lean-ctx"), home.resolve(".local/share/lean-ctx"),
                home.resolve("Library/Application Support/lean-ctx"))) {
            for (Path held : holding) {
                assertFalse(Files.exists(defaults.resolve("engine-interface/v1/outputs")
                        .resolve(held.getFileName().toString())), defaults.toString());
            }
        }
    }

    private static boolean contains(Path path, byte[] needle) {
        try {
            byte[] bytes = Files.readAllBytes(path);
            outer:
            for (int start = 0; start + needle.length <= bytes.length; start++) {
                for (int index = 0; index < needle.length; index++) {
                    if (bytes[start + index] != needle[index]) {
                        continue outer;
                    }
                }
                return true;
            }
            return false;
        } catch (java.io.IOException exception) {
            throw new java.io.UncheckedIOException(exception);
        }
    }
}

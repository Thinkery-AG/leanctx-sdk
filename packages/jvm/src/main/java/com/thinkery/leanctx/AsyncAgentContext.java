// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
package com.thinkery.leanctx;

import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.function.Supplier;

/** CompletableFuture facade for AgentContext, convenient from Kotlin coroutines. */
@SuppressWarnings("removal")
public final class AsyncAgentContext implements AutoCloseable {
    private final String projectRoot;
    private final String task;
    private final AgentPermissions permissions;
    private final ExecutionPolicy executionPolicy;
    private final String instanceBinary;
    private final double timeout;
    private final GitLabSource gitlabSource;
    private final Path storageRoot;
    private final boolean telemetry;
    private volatile AgentContext context;

    public AsyncAgentContext(String projectRoot) {
        this(projectRoot, "", new AgentPermissions(), new ExecutionPolicy(), "lean-ctx", 30.0, null);
    }

    public AsyncAgentContext(String projectRoot, String task, AgentPermissions permissions,
                             ExecutionPolicy executionPolicy, String instanceBinary,
                             double timeout) {
        this(projectRoot, task, permissions, executionPolicy, instanceBinary, timeout, null);
    }

    public AsyncAgentContext(String projectRoot, String task, AgentPermissions permissions,
                             ExecutionPolicy executionPolicy, String instanceBinary,
                             double timeout, GitLabSource gitlabSource) {
        this(projectRoot, task, permissions, executionPolicy, instanceBinary, timeout, gitlabSource,
                null, true);
    }

    /** See {@link AgentContext#AgentContext(String, String, AgentPermissions, ExecutionPolicy, String, double, GitLabSource, Path, boolean)}. */
    public AsyncAgentContext(String projectRoot, String task, AgentPermissions permissions,
                             ExecutionPolicy executionPolicy, String instanceBinary,
                             double timeout, GitLabSource gitlabSource, Path storageRoot,
                             boolean telemetry) {
        this.storageRoot = InstanceStorage.validateStorageRoot(storageRoot);
        this.telemetry = telemetry;
        this.projectRoot = projectRoot;
        this.task = task;
        this.permissions = permissions;
        this.executionPolicy = executionPolicy;
        this.instanceBinary = instanceBinary;
        this.timeout = timeout;
        this.gitlabSource = gitlabSource;
    }

    public AsyncAgentContext(Path projectRoot, String task, AgentPermissions permissions,
                             ExecutionPolicy executionPolicy, Path instanceBinary,
                             double timeout) {
        this(projectRoot == null ? null : projectRoot.toString(), task, permissions,
                executionPolicy, instanceBinary == null ? null : instanceBinary.toString(), timeout);
    }

    public AsyncAgentContext(Path projectRoot, String task, AgentPermissions permissions,
                             ExecutionPolicy executionPolicy, Path instanceBinary,
                             double timeout, GitLabSource gitlabSource) {
        this(projectRoot == null ? null : projectRoot.toString(), task, permissions,
                executionPolicy, instanceBinary == null ? null : instanceBinary.toString(), timeout,
                gitlabSource);
    }

    public static CompletableFuture<AsyncAgentContext> open(String projectRoot) {
        return new AsyncAgentContext(projectRoot).open();
    }

    public static CompletableFuture<AsyncAgentContext> open(Path projectRoot) {
        return new AsyncAgentContext(projectRoot == null ? null : projectRoot.toString()).open();
    }

    public static CompletableFuture<AsyncAgentContext> open(String projectRoot,
                                                              GitLabSource gitlabSource) {
        return new AsyncAgentContext(projectRoot, "", new AgentPermissions(),
                new ExecutionPolicy(), "lean-ctx", 30.0, gitlabSource).open();
    }

    public static CompletableFuture<AsyncAgentContext> open(Path projectRoot,
                                                              GitLabSource gitlabSource) {
        return open(projectRoot == null ? null : projectRoot.toString(), gitlabSource);
    }

    public CompletableFuture<AsyncAgentContext> open() {
        if (context != null) {
            return CompletableFuture.completedFuture(this);
        }
        return CompletableFuture.supplyAsync(() -> {
            synchronized (this) {
                if (context == null) {
                    context = new AgentContext(projectRoot, task, permissions,
                            executionPolicy, instanceBinary, timeout, gitlabSource, storageRoot, telemetry);
                }
            }
            return this;
        });
    }

    public List<String> capabilities() {
        return current().capabilities();
    }

    public SessionContainment sessionContainment() {
        return current().sessionContainment();
    }

    public GitLabSource gitlabSource() {
        return gitlabSource;
    }

    public AgentMetrics metrics() {
        return current().metrics();
    }

    public CompletableFuture<ToolResult> call(String tool, Map<String, ?> arguments) {
        return current().callAsync(tool, arguments);
    }

    public CompletableFuture<ToolResult> read(String path, ReadMode mode, boolean fresh) {
        return current().readAsync(path, mode, fresh);
    }

    public CompletableFuture<ToolResult> search(String pattern, String path, int maxResults,
                                                String include) {
        return checkedCall(() -> current().callAsync("ctx_search",
                AgentContext.searchArguments(pattern, path, maxResults, include)));
    }

    public CompletableFuture<ToolResult> glob(String pattern, String path, int maxResults) {
        return checkedCall(() -> current().callAsync("ctx_glob",
                AgentContext.globArguments(pattern, path, maxResults)));
    }

    public CompletableFuture<ToolResult> tree(String path, int depth, boolean showHidden) {
        return checkedCall(() -> current().callAsync("ctx_tree",
                AgentContext.treeArguments(path, depth, showHidden)));
    }

    public CompletableFuture<ToolResult> compose(String task, String path) {
        return checkedCall(() -> current().callAsync("ctx_compose",
                AgentContext.composeArguments(task, path)));
    }

    public CompletableFuture<ToolResult> symbol(String name) {
        return checkedCall(() -> current().callAsync("ctx_symbol",
                AgentContext.symbolArguments(name)));
    }

    public CompletableFuture<ToolResult> patch(Map<String, ?> arguments) {
        return checkedCall(() -> current().callAsync("ctx_patch", arguments));
    }

    public CompletableFuture<ToolResult> run(List<String> argv, String cwd,
                                             Map<String, String> env, double timeoutSeconds) {
        return current().runAsync(argv, cwd, env, timeoutSeconds);
    }

    public CompletableFuture<AsyncAgentContext> reconnect() {
        return CompletableFuture.supplyAsync(() -> {
            AgentContext old = current();
            old.close();
            synchronized (this) {
                context = new AgentContext(projectRoot, task, permissions,
                        executionPolicy, instanceBinary, timeout, gitlabSource, storageRoot, telemetry);
            }
            return this;
        });
    }

    public CompletableFuture<Void> cancel() {
        return CompletableFuture.runAsync(() -> {
            AgentContext current = context;
            if (current != null) {
                current.cancel();
            }
        });
    }

    public CompletableFuture<Void> closeAsync() {
        return CompletableFuture.runAsync(this::close);
    }

    @Override
    public void close() {
        AgentContext current = context;
        if (current != null) {
            current.close();
        }
    }

    private CompletableFuture<ToolResult> checkedCall(
            Supplier<CompletableFuture<ToolResult>> operation) {
        try {
            // Return the transport future itself so cancellation reaches the session.
            return operation.get();
        } catch (RuntimeException failure) {
            return CompletableFuture.failedFuture(failure);
        }
    }

    private AgentContext current() {
        AgentContext current = context;
        if (current == null) {
            throw new EngineUnavailable("AsyncAgentContext is not open");
        }
        return current;
    }
}

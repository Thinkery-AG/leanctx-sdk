// SPDX-License-Identifier: LicenseRef-LeanCTX-SDK-Source-1.0
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::agent_io::{
    close_request, hello_request, read_agent_stderr, read_agent_stdout, write_agent_stdin,
    ReaderMessage, WriteJob,
};
use crate::errors::{
    boxed, AgentPermissionError, ConfigurationError, InstanceCrashed, InstanceExecutionError,
    InstanceProtocolError, InstanceTimeout, InstanceUnavailable, SdkResult,
    UnsupportedCapabilityError, ValidationError,
};
use crate::instance_storage::InstanceStorage;
use crate::process::terminate_process_tree;
use crate::protocol::{
    canonical_bytes, contained, existing_directory, json_integer, strict_json_loads,
    MAX_PATH_BYTES, MAX_RESPONSE_BYTES, MAX_TEXT_BYTES,
};

pub const AGENT_TOOLS_INTERFACE_VERSION: &str = "1.0.0";
pub const AGENT_TOOLS_SCHEMA_VERSION: u64 = 1;
pub const AGENT_TOOLS_TRANSPORT_VERSION: u64 = 1;
// Paired with LeanCTX 3.12.23 (the matrix also admits 3.11.0, 3.11.3, 3.11.4, 3.11.5, 3.12.0, 3.12.1, 3.12.2, 3.12.3, 3.12.6 and 3.12.7).
pub const SUPPORTED_AGENT_TOOLS_INSTANCE_VERSION: &str = "3.12.23";
// The (interface, schema, transport, engine) pairs a hello is accepted for: the
// rows of contracts/agent-tools-compatibility-v1.json, mirrored here and held
// equal to it by scripts/check_language_versions.py. A pair that is not a row
// is refused, whatever the instance says about itself.
// agent-tools-compatibility: begin
const ADMITTED_ENGINE_PAIRS: &[(&str, u64, u64, &str)] = &[
    ("1.0.0", 1, 1, "3.11.0"),
    ("1.0.0", 1, 1, "3.11.3"),
    ("1.0.0", 1, 1, "3.11.4"),
    ("1.0.0", 1, 1, "3.11.5"),
    ("1.0.0", 1, 1, "3.12.0"),
    ("1.0.0", 1, 1, "3.12.1"),
    ("1.0.0", 1, 1, "3.12.2"),
    ("1.0.0", 1, 1, "3.12.3"),
    ("1.0.0", 1, 1, "3.12.6"),
    ("1.0.0", 1, 1, "3.12.7"),
    ("1.0.0", 1, 1, "3.12.23"),
];
// agent-tools-compatibility: end
const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const MAX_TASK_BYTES: usize = 16 * 1024;

const READ_TOOLS: &[&str] = &[
    "ctx_compose",
    "ctx_glob",
    "ctx_read",
    "ctx_search",
    "ctx_symbol",
    "ctx_tree",
];
const WRITE_TOOLS: &[&str] = &["ctx_edit", "ctx_fill", "ctx_patch"];
const EXEC_TOOLS: &[&str] = &["ctx_shell"];

fn expected_capabilities(permissions: AgentPermissions, gitlab_selected: bool) -> Vec<String> {
    let mut expected: Vec<String> = READ_TOOLS.iter().map(|value| (*value).to_owned()).collect();
    if permissions.write {
        expected.extend(WRITE_TOOLS.iter().map(|value| (*value).to_owned()));
    }
    if permissions.execute {
        expected.extend(EXEC_TOOLS.iter().map(|value| (*value).to_owned()));
    }
    if gitlab_selected {
        expected.push("ctx_provider".to_owned());
    }
    expected.sort();
    expected
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadMode {
    Auto,
    Full,
    Raw,
    Signatures,
    Map,
    Diff,
    Reference,
    Task,
    Anchored,
}

impl ReadMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Full => "full",
            Self::Raw => "raw",
            Self::Signatures => "signatures",
            Self::Map => "map",
            Self::Diff => "diff",
            Self::Reference => "reference",
            Self::Task => "task",
            Self::Anchored => "anchored",
        }
    }
}

impl std::fmt::Display for ReadMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AgentPermissions {
    write: bool,
    execute: bool,
}

impl AgentPermissions {
    pub fn new(write: bool, execute: bool) -> Self {
        Self { write, execute }
    }

    pub fn read_only() -> Self {
        Self::default()
    }

    pub fn write_only() -> Self {
        Self {
            write: true,
            execute: false,
        }
    }

    pub fn allow_write(self) -> bool {
        self.write
    }

    pub fn allow_execute(self) -> bool {
        self.execute
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionPolicy {
    max_timeout: Duration,
    allowed_executables: Vec<String>,
    allowed_env: Vec<String>,
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            max_timeout: Duration::from_secs(30),
            allowed_executables: Vec::new(),
            allowed_env: Vec::new(),
        }
    }
}

impl ExecutionPolicy {
    pub fn new<I, E, J, V>(
        max_timeout: Duration,
        allowed_executables: I,
        allowed_env: J,
    ) -> SdkResult<Self>
    where
        I: IntoIterator<Item = E>,
        E: AsRef<str>,
        J: IntoIterator<Item = V>,
        V: AsRef<str>,
    {
        validate_timeout(max_timeout, "max_timeout")?;
        let mut executables = Vec::new();
        for executable in allowed_executables {
            let executable = executable.as_ref();
            if !valid_executable_name(executable) {
                return Err(boxed(ValidationError::new(
                    "allowed_executables must contain executable basenames",
                )));
            }
            executables.push(executable.to_owned());
        }
        let mut environment = Vec::new();
        for name in allowed_env {
            let name = name.as_ref();
            if !valid_env_name(name) {
                return Err(boxed(ValidationError::new(
                    "allowed_env must contain environment variable names",
                )));
            }
            environment.push(name.to_owned());
        }
        executables.sort();
        executables.dedup();
        environment.sort();
        environment.dedup();
        Ok(Self {
            max_timeout,
            allowed_executables: executables,
            allowed_env: environment,
        })
    }

    pub fn max_timeout(&self) -> Duration {
        self.max_timeout
    }

    pub fn allowed_executables(&self) -> &[String] {
        &self.allowed_executables
    }

    pub fn allowed_env(&self) -> &[String] {
        &self.allowed_env
    }
}

const GITLAB_MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Host-owned GitLab source selection passed to the instance for this session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabSource {
    host: String,
    project: u64,
    namespace: String,
    glab: PathBuf,
    config_dir: Option<PathBuf>,
}

impl GitLabSource {
    pub fn new(
        host: impl Into<String>,
        project: u64,
        namespace: impl Into<String>,
        glab: impl Into<PathBuf>,
        config_dir: Option<PathBuf>,
    ) -> SdkResult<Self> {
        let host = host.into();
        let namespace = namespace.into();
        let glab = glab.into();
        if project == 0 || project > GITLAB_MAX_SAFE_INTEGER {
            return Err(boxed(ValidationError::new(
                "GitLab project must be a positive safe integer",
            )));
        }
        validate_gitlab_text(&host, "GitLab host")?;
        validate_gitlab_text(&namespace, "GitLab namespace")?;
        validate_gitlab_path(&glab, "glab")?;
        if let Some(path) = config_dir.as_ref() {
            validate_gitlab_path(path, "config_dir")?;
        }
        Ok(Self {
            host,
            project,
            namespace,
            glab,
            config_dir,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn project(&self) -> u64 {
        self.project
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn glab(&self) -> &Path {
        &self.glab
    }

    pub fn config_dir(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    fn policy_value(&self) -> Value {
        let mut object = Map::new();
        object.insert(
            "glab".to_owned(),
            Value::String(self.glab.to_string_lossy().into_owned()),
        );
        object.insert("host".to_owned(), Value::String(self.host.clone()));
        object.insert(
            "namespace".to_owned(),
            Value::String(self.namespace.clone()),
        );
        object.insert("project".to_owned(), Value::from(self.project));
        if let Some(path) = self.config_dir.as_ref() {
            object.insert(
                "config_dir".to_owned(),
                Value::String(path.to_string_lossy().into_owned()),
            );
        }
        Value::Object(object)
    }
}

fn validate_gitlab_text(value: &str, name: &str) -> SdkResult<()> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(boxed(ValidationError::new(format!(
            "{name} must be a non-empty string without control characters"
        ))));
    }
    Ok(())
}

fn validate_gitlab_path(path: &Path, name: &str) -> SdkResult<()> {
    let text = path.to_str().ok_or_else(|| {
        boxed(ValidationError::new(format!(
            "{name} must be a valid absolute path"
        )))
    })?;
    validate_gitlab_text(text, name)?;
    if !path.is_absolute() {
        return Err(boxed(ValidationError::new(format!(
            "{name} must be an absolute path"
        ))));
    }
    Ok(())
}

/// Builder for opening a synchronous or asynchronous Agent Tools context.
#[derive(Clone, Debug)]
pub struct AgentContextBuilder {
    project_root: PathBuf,
    task: String,
    permissions: AgentPermissions,
    execution_policy: ExecutionPolicy,
    instance_binary: Option<PathBuf>,
    timeout: Duration,
    gitlab_source: Option<GitLabSource>,
    storage_root: Option<PathBuf>,
    telemetry: bool,
}

impl AgentContextBuilder {
    pub fn new(project_root: impl AsRef<Path>) -> Self {
        Self {
            project_root: project_root.as_ref().to_owned(),
            task: String::new(),
            permissions: AgentPermissions::default(),
            execution_policy: ExecutionPolicy::default(),
            instance_binary: None,
            timeout: Duration::from_secs(30),
            gitlab_source: None,
            storage_root: None,
            telemetry: true,
        }
    }

    pub fn task(mut self, task: impl Into<String>) -> Self {
        self.task = task.into();
        self
    }

    pub fn permissions(mut self, permissions: AgentPermissions) -> Self {
        self.permissions = permissions;
        self
    }

    pub fn execution_policy(mut self, policy: ExecutionPolicy) -> Self {
        self.execution_policy = policy;
        self
    }

    pub fn instance_binary(mut self, path: impl AsRef<Path>) -> Self {
        self.instance_binary = Some(path.as_ref().to_owned());
        self
    }

    #[deprecated(since = "1.3.0", note = "use instance_binary")]
    pub fn engine_binary(self, path: impl AsRef<Path>) -> Self {
        self.instance_binary(path)
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn gitlab_source(mut self, source: GitLabSource) -> Self {
        self.gitlab_source = Some(source);
        self
    }

    /// Keeps every instance store inside `root`; see
    /// [`crate::SubprocessInstanceClient::with_storage_root`] for the rules.
    /// It is validated by [`Self::open`] and [`Self::open_async`], and it
    /// replaces any `LEAN_CTX_*_DIR` inherited from this process.
    pub fn storage_root(mut self, root: impl AsRef<Path>) -> Self {
        self.storage_root = Some(root.as_ref().to_owned());
        self
    }

    /// `false` starts the instance with `DO_NOT_TRACK=1` and
    /// `LEAN_CTX_TELEMETRY=0`. The default, `true`, adds nothing.
    pub fn telemetry(mut self, telemetry: bool) -> Self {
        self.telemetry = telemetry;
        self
    }

    pub fn open(self) -> SdkResult<AgentContext> {
        let storage = InstanceStorage::new(self.storage_root.as_deref(), self.telemetry)?;
        AgentContext::open_with_gitlab_source_hook(
            self.project_root,
            self.task,
            self.permissions,
            self.execution_policy,
            self.instance_binary,
            self.timeout,
            self.gitlab_source,
            storage,
            |_| {},
        )
    }

    pub async fn open_async(self) -> SdkResult<crate::async_agent::AsyncAgentContext> {
        let storage = InstanceStorage::new(self.storage_root.as_deref(), self.telemetry)?;
        crate::async_agent::AsyncAgentContext::open_with_configuration_and_gitlab_source(
            self.project_root,
            self.task,
            self.permissions,
            self.execution_policy,
            self.instance_binary,
            self.timeout,
            self.gitlab_source,
            storage,
        )
        .await
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolResult {
    tool: String,
    text: String,
    content_blocks: Vec<Value>,
    original_tokens: u64,
    output_tokens: u64,
    saved_tokens: u64,
    mode: Option<String>,
    changed: bool,
    shell: Option<Value>,
}

impl ToolResult {
    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn content_blocks(&self) -> &[Value] {
        &self.content_blocks
    }

    pub fn original_tokens(&self) -> u64 {
        self.original_tokens
    }

    pub fn output_tokens(&self) -> u64 {
        self.output_tokens
    }

    pub fn saved_tokens(&self) -> u64 {
        self.saved_tokens
    }

    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn shell(&self) -> Option<&Value> {
        self.shell.as_ref()
    }

    pub fn saved_ratio(&self) -> f64 {
        if self.original_tokens == 0 {
            0.0
        } else {
            self.saved_tokens.min(self.original_tokens) as f64 / self.original_tokens as f64
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AgentMetrics {
    tool_calls: u64,
    original_tokens: u64,
    output_tokens: u64,
    saved_tokens: u64,
}

impl AgentMetrics {
    pub fn tool_calls(&self) -> u64 {
        self.tool_calls
    }

    pub fn original_tokens(&self) -> u64 {
        self.original_tokens
    }

    pub fn output_tokens(&self) -> u64 {
        self.output_tokens
    }

    pub fn saved_tokens(&self) -> u64 {
        self.saved_tokens
    }

    pub fn saved_ratio(&self) -> f64 {
        if self.original_tokens == 0 {
            0.0
        } else {
            self.saved_tokens.min(self.original_tokens) as f64 / self.original_tokens as f64
        }
    }
}

#[derive(Debug)]
pub struct AgentContext {
    project_root: PathBuf,
    task: String,
    permissions: AgentPermissions,
    execution_policy: ExecutionPolicy,
    instance_binary: PathBuf,
    timeout: Duration,
    gitlab_source: Option<GitLabSource>,
    storage: InstanceStorage,
    capabilities: Vec<String>,
    state: Arc<AgentState>,
}

#[derive(Debug)]
struct AgentState {
    exchange: Mutex<ExchangeState>,
    process: Mutex<Option<Child>>,
    /// Queue to the thread that owns the instance's stdin. The lock guards only
    /// the non-blocking enqueue and the drop; it is never held across pipe I/O.
    writer: Mutex<Option<mpsc::Sender<WriteJob>>>,
    responses: Mutex<mpsc::Receiver<ReaderMessage>>,
    closed: AtomicBool,
    /// State and stored outcome of the one process cleanup.
    cleanup: Mutex<Cleanup>,
    cleanup_done: Condvar,
    stderr: Arc<Mutex<Vec<u8>>>,
    policy_path: Mutex<Option<PathBuf>>,
    /// Set by the stdout reader when the first line was the session
    /// starter's acknowledgement.
    contained: Arc<AtomicBool>,
}

/// How the instance's own process tree is contained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionContainment {
    /// The process the SDK started is the instance's session starter. It runs
    /// the instance in a process group of its own, ends that group when the
    /// instance exits, when the SDK ends the starter or when the SDK's process
    /// is gone, and exits only afterwards.
    EngineStarter,
    /// Reduced containment: the instance binary has no such mode, or the
    /// platform is Windows. The SDK's own process-group handling is all there
    /// is.
    Unavailable,
}

impl SessionContainment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EngineStarter => "engine-starter",
            Self::Unavailable => "unavailable",
        }
    }

    pub(crate) fn from_ack(contained: bool) -> Self {
        if contained {
            Self::EngineStarter
        } else {
            Self::Unavailable
        }
    }
}

/// The one process cleanup of a context: not started, owned by one caller, or
/// finished with its failure message (`None` for a confirmed cleanup).
#[derive(Debug)]
enum Cleanup {
    Idle,
    Running,
    Done(Option<String>),
}

/// How long a caller that does not own the cleanup waits for its outcome.
const CLEANUP_WAIT_BUDGET: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct ExchangeState {
    next_id: u64,
    metrics: AgentMetrics,
}

#[derive(Clone, Debug)]
pub(crate) struct AgentTermination {
    state: Arc<AgentState>,
}

impl AgentTermination {
    pub(crate) fn terminate(&self) -> SdkResult<()> {
        self.state.terminate()
    }
}

impl AgentState {
    /// Removes exactly the policy file and directory this context created.
    /// Idempotent; a path that cannot be removed is kept for the next attempt
    /// and reported instead of passing as a clean termination.
    fn remove_policy(&self) -> SdkResult<()> {
        let mut stored = self.policy_path.lock().map_err(|_| {
            boxed(InstanceExecutionError::new(
                "Agent Tools policy could not be removed",
            ))
        })?;
        let Some(path) = stored.as_ref() else {
            return Ok(());
        };
        remove_policy_path(path);
        if path.exists() || path.parent().is_some_and(Path::exists) {
            return Err(boxed(InstanceExecutionError::new(
                "Agent Tools policy could not be removed",
            )));
        }
        stored.take();
        Ok(())
    }

    fn terminate(&self) -> SdkResult<()> {
        // No call is admitted from here on, whoever ends up owning the cleanup.
        self.closed.store(true, Ordering::Release);
        // Exactly one caller cleans up the process. The cleanup lock guards
        // only the state transition, never the kill or the reap. Parallel and
        // later callers wait for the owner within their own budget and then
        // report its stored outcome: a failed cleanup stays failed for every
        // caller, nobody reports success before it is confirmed, and a caller
        // whose budget runs out gets a typed "still pending" error.
        let unavailable = || {
            boxed(InstanceExecutionError::new(
                "AgentContext cleanup state is unavailable",
            ))
        };
        let mut state = self.cleanup.lock().map_err(|_| unavailable())?;
        if matches!(*state, Cleanup::Idle) {
            *state = Cleanup::Running;
            drop(state);
            // Kill first and independently of the transport: ending the
            // process group closes the pipe's read end, which fails a blocked
            // stdin write. Nothing here waits for a writer, a reader or the
            // exchange lock.
            let result: SdkResult<()> = (|| {
                let mut process = self.process.lock().map_err(|_| {
                    boxed(InstanceExecutionError::new(
                        "AgentContext process could not be terminated",
                    ))
                })?;
                if let Some(mut child) = process.take() {
                    kill_process_tree(&mut child)?;
                }
                Ok(())
            })();
            // Dropping the only sender ends the writer thread, which closes stdin.
            if let Ok(mut writer) = self.writer.lock() {
                writer.take();
            }
            let failure = result.err().map(|error| error.to_string());
            if let Ok(mut state) = self.cleanup.lock() {
                *state = Cleanup::Done(failure);
            }
            self.cleanup_done.notify_all();
        } else {
            let (waited, _) = self
                .cleanup_done
                .wait_timeout_while(state, CLEANUP_WAIT_BUDGET, |state| {
                    matches!(*state, Cleanup::Running)
                })
                .map_err(|_| unavailable())?;
            if matches!(*waited, Cleanup::Running) {
                return Err(boxed(InstanceExecutionError::new(
                    "Agent Tools cleanup is still pending",
                )));
            }
        }
        let failure = match &*self.cleanup.lock().map_err(|_| unavailable())? {
            Cleanup::Done(failure) => failure.clone(),
            Cleanup::Idle | Cleanup::Running => {
                return Err(boxed(InstanceExecutionError::new(
                    "Agent Tools cleanup is still pending",
                )))
            }
        };
        // Policy removal is a plain file operation and is retried per call.
        let policy = self.remove_policy();
        match failure {
            Some(message) => Err(boxed(InstanceExecutionError::new(message))),
            None => policy,
        }
    }
}

impl AgentContext {
    pub fn builder(project_root: impl AsRef<Path>) -> AgentContextBuilder {
        AgentContextBuilder::new(project_root)
    }

    pub fn open(project_root: impl AsRef<Path>) -> SdkResult<Self> {
        Self::open_with_policy(
            project_root,
            "",
            AgentPermissions::default(),
            ExecutionPolicy::default(),
            None,
            Duration::from_secs(30),
        )
    }

    pub fn new(project_root: impl AsRef<Path>) -> SdkResult<Self> {
        Self::open(project_root)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_with_policy(
        project_root: impl AsRef<Path>,
        task: impl AsRef<str>,
        permissions: AgentPermissions,
        execution_policy: ExecutionPolicy,
        instance_binary: Option<PathBuf>,
        timeout: Duration,
    ) -> SdkResult<Self> {
        Self::open_with_policy_and_gitlab_source(
            project_root,
            task,
            permissions,
            execution_policy,
            instance_binary,
            timeout,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_with_policy_and_gitlab_source(
        project_root: impl AsRef<Path>,
        task: impl AsRef<str>,
        permissions: AgentPermissions,
        execution_policy: ExecutionPolicy,
        instance_binary: Option<PathBuf>,
        timeout: Duration,
        gitlab_source: Option<GitLabSource>,
    ) -> SdkResult<Self> {
        Self::open_with_gitlab_source_hook(
            project_root,
            task,
            permissions,
            execution_policy,
            instance_binary,
            timeout,
            gitlab_source,
            InstanceStorage::default(),
            |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_with_gitlab_source_hook<F>(
        project_root: impl AsRef<Path>,
        task: impl AsRef<str>,
        permissions: AgentPermissions,
        execution_policy: ExecutionPolicy,
        instance_binary: Option<PathBuf>,
        timeout: Duration,
        gitlab_source: Option<GitLabSource>,
        storage: InstanceStorage,
        on_spawn: F,
    ) -> SdkResult<Self>
    where
        F: FnOnce(&Self),
    {
        let root = existing_directory(project_root.as_ref())
            .map_err(|_| boxed(ConfigurationError::new("project_root must be a directory")))?;
        let task = task.as_ref();
        if task.len() > MAX_TASK_BYTES || task.contains('\0') {
            return Err(boxed(ValidationError::new("task must be a bounded string")));
        }
        validate_timeout(timeout, "timeout")?;
        if permissions.execute && execution_policy.allowed_executables.is_empty() {
            return Err(boxed(ConfigurationError::new(
                "execute permission requires at least one allowed executable",
            )));
        }
        let binary = resolve_binary(instance_binary.as_deref())?;
        // Prepared before the policy file exists, so a refused root leaves nothing behind.
        let storage_env = storage.environment()?;
        let policy_path = write_policy(&permissions, &execution_policy, gitlab_source.as_ref())?;
        let mut command = Command::new(&binary);
        command
            .arg("engine")
            .arg("tool-session")
            .arg("--project-root")
            .arg(&root)
            .arg("--policy-file")
            .arg(&policy_path)
            .current_dir(&root)
            .env_clear()
            .env("LANG", "C")
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env("PYTHONHASHSEED", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Host-selected instance stores/privacy only; shell execution keeps its own policy.
        for name in [
            "LEAN_CTX_CONFIG_DIR",
            "LEAN_CTX_DATA_DIR",
            "LEAN_CTX_STATE_DIR",
            "LEAN_CTX_CACHE_DIR",
            "DO_NOT_TRACK",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        // Executable resolution needs a search path; forward it only under the execute permission.
        if permissions.execute {
            for name in ["PATH", "TMPDIR", "TEMP", "TMP"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
        }
        // An explicit storage root or telemetry opt-out replaces the inherited
        // store variables above: a fixed allowlist, empty for the defaults.
        for (name, value) in storage_env {
            command.env(name, value);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        // Ask the instance to contain its session: on Unix it runs as its own
        // session starter, on Windows it joins a kill-on-close job. An instance
        // without the mode ignores the variable and acknowledges nothing.
        command.env(crate::agent_io::SESSION_CONTAINMENT_ENV, "1");
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                remove_policy_path(&policy_path);
                return Err(boxed(InstanceUnavailable::new(
                    "Agent Tools instance could not be started",
                )));
            }
        };
        let stdout = child.stdout.take().ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools stdout is unavailable",
            ))
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools stderr is unavailable",
            ))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools stdin is unavailable",
            ))
        })?;
        let (sender, receiver) = mpsc::channel();
        let contained = Arc::new(AtomicBool::new(false));
        let contained_by_reader = Arc::clone(&contained);
        thread::spawn(move || {
            read_agent_stdout(stdout, sender, MAX_RESPONSE_BYTES, contained_by_reader);
        });
        let stderr_store = Arc::new(Mutex::new(Vec::new()));
        let stderr_target = Arc::clone(&stderr_store);
        thread::spawn(move || read_agent_stderr(stderr, stderr_target, MAX_STDERR_BYTES));
        let (writer, write_jobs) = mpsc::channel();
        thread::spawn(move || write_agent_stdin(stdin, write_jobs));
        let state = Arc::new(AgentState {
            exchange: Mutex::new(ExchangeState {
                next_id: 0,
                metrics: AgentMetrics::default(),
            }),
            process: Mutex::new(Some(child)),
            writer: Mutex::new(Some(writer)),
            responses: Mutex::new(receiver),
            closed: AtomicBool::new(false),
            cleanup: Mutex::new(Cleanup::Idle),
            cleanup_done: Condvar::new(),
            stderr: stderr_store,
            policy_path: Mutex::new(Some(policy_path)),
            contained,
        });
        let mut context = Self {
            project_root: root,
            task: task.to_owned(),
            permissions,
            execution_policy,
            instance_binary: binary,
            timeout,
            gitlab_source,
            storage,
            capabilities: Vec::new(),
            state,
        };
        on_spawn(&context);
        let hello = context.exchange(
            hello_request(
                AGENT_TOOLS_INTERFACE_VERSION,
                AGENT_TOOLS_SCHEMA_VERSION,
                AGENT_TOOLS_TRANSPORT_VERSION,
            ),
            timeout,
            false,
        );
        let hello = match hello {
            Ok(value) => value,
            Err(error) => {
                context.terminate()?;
                return Err(error);
            }
        };
        let capabilities = match context.accept_hello(&hello) {
            Ok(value) => value,
            Err(error) => {
                context.terminate()?;
                return Err(error);
            }
        };
        context.capabilities = capabilities;
        context.state.remove_policy()?;
        Ok(context)
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    pub fn permissions(&self) -> AgentPermissions {
        self.permissions
    }

    pub fn execution_policy(&self) -> &ExecutionPolicy {
        &self.execution_policy
    }

    pub fn instance_binary(&self) -> &Path {
        &self.instance_binary
    }

    #[deprecated(since = "1.3.0", note = "use instance_binary")]
    pub fn engine_binary(&self) -> &Path {
        self.instance_binary()
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn gitlab_source(&self) -> Option<&GitLabSource> {
        self.gitlab_source.as_ref()
    }

    /// The validated storage root, or `None` for the account's default stores.
    pub fn storage_root(&self) -> Option<&Path> {
        self.storage.root()
    }

    /// Whether the instance may send telemetry.
    pub fn telemetry(&self) -> bool {
        self.storage.telemetry()
    }

    pub(crate) fn storage(&self) -> &InstanceStorage {
        &self.storage
    }

    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// How the instance's process tree is contained. Final once the context is
    /// open: the acknowledgement precedes the instance's first response.
    pub fn session_containment(&self) -> SessionContainment {
        SessionContainment::from_ack(self.state.contained.load(Ordering::Acquire))
    }

    pub(crate) fn termination_handle(&self) -> AgentTermination {
        AgentTermination {
            state: Arc::clone(&self.state),
        }
    }

    pub fn metrics(&self) -> AgentMetrics {
        self.state
            .exchange
            .lock()
            .map(|state| state.metrics)
            .unwrap_or_default()
    }

    pub fn call(&self, tool: &str, arguments: Value) -> SdkResult<ToolResult> {
        if tool.is_empty() {
            return Err(boxed(ValidationError::new(
                "tool must be a non-empty string",
            )));
        }
        if EXEC_TOOLS.contains(&tool) {
            return Err(boxed(AgentPermissionError::new(
                "execution tools must use run()",
            )));
        }
        if WRITE_TOOLS.contains(&tool) && !self.permissions.write {
            return Err(boxed(AgentPermissionError::new(
                "write permission is disabled",
            )));
        }
        self.call_tool(tool, arguments, self.timeout)
    }

    pub fn call_no_args(&self, tool: &str) -> SdkResult<ToolResult> {
        self.call(tool, Value::Object(Map::new()))
    }

    pub fn read(
        &self,
        path: impl AsRef<str>,
        mode: ReadMode,
        fresh: bool,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        arguments.insert("mode".to_owned(), Value::String(mode.to_string()));
        arguments.insert("fresh".to_owned(), Value::Bool(fresh));
        self.call_tool("ctx_read", Value::Object(arguments), self.timeout)
    }

    pub fn read_auto(&self, path: impl AsRef<str>) -> SdkResult<ToolResult> {
        self.read(path, ReadMode::Auto, false)
    }

    pub fn search(
        &self,
        pattern: impl AsRef<str>,
        path: impl AsRef<str>,
        max_results: u64,
        include: Option<String>,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        arguments.insert(
            "pattern".to_owned(),
            Value::String(pattern.as_ref().to_owned()),
        );
        arguments.insert("max_results".to_owned(), Value::from(max_results));
        if let Some(include) = include {
            arguments.insert("include".to_owned(), Value::String(include));
        }
        self.call_tool("ctx_search", Value::Object(arguments), self.timeout)
    }

    pub fn glob(
        &self,
        pattern: impl AsRef<str>,
        path: impl AsRef<str>,
        max_results: u64,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        arguments.insert(
            "pattern".to_owned(),
            Value::String(pattern.as_ref().to_owned()),
        );
        arguments.insert("max_results".to_owned(), Value::from(max_results));
        self.call_tool("ctx_glob", Value::Object(arguments), self.timeout)
    }

    pub fn tree(
        &self,
        path: impl AsRef<str>,
        depth: u64,
        show_hidden: bool,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        arguments.insert("depth".to_owned(), Value::from(depth));
        arguments.insert("show_hidden".to_owned(), Value::Bool(show_hidden));
        self.call_tool("ctx_tree", Value::Object(arguments), self.timeout)
    }

    pub fn compose(&self, task: impl AsRef<str>, path: impl AsRef<str>) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        arguments.insert("task".to_owned(), Value::String(task.as_ref().to_owned()));
        self.call_tool("ctx_compose", Value::Object(arguments), self.timeout)
    }

    pub fn symbol(&self, name: impl AsRef<str>) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert("name".to_owned(), Value::String(name.as_ref().to_owned()));
        self.call_tool("ctx_symbol", Value::Object(arguments), self.timeout)
    }

    pub fn patch(
        &self,
        path: impl AsRef<str>,
        operation: impl AsRef<str>,
        arguments: Value,
    ) -> SdkResult<ToolResult> {
        if !self.permissions.write {
            return Err(boxed(AgentPermissionError::new(
                "write permission is disabled",
            )));
        }
        let mut request = arguments
            .as_object()
            .cloned()
            .ok_or_else(|| boxed(ValidationError::new("arguments must be a JSON object")))?;
        request.insert("path".to_owned(), Value::String(path.as_ref().to_owned()));
        request.insert(
            "op".to_owned(),
            Value::String(operation.as_ref().to_owned()),
        );
        self.call_tool("ctx_patch", Value::Object(request), self.timeout)
    }

    pub fn create_file(
        &self,
        path: impl AsRef<str>,
        text: impl AsRef<str>,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert(
            "new_text".to_owned(),
            Value::String(text.as_ref().to_owned()),
        );
        self.patch(path, "create", Value::Object(arguments))
    }

    pub fn replace_unique(
        &self,
        path: impl AsRef<str>,
        old_text: impl AsRef<str>,
        new_text: impl AsRef<str>,
    ) -> SdkResult<ToolResult> {
        let mut arguments = Map::new();
        arguments.insert(
            "old_text".to_owned(),
            Value::String(old_text.as_ref().to_owned()),
        );
        arguments.insert(
            "new_text".to_owned(),
            Value::String(new_text.as_ref().to_owned()),
        );
        self.patch(path, "replace_unique", Value::Object(arguments))
    }

    pub fn run<I, S>(&self, argv: I) -> SdkResult<ToolResult>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.run_with_options(argv, Path::new("."), &Map::new(), None)
    }

    pub fn run_with_options<I, S>(
        &self,
        argv: I,
        cwd: impl AsRef<Path>,
        env: &Map<String, Value>,
        timeout: Option<Duration>,
    ) -> SdkResult<ToolResult>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if !self.permissions.execute {
            return Err(boxed(AgentPermissionError::new(
                "execute permission is disabled",
            )));
        }
        let argv: Vec<String> = argv
            .into_iter()
            .map(|value| value.as_ref().to_owned())
            .collect();
        if argv.is_empty() || argv.iter().any(String::is_empty) {
            return Err(boxed(ValidationError::new(
                "argv must be a non-empty sequence of strings",
            )));
        }
        let executable = &argv[0];
        if !valid_executable_name(executable)
            || !self
                .execution_policy
                .allowed_executables
                .iter()
                .any(|value| value == executable)
        {
            return Err(boxed(AgentPermissionError::new(format!(
                "executable is not allowed: {executable}"
            ))));
        }
        let selected_timeout = timeout.unwrap_or(self.execution_policy.max_timeout);
        validate_timeout(selected_timeout, "timeout")?;
        if selected_timeout > self.execution_policy.max_timeout {
            return Err(boxed(ValidationError::new(
                "timeout exceeds ExecutionPolicy",
            )));
        }
        let cwd = safe_cwd(&self.project_root, cwd.as_ref())?;
        let mut encoded_env = Map::new();
        for (key, value) in env {
            let value = value
                .as_str()
                .ok_or_else(|| boxed(ValidationError::new("env must be a string mapping")))?;
            if !self
                .execution_policy
                .allowed_env
                .iter()
                .any(|name| name == key)
            {
                return Err(boxed(AgentPermissionError::new(format!(
                    "environment variable is not allowed: {key}"
                ))));
            }
            if value.contains('\0') {
                return Err(boxed(ValidationError::new(
                    "environment variable contains NUL",
                )));
            }
            encoded_env.insert(key.clone(), Value::String(value.to_owned()));
        }
        let mut arguments = Map::new();
        arguments.insert(
            "argv".to_owned(),
            Value::Array(argv.into_iter().map(Value::String).collect()),
        );
        arguments.insert("cwd".to_owned(), Value::String(cwd));
        arguments.insert("env".to_owned(), Value::Object(encoded_env));
        arguments.insert(
            "timeout_ms".to_owned(),
            Value::from(selected_timeout.as_millis() as u64),
        );
        let response_timeout = self
            .timeout
            .max(selected_timeout.saturating_add(Duration::from_secs(2)));
        self.call_tool("ctx_shell", Value::Object(arguments), response_timeout)
    }

    pub fn close(&self) -> SdkResult<()> {
        if self.state.closed.load(Ordering::Acquire) {
            return self.terminate();
        }
        let _ = self.exchange(close_request(), self.timeout, true);
        self.terminate()
    }

    pub fn cancel(&self) -> SdkResult<()> {
        self.terminate()
    }

    pub fn reconnect(&self) -> SdkResult<Self> {
        self.close()?;
        Self::open_with_gitlab_source_hook(
            &self.project_root,
            &self.task,
            self.permissions,
            self.execution_policy.clone(),
            Some(self.instance_binary.clone()),
            self.timeout,
            self.gitlab_source.clone(),
            self.storage.clone(),
            |_| {},
        )
    }

    fn call_tool(&self, tool: &str, arguments: Value, timeout: Duration) -> SdkResult<ToolResult> {
        if !self.capabilities.iter().any(|value| value == tool) {
            return Err(boxed(UnsupportedCapabilityError::new(format!(
                "LeanCTX instance did not negotiate capability: {tool}"
            ))));
        }
        if !arguments.is_object() {
            return Err(boxed(ValidationError::new(
                "arguments must be a JSON object",
            )));
        }
        if canonical_bytes(&arguments).map_err(boxed)?.len() > MAX_REQUEST_BYTES {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools request exceeds its bound",
            )));
        }
        let mut request = Map::new();
        request.insert("op".to_owned(), Value::String("call".to_owned()));
        request.insert("tool".to_owned(), Value::String(tool.to_owned()));
        request.insert("arguments".to_owned(), arguments);
        let result = self.exchange(Value::Object(request), timeout, false)?;
        let parsed = match parse_tool_result(tool, &result) {
            Ok(parsed) => parsed,
            Err(error) => {
                // A well-formed envelope with an invalid result is a protocol
                // violation: the session ends before the typed error returns.
                self.terminate()?;
                return Err(error);
            }
        };
        if let Ok(mut state) = self.state.exchange.lock() {
            state.metrics.tool_calls = state.metrics.tool_calls.saturating_add(1);
            state.metrics.original_tokens = state
                .metrics
                .original_tokens
                .saturating_add(parsed.original_tokens);
            state.metrics.output_tokens = state
                .metrics
                .output_tokens
                .saturating_add(parsed.output_tokens);
            state.metrics.saved_tokens = state
                .metrics
                .saved_tokens
                .saturating_add(parsed.saved_tokens);
        }
        Ok(parsed)
    }

    fn exchange(&self, request: Value, timeout: Duration, allow_closed: bool) -> SdkResult<Value> {
        if !allow_closed && self.state.closed.load(Ordering::Acquire) {
            return Err(boxed(InstanceCrashed::new("AgentContext is closed")));
        }
        let mut exchange = self
            .state
            .exchange
            .lock()
            .map_err(|_| boxed(InstanceCrashed::new("AgentContext state is poisoned")))?;
        if !allow_closed && self.state.closed.load(Ordering::Acquire) {
            return Err(boxed(InstanceCrashed::new("AgentContext is closed")));
        }
        exchange.next_id = exchange.next_id.saturating_add(1);
        let id = exchange.next_id.to_string();
        let mut envelope = request
            .as_object()
            .cloned()
            .ok_or_else(|| boxed(ValidationError::new("Agent Tools request is not an object")))?;
        envelope.insert("id".to_owned(), Value::String(id.clone()));
        let encoded = canonical_bytes(&Value::Object(envelope))
            .map_err(boxed)?
            .into_iter()
            .chain(std::iter::once(b'\n'))
            .collect::<Vec<_>>();
        if encoded.len() > MAX_REQUEST_BYTES {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools request exceeds its bound",
            )));
        }
        // One deadline covers the request write and the response. The write
        // runs on the thread that owns stdin, so an instance that stopped
        // reading can neither outlive the deadline nor block termination.
        let deadline = Instant::now() + timeout;
        let (written, write_result) = mpsc::channel();
        let queued = {
            let writer = self
                .state
                .writer
                .lock()
                .map_err(|_| boxed(InstanceCrashed::new("AgentContext stdin is poisoned")))?;
            let Some(sender) = writer.as_ref() else {
                return Err(boxed(InstanceCrashed::new("Agent Tools instance exited")));
            };
            sender
                .send(WriteJob {
                    bytes: encoded,
                    done: written,
                })
                .is_ok()
        };
        let write_outcome = if queued {
            write_result.recv_timeout(timeout)
        } else {
            Err(mpsc::RecvTimeoutError::Disconnected)
        };
        match write_outcome {
            Ok(Ok(())) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                drop(exchange);
                self.terminate()?;
                return Err(boxed(InstanceTimeout::new(
                    "Agent Tools request exceeded its deadline",
                )));
            }
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.terminate()?;
                return Err(boxed(InstanceCrashed::new(self.crash_message())));
            }
        }
        let message = self
            .state
            .responses
            .lock()
            .map_err(|_| {
                boxed(InstanceCrashed::new(
                    "AgentContext response state is poisoned",
                ))
            })?
            .recv_timeout(deadline.saturating_duration_since(Instant::now()));
        let raw = match message {
            Ok(ReaderMessage::Line(raw)) => raw,
            Ok(ReaderMessage::Overflow) => {
                drop(exchange);
                self.protocol_failure("Agent Tools response exceeds its bound")?;
                unreachable!();
            }
            Ok(ReaderMessage::End) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                // A closed stdout is terminal even when the instance or one of
                // its descendants is still running: end the whole tree.
                drop(exchange);
                let message = self.crash_message();
                self.terminate()?;
                return Err(boxed(InstanceCrashed::new(message)));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                drop(exchange);
                self.terminate()?;
                return Err(boxed(InstanceTimeout::new(
                    "Agent Tools response exceeded its deadline",
                )));
            }
        };
        let response = match strict_json_loads(&raw, "Agent Tools response") {
            Ok(value) => value,
            Err(_) => {
                drop(exchange);
                self.protocol_failure("Agent Tools response is invalid JSON")?;
                unreachable!();
            }
        };
        let Some(response_object) = response.as_object() else {
            drop(exchange);
            self.protocol_failure("Agent Tools response envelope is invalid")?;
            unreachable!();
        };
        if response_object.get("id").and_then(Value::as_str) != Some(id.as_str())
            || response_object.get("ok").and_then(Value::as_bool).is_none()
        {
            drop(exchange);
            self.protocol_failure("Agent Tools response envelope is invalid")?;
            unreachable!();
        }
        let ok = response_object
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if ok {
            if response_object.len() != 3
                || !response_object.contains_key("result")
                || !response_object["result"].is_object()
            {
                drop(exchange);
                self.protocol_failure("Agent Tools response omitted result")?;
                unreachable!();
            }
            return Ok(response_object["result"].clone());
        }
        if response_object.len() != 3
            || !response_object.contains_key("error")
            || !response_object["error"].is_object()
        {
            drop(exchange);
            self.protocol_failure("Agent Tools error envelope is invalid")?;
            unreachable!();
        }
        let error = &response_object["error"];
        let Some(error_object) = error.as_object() else {
            drop(exchange);
            self.protocol_failure("Agent Tools error envelope is invalid")?;
            unreachable!();
        };
        if error_object.len() != 2
            || error_object.get("code").and_then(Value::as_str).is_none()
            || error_object
                .get("message")
                .and_then(Value::as_str)
                .is_none()
        {
            drop(exchange);
            self.protocol_failure("Agent Tools error envelope is invalid")?;
            unreachable!();
        }
        let code = error_object["code"].as_str().unwrap_or_default();
        let message = error_object["message"].as_str().unwrap_or_default();
        Err(map_agent_error(code, message))
    }

    fn accept_hello(&self, result: &Value) -> SdkResult<Vec<String>> {
        let object = result.as_object().ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools hello is incompatible",
            ))
        })?;
        let expected = [
            "agent_tools_interface_version",
            "allow_exec",
            "allow_write",
            "capabilities",
            "engine_version",
            "schema_version",
            "transport_version",
        ];
        if object.len() != expected.len() || expected.iter().any(|key| !object.contains_key(*key)) {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools hello is incompatible",
            )));
        }
        if object
            .get("agent_tools_interface_version")
            .and_then(Value::as_str)
            != Some(AGENT_TOOLS_INTERFACE_VERSION)
            || json_integer(
                object.get("schema_version").unwrap_or(&Value::Null),
                "hello.schema_version",
            )? != AGENT_TOOLS_SCHEMA_VERSION
            || json_integer(
                object.get("transport_version").unwrap_or(&Value::Null),
                "hello.transport_version",
            )? != AGENT_TOOLS_TRANSPORT_VERSION
            || object.get("allow_write").and_then(Value::as_bool) != Some(self.permissions.write)
            || object.get("allow_exec").and_then(Value::as_bool) != Some(self.permissions.execute)
        {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools hello is incompatible",
            )));
        }
        let engine_version = object.get("engine_version").and_then(Value::as_str);
        if !ADMITTED_ENGINE_PAIRS.iter().any(|pair| {
            pair.0 == AGENT_TOOLS_INTERFACE_VERSION
                && pair.1 == AGENT_TOOLS_SCHEMA_VERSION
                && pair.2 == AGENT_TOOLS_TRANSPORT_VERSION
                && Some(pair.3) == engine_version
        }) {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools instance pair is unsupported",
            )));
        }
        let values = object
            .get("capabilities")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                boxed(InstanceProtocolError::new(
                    "Agent Tools capabilities are invalid",
                ))
            })?;
        let mut capabilities = Vec::with_capacity(values.len());
        for value in values {
            capabilities.push(
                value
                    .as_str()
                    .ok_or_else(|| {
                        boxed(InstanceProtocolError::new(
                            "Agent Tools capabilities are invalid",
                        ))
                    })?
                    .to_owned(),
            );
        }
        let sorted = {
            let mut copy = capabilities.clone();
            copy.sort();
            copy
        };
        if capabilities != sorted || capabilities.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools capabilities are not canonical",
            )));
        }
        let expected_capabilities =
            expected_capabilities(self.permissions, self.gitlab_source.is_some());
        if capabilities != expected_capabilities {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools capabilities do not match policy",
            )));
        }
        Ok(capabilities)
    }

    fn terminate(&self) -> SdkResult<()> {
        self.state.terminate()
    }
    fn protocol_failure(&self, message: &str) -> SdkResult<()> {
        self.terminate()?;
        Err(boxed(InstanceProtocolError::new(message)))
    }

    fn crash_message(&self) -> String {
        let detail = self
            .state
            .stderr
            .lock()
            .map(|value| String::from_utf8_lossy(&value).trim().to_owned())
            .unwrap_or_default();
        if detail.is_empty() {
            "Agent Tools instance exited".to_owned()
        } else {
            format!(
                "Agent Tools instance exited: {}",
                detail.chars().take(4096).collect::<String>()
            )
        }
    }
}
impl Drop for AgentContext {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

fn parse_tool_result(tool: &str, value: &Value) -> SdkResult<ToolResult> {
    let object = value.as_object().ok_or_else(|| {
        boxed(InstanceProtocolError::new(
            "Agent Tools result is not an object",
        ))
    })?;
    let expected = [
        "text",
        "content_blocks",
        "original_tokens",
        "output_tokens",
        "saved_tokens",
        "mode",
        "changed",
        "shell",
    ];
    if object.len() != expected.len() || expected.iter().any(|key| !object.contains_key(*key)) {
        return Err(boxed(InstanceProtocolError::new(
            "Agent Tools result fields are invalid",
        )));
    }
    let text = object.get("text").and_then(Value::as_str).ok_or_else(|| {
        boxed(InstanceProtocolError::new(
            "Agent Tools text or mode is invalid",
        ))
    })?;
    if text.len() > MAX_TEXT_BYTES {
        return Err(boxed(InstanceProtocolError::new(
            "Agent Tools text or mode is invalid",
        )));
    }
    let mode = match object.get("mode") {
        Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        _ => {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools text or mode is invalid",
            )))
        }
    };
    let original_tokens = json_integer(
        object.get("original_tokens").unwrap_or(&Value::Null),
        "result.original_tokens",
    )?;
    let output_tokens = json_integer(
        object.get("output_tokens").unwrap_or(&Value::Null),
        "result.output_tokens",
    )?;
    let saved_tokens = json_integer(
        object.get("saved_tokens").unwrap_or(&Value::Null),
        "result.saved_tokens",
    )?;
    if output_tokens
        .checked_add(saved_tokens)
        .filter(|value| *value == original_tokens)
        .is_none()
    {
        return Err(boxed(InstanceProtocolError::new(
            "Agent Tools token metrics are inconsistent",
        )));
    }
    let changed = object
        .get("changed")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools status metadata is invalid",
            ))
        })?;
    let shell = match object.get("shell") {
        Some(Value::Null) => None,
        Some(Value::Object(value)) => Some(Value::Object(value.clone())),
        _ => {
            return Err(boxed(InstanceProtocolError::new(
                "Agent Tools status metadata is invalid",
            )))
        }
    };
    let content_blocks = object
        .get("content_blocks")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            boxed(InstanceProtocolError::new(
                "Agent Tools content blocks are invalid",
            ))
        })?;
    if content_blocks.iter().any(|value| !value.is_object()) {
        return Err(boxed(InstanceProtocolError::new(
            "Agent Tools content blocks are invalid",
        )));
    }
    Ok(ToolResult {
        tool: tool.to_owned(),
        text: text.to_owned(),
        content_blocks: content_blocks.clone(),
        original_tokens,
        output_tokens,
        saved_tokens,
        mode,
        changed,
        shell,
    })
}

fn map_agent_error(code: &str, message: &str) -> Box<dyn std::error::Error + Send + Sync> {
    match code {
        "permission_denied" => boxed(crate::errors::AgentPermissionError::new(message)),
        "unsupported_capability" => boxed(UnsupportedCapabilityError::new(message)),
        "invalid_request" | "invalid_state" | "unsupported_interface" => {
            boxed(InstanceProtocolError::new(message))
        }
        _ => boxed(InstanceExecutionError::new(message)),
    }
}

fn write_policy(
    permissions: &AgentPermissions,
    execution_policy: &ExecutionPolicy,
    gitlab_source: Option<&GitLabSource>,
) -> SdkResult<PathBuf> {
    static POLICY_COUNTER: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let counter = POLICY_COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            std::env::temp_dir().join(format!("leanctx-agent-{}-{counter}", std::process::id()));
        match fs::create_dir(&directory) {
            Ok(()) => {
                set_private_directory(&directory);
                let path = directory.join("policy.json");
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                set_private_file(&mut options);
                let mut file = options.open(&path).map_err(|_| {
                    boxed(InstanceUnavailable::new(
                        "Agent Tools policy could not be created",
                    ))
                })?;
                let mut object = Map::new();
                object.insert("allow_exec".to_owned(), Value::Bool(permissions.execute));
                object.insert("allow_write".to_owned(), Value::Bool(permissions.write));
                object.insert(
                    "allowed_env".to_owned(),
                    Value::Array(
                        execution_policy
                            .allowed_env
                            .iter()
                            .cloned()
                            .map(Value::String)
                            .collect(),
                    ),
                );
                object.insert(
                    "allowed_executables".to_owned(),
                    Value::Array(
                        execution_policy
                            .allowed_executables
                            .iter()
                            .cloned()
                            .map(Value::String)
                            .collect(),
                    ),
                );
                object.insert(
                    "max_timeout_ms".to_owned(),
                    Value::from(execution_policy.max_timeout.as_millis() as u64),
                );
                object.insert(
                    "schema_version".to_owned(),
                    Value::from(AGENT_TOOLS_SCHEMA_VERSION),
                );
                if let Some(source) = gitlab_source {
                    object.insert("selected_gitlab".to_owned(), source.policy_value());
                }
                let payload = canonical_bytes(&Value::Object(object)).map_err(boxed)?;
                if let Err(error) = file.write_all(&payload).and_then(|_| file.sync_all()) {
                    remove_policy_path(&path);
                    return Err(boxed(InstanceUnavailable::new(format!(
                        "Agent Tools policy could not be written: {error}"
                    ))));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err(boxed(InstanceUnavailable::new(
                    "Agent Tools policy directory could not be created",
                )))
            }
        }
    }
    Err(boxed(InstanceUnavailable::new(
        "Agent Tools policy directory could not be created",
    )))
}

fn remove_policy_path(path: &Path) {
    let _ = fs::remove_file(path);
    if let Some(directory) = path.parent() {
        let _ = fs::remove_dir(directory);
    }
}

fn resolve_binary(requested: Option<&Path>) -> SdkResult<PathBuf> {
    let requested = requested.unwrap_or_else(|| Path::new("lean-ctx"));
    let text = requested.to_string_lossy();
    let has_separator = text.bytes().any(|byte| byte == b'/' || byte == b'\\');
    let candidate = if requested.is_absolute() || has_separator {
        fs::canonicalize(requested).map_err(|_| {
            boxed(InstanceUnavailable::new(
                "configured instance binary is unavailable",
            ))
        })?
    } else {
        let mut result = None;
        for entry in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            let candidate = entry.join(requested);
            if candidate.is_file() {
                result = fs::canonicalize(candidate).ok();
                if result.is_some() {
                    break;
                }
            }
        }
        result.ok_or_else(|| {
            boxed(InstanceUnavailable::new(
                "configured instance binary is unavailable",
            ))
        })?
    };
    if !candidate.is_file() || !is_executable(&candidate) {
        return Err(boxed(InstanceUnavailable::new(
            "configured instance binary is unavailable",
        )));
    }
    Ok(candidate)
}

fn valid_executable_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
}

fn valid_env_name(value: &str) -> bool {
    let forbidden = [
        "COMSPEC",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "HOME",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "PATH",
        "PATHEXT",
        "PYTHONPATH",
        "RUSTC_WRAPPER",
        "SHELL",
    ];
    !value.is_empty()
        && (value.as_bytes()[0].is_ascii_alphabetic() || value.as_bytes()[0] == b'_')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !forbidden.contains(&value.to_ascii_uppercase().as_str())
}

fn validate_timeout(timeout: Duration, field_name: &str) -> SdkResult<()> {
    if timeout < Duration::from_millis(100) || timeout > Duration::from_secs(120) {
        return Err(boxed(ValidationError::new(format!(
            "{field_name} must be between 0.1 and 120 seconds"
        ))));
    }
    Ok(())
}

fn safe_cwd(root: &Path, cwd: &Path) -> SdkResult<String> {
    let text = cwd
        .to_str()
        .ok_or_else(|| boxed(ValidationError::new("cwd is not valid UTF-8")))?;
    if text.is_empty()
        || text.len() > MAX_PATH_BYTES
        || text.contains('\0')
        || text.chars().any(|character| character < '\u{20}')
    {
        return Err(boxed(ValidationError::new("cwd violates the path bound")));
    }
    let canonical_root = fs::canonicalize(root)
        .map_err(|_| boxed(AgentPermissionError::new("project root is unavailable")))?;
    let candidate = if cwd.is_absolute() {
        cwd.to_owned()
    } else {
        canonical_root.join(cwd)
    };
    let absolute = fs::canonicalize(candidate)
        .map_err(|_| boxed(AgentPermissionError::new("cwd is unavailable")))?;
    if !absolute.is_dir() || !contained(&absolute, &canonical_root) {
        return Err(boxed(AgentPermissionError::new("cwd escapes project root")));
    }
    let relative = absolute
        .strip_prefix(&canonical_root)
        .map_err(|_| boxed(AgentPermissionError::new("cwd escapes project root")))?;
    if relative.as_os_str().is_empty() {
        Ok(".".to_owned())
    } else {
        Ok(relative.to_string_lossy().replace('\\', "/"))
    }
}

fn set_private_directory(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
}

fn set_private_file(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
}

fn kill_process_tree(child: &mut Child) -> SdkResult<()> {
    #[cfg(test)]
    if let Some(delay) = test_hooks::failing_tree_kill() {
        // Negative control: the tree kill fails after `delay` and signals
        // nothing, as a child that cannot be terminated would.
        thread::sleep(delay);
        return Err(boxed(InstanceExecutionError::new(
            "LeanCTX instance process tree could not be terminated (injected)",
        )));
    }
    #[cfg(test)]
    if let Some(budget) = test_hooks::unsignalled_reap_budget() {
        // Negative control: nothing is signalled, so the child keeps running
        // and the real, bounded reap has to give up and report it.
        return crate::process::reap_within(child, budget);
    }
    terminate_process_tree(child)
}

/// Seam for the negative control of the cleanup owner. Test builds only.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    /// 0 = real termination; otherwise the tree kill fails after this many milliseconds.
    static FAIL_TREE_KILL_AFTER_MS: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn fail_tree_kill_after(delay: Option<Duration>) {
        let millis = delay.map_or(0, |delay| delay.as_millis().max(1) as u64);
        FAIL_TREE_KILL_AFTER_MS.store(millis, Ordering::Release);
    }

    pub(super) fn failing_tree_kill() -> Option<Duration> {
        match FAIL_TREE_KILL_AFTER_MS.load(Ordering::Acquire) {
            0 => None,
            millis => Some(Duration::from_millis(millis)),
        }
    }

    /// 0 = real termination; otherwise the kill is skipped and the child is
    /// reaped with this budget in milliseconds.
    static UNSIGNALLED_REAP_BUDGET_MS: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn skip_kill_and_reap_within(budget: Option<Duration>) {
        let millis = budget.map_or(0, |budget| budget.as_millis().max(1) as u64);
        UNSIGNALLED_REAP_BUDGET_MS.store(millis, Ordering::Release);
    }

    pub(super) fn unsignalled_reap_budget() -> Option<Duration> {
        match UNSIGNALLED_REAP_BUDGET_MS.load(Ordering::Acquire) {
            0 => None,
            millis => Some(Duration::from_millis(millis)),
        }
    }
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::safe_cwd;
    use crate::errors::AgentPermissionError;

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn safe_cwd_rejects_symlink_escape() {
        let base = std::env::temp_dir().join(format!(
            "leanctx-rust-cwd-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        let root = base.join("root");
        let outside = base.join("outside");
        fs::create_dir_all(&root).expect("create root");
        fs::create_dir_all(&outside).expect("create outside");
        symlink(&outside, root.join("escape-link")).expect("create symlink");

        let error = safe_cwd(&root, std::path::Path::new("escape-link"))
            .expect_err("symlink escape must fail closed");
        assert!(error.downcast_ref::<AgentPermissionError>().is_some());

        fs::remove_dir_all(base).expect("remove fixture");
    }
}

#[cfg(test)]
mod gitlab_source_tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{
        expected_capabilities, remove_policy_path, write_policy, AgentPermissions, ExecutionPolicy,
        GitLabSource, GITLAB_MAX_SAFE_INTEGER,
    };

    #[test]
    fn gitlab_source_validates_basic_types_ranges_controls_and_absolute_paths() {
        let glab = std::env::temp_dir().join("glab");
        assert!(GitLabSource::new("gitlab.example", 1, "group/project", &glab, None).is_ok());
        assert!(GitLabSource::new("gitlab.example", 0, "group/project", &glab, None).is_err());
        assert!(GitLabSource::new(
            "gitlab.example",
            GITLAB_MAX_SAFE_INTEGER + 1,
            "group/project",
            &glab,
            None
        )
        .is_err());
        assert!(GitLabSource::new("gitlab.example\n", 1, "group/project", &glab, None).is_err());
        assert!(
            GitLabSource::new("gitlab.example", 1, "group\u{7f}/project", &glab, None).is_err()
        );
        assert!(GitLabSource::new("gitlab.example", 1, "group/project", "glab", None).is_err());
        assert!(GitLabSource::new(
            "gitlab.example",
            1,
            "group/project",
            &glab,
            Some(PathBuf::from("relative-config"))
        )
        .is_err());
    }

    #[test]
    fn gitlab_policy_field_and_provider_capability_are_selected_together() {
        let permissions = AgentPermissions::default();
        let execution_policy = ExecutionPolicy::default();
        let base_path = write_policy(&permissions, &execution_policy, None).expect("base policy");
        let base: Value = serde_json::from_slice(&fs::read(&base_path).expect("read base policy"))
            .expect("parse base policy");
        assert_eq!(base.as_object().expect("base object").len(), 6);
        assert!(base.get("selected_gitlab").is_none());
        remove_policy_path(&base_path);

        let glab = std::env::temp_dir().join("glab");
        let source = GitLabSource::new("gitlab.example", 17, "group/project", &glab, None)
            .expect("valid source");
        let selected_path =
            write_policy(&permissions, &execution_policy, Some(&source)).expect("selected policy");
        let selected: Value =
            serde_json::from_slice(&fs::read(&selected_path).expect("read selected policy"))
                .expect("parse selected policy");
        let serialized_source = selected
            .get("selected_gitlab")
            .and_then(Value::as_object)
            .expect("selected source object");
        assert_eq!(serialized_source.len(), 4);
        assert_eq!(serialized_source["host"], "gitlab.example");
        assert_eq!(serialized_source["project"], 17);
        assert_eq!(serialized_source["namespace"], "group/project");
        assert_eq!(serialized_source["glab"], glab.to_string_lossy().as_ref());
        assert!(serialized_source.get("config_dir").is_none());
        remove_policy_path(&selected_path);

        let base_capabilities = expected_capabilities(permissions, false);
        let selected_capabilities = expected_capabilities(permissions, true);
        assert!(!base_capabilities
            .iter()
            .any(|value| value == "ctx_provider"));
        assert!(selected_capabilities
            .iter()
            .any(|value| value == "ctx_provider"));
        assert_eq!(selected_capabilities.len(), base_capabilities.len() + 1);
    }
}

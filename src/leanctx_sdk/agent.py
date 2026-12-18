"""Stable local coding-agent tools backed by one persistent LeanCTX instance."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from enum import Enum
from functools import partial
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import unicodedata
from types import MappingProxyType
from typing import Callable, Mapping, Optional, Sequence, Tuple, Union, cast

from . import _deprecation
from ._instance_storage import (
    instance_environment,
    validate_storage_root,
    validate_telemetry,
)
from .errors import (
    AgentPermissionError,
    ConfigurationError,
    InstanceCrashed,
    InstanceError,
    InstanceExecutionError,
    InstanceProtocolError,
    InstanceTimeout,
    InstanceUnavailable,
    UnsupportedCapabilityError,
    ValidationError,
)
from .protocol import strict_json_loads

AGENT_TOOLS_INTERFACE_VERSION = "1.0.0"
AGENT_TOOLS_SCHEMA_VERSION = 1
AGENT_TOOLS_TRANSPORT_VERSION = 1
SUPPORTED_AGENT_TOOLS_ENGINE_VERSION = "3.12.23"
# The (interface, schema, transport, engine) pairs a hello is accepted for: the
# rows of contracts/agent-tools-compatibility-v1.json, mirrored here and held
# equal to it by scripts/check_language_versions.py. A pair that is not a row
# is refused, whatever the instance says about itself.
# agent-tools-compatibility: begin
_ADMITTED_ENGINE_PAIRS = (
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
)
# agent-tools-compatibility: end
_CLEANUP_WAIT_SECONDS = 10.0
_REAP_SECONDS = 2.0
_TASKKILL_SECONDS = 5.0
MAX_REQUEST_BYTES = 1024 * 1024
MAX_RESPONSE_BYTES = 16 * 1024 * 1024
# Session containment (POSIX): the request to the instance binary and the line
# its session starter answers with, before the instance itself is started.
_SESSION_CONTAINMENT_ENV = "LEAN_CTX_SESSION_CONTAINMENT"
_SESSION_CONTAINMENT_ACK = b'{"leanctx_session_containment":1}\n'
_READ_TOOLS = frozenset(
    ("ctx_compose", "ctx_glob", "ctx_read", "ctx_search", "ctx_symbol", "ctx_tree")
)
_WRITE_TOOLS = frozenset(("ctx_edit", "ctx_fill", "ctx_patch"))
_EXEC_TOOLS = frozenset(("ctx_shell",))
_FORBIDDEN_ENV = frozenset(
    (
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
    )
)


class ReadMode(str, Enum):
    AUTO = "auto"
    FULL = "full"
    RAW = "raw"
    SIGNATURES = "signatures"
    MAP = "map"
    DIFF = "diff"
    REFERENCE = "reference"
    TASK = "task"
    ANCHORED = "anchored"


@dataclass(frozen=True)
class AgentPermissions:
    write: bool = False
    execute: bool = False

    def __post_init__(self) -> None:
        if not isinstance(self.write, bool) or not isinstance(self.execute, bool):
            raise ValidationError("AgentPermissions values must be boolean")


@dataclass(frozen=True)
class ExecutionPolicy:
    max_timeout: float = 30.0
    allowed_executables: Tuple[str, ...] = ()
    allowed_env: Tuple[str, ...] = ()

    def __post_init__(self) -> None:
        if (
            isinstance(self.max_timeout, bool)
            or not isinstance(self.max_timeout, (int, float))
            or not 0.1 <= float(self.max_timeout) <= 120.0
        ):
            raise ValidationError("max_timeout must be between 0.1 and 120 seconds")
        normalized = []
        for executable in self.allowed_executables:
            if (
                not isinstance(executable, str)
                or not executable
                or os.path.basename(executable) != executable
                or any(
                    not (character.isalnum() or character in "._+-")
                    for character in executable
                )
            ):
                raise ValidationError(
                    "allowed_executables must contain executable basenames"
                )
            normalized.append(executable)
        object.__setattr__(self, "allowed_executables", tuple(sorted(set(normalized))))
        allowed_env = []
        for name in self.allowed_env:
            if (
                not isinstance(name, str)
                or not name
                or not (name[0].isalpha() or name[0] == "_")
                or any(
                    not (character.isalnum() or character == "_") for character in name
                )
                or name.upper() in _FORBIDDEN_ENV
            ):
                raise ValidationError(
                    "allowed_env must contain environment variable names"
                )
            allowed_env.append(name)
        object.__setattr__(self, "allowed_env", tuple(sorted(set(allowed_env))))


@dataclass(frozen=True)
class GitLabSource:
    """Host-selected GitLab CLI source; credentials stay outside the SDK policy."""

    host: str
    project: int
    namespace: str
    glab: str
    config_dir: Optional[str] = None

    def __post_init__(self) -> None:
        for name, value in (("host", self.host), ("namespace", self.namespace)):
            if (
                not isinstance(value, str)
                or not value
                or any(unicodedata.category(character) == "Cc" for character in value)
            ):
                raise ValidationError(
                    f"GitLabSource {name} must be a non-empty string without control characters"
                )
        if (
            isinstance(self.project, bool)
            or not isinstance(self.project, int)
            or not 1 <= self.project <= 9007199254740991
        ):
            raise ValidationError("GitLabSource project must be a safe positive integer")
        for name, value, optional in (
            ("glab", self.glab, False),
            ("config_dir", self.config_dir, True),
        ):
            if value is None and optional:
                continue
            if (
                not isinstance(value, str)
                or not value
                or any(unicodedata.category(character) == "Cc" for character in value)
                or not os.path.isabs(value)
            ):
                raise ValidationError(
                    f"GitLabSource {name} must be an absolute path without control characters"
                )


def _copy_gitlab_source(
    value: Optional[Union[GitLabSource, Mapping[str, object]]],
) -> Optional[GitLabSource]:
    if value is None:
        return None
    if isinstance(value, GitLabSource):
        return GitLabSource(
            host=value.host,
            project=value.project,
            namespace=value.namespace,
            glab=value.glab,
            config_dir=value.config_dir,
        )
    if not isinstance(value, Mapping):
        raise ValidationError("gitlab_source must be a GitLabSource or mapping")
    source = dict(value)
    required = {"host", "project", "namespace", "glab"}
    allowed = required | {"config_dir"}
    if not required.issubset(source) or not set(source).issubset(allowed):
        raise ValidationError("gitlab_source fields are invalid")
    return GitLabSource(
        host=source["host"],  # type: ignore[arg-type]
        project=source["project"],  # type: ignore[arg-type]
        namespace=source["namespace"],  # type: ignore[arg-type]
        glab=source["glab"],  # type: ignore[arg-type]
        config_dir=source.get("config_dir"),  # type: ignore[arg-type]
    )


@dataclass(frozen=True)
class ToolResult:
    tool: str
    text: str
    content_blocks: Tuple[Mapping[str, object], ...]
    original_tokens: int
    output_tokens: int
    saved_tokens: int
    mode: Optional[str]
    changed: bool
    shell: Optional[Mapping[str, object]] = None

    @property
    def saved_ratio(self) -> float:
        if self.original_tokens == 0:
            return 0.0
        return min(self.saved_tokens, self.original_tokens) / self.original_tokens


@dataclass(frozen=True)
class AgentMetrics:
    tool_calls: int = 0
    original_tokens: int = 0
    output_tokens: int = 0
    saved_tokens: int = 0

    @property
    def saved_ratio(self) -> float:
        if self.original_tokens == 0:
            return 0.0
        return min(self.saved_tokens, self.original_tokens) / self.original_tokens


class AgentContext:
    """A deterministic, project-jailed tool session for one host-owned agent."""

    def __init__(
        self,
        project_root: Union[os.PathLike[str], str],
        *,
        task: str = "",
        permissions: AgentPermissions = AgentPermissions(),
        execution_policy: ExecutionPolicy = ExecutionPolicy(),
        instance_binary: Optional[Union[os.PathLike[str], str]] = None,
        timeout: float = 30.0,
        gitlab_source: Optional[Union[GitLabSource, Mapping[str, object]]] = None,
        engine_binary: Optional[Union[os.PathLike[str], str]] = None,
        storage_root: Optional[Union[os.PathLike[str], str]] = None,
        telemetry: bool = True,
    ) -> None:
        selected_binary = _deprecation.renamed_kwarg(
            "engine_binary", engine_binary, "instance_binary", instance_binary, "lean-ctx"
        )
        root = Path(project_root).expanduser().resolve(strict=True)
        if not root.is_dir():
            raise ConfigurationError("project_root must be a directory")
        if not isinstance(task, str) or len(task.encode("utf-8")) > 16 * 1024:
            raise ValidationError("task must be a bounded string")
        if not isinstance(permissions, AgentPermissions):
            raise ValidationError("permissions must be AgentPermissions")
        if not isinstance(execution_policy, ExecutionPolicy):
            raise ValidationError("execution_policy must be ExecutionPolicy")
        if permissions.execute and not execution_policy.allowed_executables:
            raise ConfigurationError(
                "execute permission requires at least one allowed executable"
            )
        if (
            isinstance(timeout, bool)
            or not isinstance(timeout, (int, float))
            or not 0.1 <= timeout <= 120.0
        ):
            raise ConfigurationError("timeout must be between 0.1 and 120 seconds")
        selected_gitlab = _copy_gitlab_source(gitlab_source)
        selected_storage = validate_storage_root(storage_root)
        selected_telemetry = validate_telemetry(telemetry)

        binary = os.fspath(selected_binary)
        resolved_binary = (
            shutil.which(binary)
            if os.path.sep not in binary
            else os.path.abspath(binary)
        )
        if not resolved_binary or not os.path.isfile(resolved_binary):
            raise InstanceUnavailable("configured instance binary is unavailable")

        self.project_root = str(root)
        self.task = task
        self.permissions = permissions
        self.execution_policy = execution_policy
        self._gitlab_source = selected_gitlab
        self.timeout = float(timeout)
        self.storage_root = selected_storage
        self.telemetry = selected_telemetry
        self._instance_binary = resolved_binary
        self._lock = threading.RLock()
        self._terminate_lock = threading.Lock()
        self._cleanup_failure: Optional[InstanceExecutionError] = None
        self._next_id = 0
        self._closed = False
        self._metrics = AgentMetrics()
        self._capabilities: Tuple[str, ...] = ()
        self._stderr = tempfile.TemporaryFile(mode="w+b")
        self._policy_path: Optional[str] = self._write_policy()
        env = {
            "LANG": "C",
            "LC_ALL": "C",
            "TZ": "UTC",
            "PYTHONHASHSEED": "0",
        }
        for name in ("SYSTEMROOT", "WINDIR"):
            if name in os.environ:
                env[name] = os.environ[name]
        # Host-selected instance stores and privacy preference, never arbitrary
        # credentials or the environment of model-requested shell commands.
        for name in (
            "LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR",
            "LEAN_CTX_CACHE_DIR", "DO_NOT_TRACK",
        ):
            if name in os.environ:
                env[name] = os.environ[name]
        if permissions.execute:
            for name in ("PATH", "TMPDIR", "TEMP", "TMP"):
                if name in os.environ:
                    env[name] = os.environ[name]
        # An explicit storage root or telemetry opt-out replaces the inherited
        # store variables above: a fixed allowlist, empty for the defaults.
        env.update(instance_environment(selected_storage, selected_telemetry))
        # Ask the instance to contain its session: on POSIX it runs as its own
        # session starter, on Windows it joins a kill-on-close job. An instance
        # that has the mode acknowledges on its first output line; one that
        # has not ignores the variable.
        self._session_containment = "unavailable"
        env[_SESSION_CONTAINMENT_ENV] = "1"
        try:
            self._process = subprocess.Popen(
                [
                    resolved_binary,
                    "engine",
                    "tool-session",
                    "--project-root",
                    self.project_root,
                    "--policy-file",
                    self._policy_path,
                ],
                cwd=self.project_root,
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=self._stderr,
                shell=False,
                start_new_session=os.name != "nt",
                creationflags=(
                    getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
                    if os.name == "nt"
                    else 0
                ),
            )
            self._responses: "queue.Queue[bytes]" = queue.Queue()
            self._reader = threading.Thread(
                target=self._reader_loop,
                name="leanctx-agent-tools-reader",
                daemon=True,
            )
            self._reader.start()
            result = self._exchange(
                {
                    "op": "hello",
                    "schema_version": AGENT_TOOLS_SCHEMA_VERSION,
                    "transport_version": AGENT_TOOLS_TRANSPORT_VERSION,
                    "agent_tools_interface_version": AGENT_TOOLS_INTERFACE_VERSION,
                    "sdk_version": "1.3.0",
                }
            )
            self._accept_hello(result)
        except BaseException:
            self._terminate()
            raise
        finally:
            self._remove_policy()

    def _write_policy(self) -> str:
        descriptor, path = tempfile.mkstemp(
            prefix="leanctx-agent-policy-", suffix=".json"
        )
        try:
            fchmod = getattr(os, "fchmod", None)
            if fchmod is not None:
                fchmod(descriptor, 0o600)
            policy: dict[str, object] = {
                "allow_exec": self.permissions.execute,
                "allow_write": self.permissions.write,
                "allowed_env": list(self.execution_policy.allowed_env),
                "allowed_executables": list(
                    self.execution_policy.allowed_executables
                ),
                "max_timeout_ms": int(self.execution_policy.max_timeout * 1000),
                "schema_version": AGENT_TOOLS_SCHEMA_VERSION,
            }
            if self._gitlab_source is not None:
                selected_gitlab = {
                    "host": self._gitlab_source.host,
                    "project": self._gitlab_source.project,
                    "namespace": self._gitlab_source.namespace,
                    "glab": self._gitlab_source.glab,
                }
                if self._gitlab_source.config_dir is not None:
                    selected_gitlab["config_dir"] = self._gitlab_source.config_dir
                policy["selected_gitlab"] = selected_gitlab
            payload = json.dumps(
                policy,
                sort_keys=True,
                separators=(",", ":"),
            ).encode("utf-8")
            remaining = memoryview(payload)
            while remaining:
                written = os.write(descriptor, remaining)
                if written <= 0:
                    raise OSError("failed to write Agent Tools policy")
                remaining = remaining[written:]
            os.fsync(descriptor)
        finally:
            os.close(descriptor)
        return path

    def _remove_policy(self) -> None:
        path = getattr(self, "_policy_path", None)
        if path is not None:
            try:
                os.unlink(path)
            except FileNotFoundError:
                pass
            self._policy_path = None

    def _request_id(self) -> str:
        self._next_id += 1
        return str(self._next_id)

    def _reader_loop(self) -> None:
        assert self._process.stdout is not None
        first = True
        while True:
            try:
                raw = self._process.stdout.readline(MAX_RESPONSE_BYTES + 1)
            except OSError:
                raw = b""
            # Only the very first line can be the session starter's
            # acknowledgement: it is written before the instance exists. It is
            # recorded here, before any response is handed on, and is not a
            # response itself.
            if first:
                first = False
                if raw == _SESSION_CONTAINMENT_ACK:
                    self._session_containment = "engine-starter"
                    continue
            self._responses.put(raw)
            if not raw or len(raw) > MAX_RESPONSE_BYTES:
                return

    def _exchange(
        self,
        request: Mapping[str, object],
        *,
        response_timeout: Optional[float] = None,
    ) -> Mapping[str, object]:
        with self._lock:
            if self._closed:
                raise InstanceCrashed("AgentContext is closed")
            if self._engine_exited():
                message = self._crash_message()
                self._closed = True
                self._terminate()
                raise InstanceCrashed(message)
            request_id = self._request_id()
            envelope = dict(request)
            envelope["id"] = request_id
            encoded = json.dumps(
                envelope, sort_keys=True, separators=(",", ":"), ensure_ascii=False
            ).encode("utf-8")
            if len(encoded) > MAX_REQUEST_BYTES:
                raise InstanceProtocolError("Agent Tools request exceeds its bound")
            assert self._process.stdin is not None
            # One deadline covers the request write and the response. A pipe
            # write blocks while the instance does not read, so a watchdog ends
            # the process tree at the deadline; that fails the blocked write.
            deadline = self.timeout if response_timeout is None else response_timeout
            started = time.monotonic()
            expired = threading.Event()

            def write_deadline_expired() -> None:
                expired.set()
                try:
                    self._terminate()
                except Exception:
                    pass

            watchdog = threading.Timer(deadline, write_deadline_expired)
            watchdog.daemon = True
            watchdog.start()
            self._writing = True
            try:
                self._process.stdin.write(encoded + b"\n")
                self._process.stdin.flush()
            except (BrokenPipeError, OSError, ValueError) as exc:
                self._writing = False
                if expired.is_set() or self._closed:
                    self._close_pipes()
                if expired.is_set():
                    raise InstanceTimeout(
                        "Agent Tools request exceeded its deadline"
                    ) from exc
                if self._closed:
                    raise InstanceCrashed("AgentContext is closed") from exc
                message = self._crash_message()
                self._closed = True
                self._terminate()
                raise InstanceCrashed(message) from exc
            finally:
                self._writing = False
                watchdog.cancel()
            if expired.is_set():
                self._close_pipes()
                raise InstanceTimeout("Agent Tools request exceeded its deadline")
            try:
                raw = self._responses.get(
                    timeout=max(0.0, deadline - (time.monotonic() - started))
                )
            except queue.Empty as exc:
                self._terminate()
                raise InstanceTimeout(
                    "Agent Tools response exceeded its deadline"
                ) from exc
            if not raw:
                if self._closed:
                    raise InstanceCrashed("AgentContext is closed")
                # A closed stdout is terminal even when the instance or one of
                # its descendants is still running: end the whole tree.
                message = self._crash_message()
                self._closed = True
                self._terminate()
                raise InstanceCrashed(message)
            if len(raw) > MAX_RESPONSE_BYTES or not raw.endswith(b"\n"):
                raise self._protocol_failure("Agent Tools response exceeds its bound")
            try:
                response = strict_json_loads(raw, label="Agent Tools response")
            except (UnicodeDecodeError, ValidationError) as exc:
                raise self._protocol_failure(
                    "Agent Tools response is invalid JSON"
                ) from exc
            if (
                not isinstance(response, dict)
                or response.get("id") != request_id
                or not isinstance(response.get("ok"), bool)
            ):
                raise self._protocol_failure(
                    "Agent Tools response envelope is invalid"
                )
            expected_envelope = (
                {"id", "ok", "result"} if response["ok"] else {"id", "ok", "error"}
            )
            if set(response) != expected_envelope:
                raise self._protocol_failure(
                    "Agent Tools response envelope fields are invalid"
                )
            if not response["ok"]:
                self._raise_engine_error(response.get("error"))
            result = response.get("result")
            if not isinstance(result, dict):
                raise self._protocol_failure("Agent Tools response omitted result")
            return result

    def _protocol_failure(self, message: str) -> InstanceError:
        """A malformed frame is terminal: the stream can no longer be trusted.

        The process tree is ended and the context closed before the typed
        error is returned; a cleanup failure takes precedence over it.
        """
        self._closed = True
        self._terminate()
        return InstanceProtocolError(message)

    def _raise_engine_error(self, value: object) -> None:
        if (
            not isinstance(value, dict)
            or set(value) != {"code", "message"}
            or not isinstance(value.get("code"), str)
            or not isinstance(value.get("message"), str)
        ):
            raise self._protocol_failure("Agent Tools error envelope is invalid")
        code = value["code"]
        message = value["message"]
        if code == "permission_denied":
            raise AgentPermissionError(message)
        if code == "unsupported_capability":
            raise UnsupportedCapabilityError(message)
        if code in ("invalid_request", "invalid_state", "unsupported_interface"):
            raise InstanceProtocolError(message)
        raise InstanceExecutionError(message)

    def _accept_hello(self, result: Mapping[str, object]) -> None:
        expected_fields = {
            "agent_tools_interface_version",
            "allow_exec",
            "allow_write",
            "capabilities",
            "engine_version",
            "schema_version",
            "transport_version",
        }
        # The two versions are JSON integers: `type(...) is int` refuses what
        # `==` alone would take for 1 — true, 1.0 and 1e0.
        if set(result) != expected_fields or (
            type(result.get("schema_version")) is not int
            or type(result.get("transport_version")) is not int
            or result.get("schema_version") != AGENT_TOOLS_SCHEMA_VERSION
            or result.get("transport_version") != AGENT_TOOLS_TRANSPORT_VERSION
            or result.get("agent_tools_interface_version")
            != AGENT_TOOLS_INTERFACE_VERSION
            or result.get("allow_write") is not self.permissions.write
            or result.get("allow_exec") is not self.permissions.execute
        ):
            raise InstanceProtocolError("Agent Tools hello is incompatible")
        engine_version = result.get("engine_version")
        if not isinstance(engine_version, str) or (
            AGENT_TOOLS_INTERFACE_VERSION,
            AGENT_TOOLS_SCHEMA_VERSION,
            AGENT_TOOLS_TRANSPORT_VERSION,
            engine_version,
        ) not in _ADMITTED_ENGINE_PAIRS:
            raise InstanceProtocolError("Agent Tools instance pair is unsupported")
        capabilities = result.get("capabilities")
        if not isinstance(capabilities, list) or any(
            not isinstance(item, str) for item in capabilities
        ):
            raise InstanceProtocolError("Agent Tools capabilities are invalid")
        if capabilities != sorted(set(capabilities)):
            raise InstanceProtocolError("Agent Tools capabilities are not canonical")
        expected = set(_READ_TOOLS)
        if self.permissions.write:
            expected.update(_WRITE_TOOLS)
        if self.permissions.execute:
            expected.update(_EXEC_TOOLS)
        if self._gitlab_source is not None:
            expected.add("ctx_provider")
        if set(capabilities) != expected:
            raise InstanceProtocolError("Agent Tools capabilities do not match policy")
        self._capabilities = tuple(capabilities)

    @property
    def capabilities(self) -> Tuple[str, ...]:
        return self._capabilities

    @property
    def session_containment(self) -> str:
        """How the instance's process tree is contained: ``"engine-starter"`` or
        ``"unavailable"``.

        ``"engine-starter"``: the process this SDK started is the instance's
        session starter. It runs the instance in a process group of its own,
        ends that group when the instance exits, when this SDK ends the starter
        or when this process is gone, and exits only afterwards.
        ``"unavailable"`` is reduced containment: the instance binary has no
        such mode (or the platform is Windows), and the SDK's own
        process-group handling is all there is.
        """
        return self._session_containment

    @property
    def metrics(self) -> AgentMetrics:
        return self._metrics

    @property
    def gitlab_source(self) -> Optional[GitLabSource]:
        return self._gitlab_source

    def call(
        self, tool: str, arguments: Optional[Mapping[str, object]] = None
    ) -> ToolResult:
        if not isinstance(tool, str) or not tool:
            raise ValidationError("tool must be a non-empty string")
        if tool in _EXEC_TOOLS:
            raise AgentPermissionError("execution tools must use run()")
        if tool in _WRITE_TOOLS and not self.permissions.write:
            raise AgentPermissionError("write permission is disabled")
        return self._call_tool(tool, arguments or {})

    def _call_tool(
        self,
        tool: str,
        arguments: Mapping[str, object],
        *,
        response_timeout: Optional[float] = None,
    ) -> ToolResult:
        if tool not in self._capabilities:
            raise UnsupportedCapabilityError(
                "Instance did not negotiate capability: " + tool
            )
        if not isinstance(arguments, Mapping) or any(
            not isinstance(key, str) for key in arguments
        ):
            raise ValidationError("arguments must be a string-keyed mapping")
        result = self._exchange(
            {"op": "call", "tool": tool, "arguments": dict(arguments)},
            response_timeout=response_timeout,
        )
        try:
            parsed = self._parse_tool_result(tool, result)
        except InstanceProtocolError as error:
            raise self._protocol_failure(str(error)) from error
        self._metrics = AgentMetrics(
            tool_calls=self._metrics.tool_calls + 1,
            original_tokens=self._metrics.original_tokens + parsed.original_tokens,
            output_tokens=self._metrics.output_tokens + parsed.output_tokens,
            saved_tokens=self._metrics.saved_tokens + parsed.saved_tokens,
        )
        return parsed

    def _parse_tool_result(self, tool: str, value: Mapping[str, object]) -> ToolResult:
        expected = {
            "text",
            "content_blocks",
            "original_tokens",
            "output_tokens",
            "saved_tokens",
            "mode",
            "changed",
            "shell",
        }
        if set(value) != expected:
            raise InstanceProtocolError("Agent Tools result fields are invalid")
        text = value["text"]
        mode = value["mode"]
        shell_value = value["shell"]
        content_blocks_value = value["content_blocks"]
        if not isinstance(text, str) or (
            mode is not None and not isinstance(mode, str)
        ):
            raise InstanceProtocolError("Agent Tools text or mode is invalid")
        integers = (
            value["original_tokens"],
            value["output_tokens"],
            value["saved_tokens"],
        )
        if any(
            isinstance(item, bool) or not isinstance(item, int) or item < 0
            for item in integers
        ):
            raise InstanceProtocolError("Agent Tools token metrics are invalid")
        original_tokens = cast(int, integers[0])
        output_tokens = cast(int, integers[1])
        saved_tokens = cast(int, integers[2])
        if output_tokens + saved_tokens != original_tokens:
            raise InstanceProtocolError("Agent Tools token metrics are inconsistent")
        if not isinstance(value["changed"], bool) or (
            shell_value is not None and not isinstance(shell_value, dict)
        ):
            raise InstanceProtocolError("Agent Tools status metadata is invalid")
        if not isinstance(content_blocks_value, list) or any(
            not isinstance(block, dict) for block in content_blocks_value
        ):
            raise InstanceProtocolError("Agent Tools content blocks are invalid")
        shell = (
            MappingProxyType(dict(shell_value))
            if isinstance(shell_value, dict)
            else None
        )
        content_blocks = tuple(
            MappingProxyType(dict(block)) for block in content_blocks_value
        )
        return ToolResult(
            tool=tool,
            text=text,
            content_blocks=content_blocks,
            original_tokens=original_tokens,
            output_tokens=output_tokens,
            saved_tokens=saved_tokens,
            mode=mode,
            changed=value["changed"],
            shell=shell,
        )

    def read(
        self,
        path: str,
        mode: Union[ReadMode, str] = ReadMode.AUTO,
        *,
        fresh: bool = False,
    ) -> ToolResult:
        selected = mode.value if isinstance(mode, ReadMode) else mode
        return self._call_tool(
            "ctx_read", {"path": path, "mode": selected, "fresh": fresh}
        )

    def search(
        self,
        pattern: str,
        *,
        path: str = ".",
        max_results: int = 50,
        include: Optional[str] = None,
    ) -> ToolResult:
        arguments: dict[str, object] = {
            "path": path,
            "pattern": pattern,
            "max_results": max_results,
        }
        if include is not None:
            arguments["include"] = include
        return self._call_tool("ctx_search", arguments)

    def glob(
        self, pattern: str, *, path: str = ".", max_results: int = 200
    ) -> ToolResult:
        return self._call_tool(
            "ctx_glob", {"path": path, "pattern": pattern, "max_results": max_results}
        )

    def tree(
        self, path: str = ".", *, depth: int = 3, show_hidden: bool = False
    ) -> ToolResult:
        return self._call_tool(
            "ctx_tree", {"path": path, "depth": depth, "show_hidden": show_hidden}
        )

    def compose(self, task: Optional[str] = None, *, path: str = ".") -> ToolResult:
        selected_task = self.task if task is None else task
        return self._call_tool("ctx_compose", {"path": path, "task": selected_task})

    def symbol(self, name: str) -> ToolResult:
        return self._call_tool("ctx_symbol", {"name": name})

    def patch(self, *, path: str, op: str, **arguments: object) -> ToolResult:
        if not self.permissions.write:
            raise AgentPermissionError("write permission is disabled")
        payload = dict(arguments)
        payload.update({"path": path, "op": op})
        return self._call_tool("ctx_patch", payload)

    def create_file(self, path: str, text: str) -> ToolResult:
        return self.patch(path=path, op="create", new_text=text)

    def replace_unique(self, path: str, old_text: str, new_text: str) -> ToolResult:
        return self.patch(
            path=path, op="replace_unique", old_text=old_text, new_text=new_text
        )

    def run(
        self,
        argv: Sequence[str],
        *,
        cwd: str = ".",
        env: Optional[Mapping[str, str]] = None,
        timeout: Optional[float] = None,
    ) -> ToolResult:
        if not self.permissions.execute:
            raise AgentPermissionError("execute permission is disabled")
        if (
            isinstance(argv, (str, bytes))
            or not argv
            or any(not isinstance(item, str) or not item for item in argv)
        ):
            raise ValidationError("argv must be a non-empty sequence of strings")
        if "/" in argv[0] or "\\" in argv[0] or os.path.basename(argv[0]) != argv[0]:
            raise AgentPermissionError("executable must be a bare allowlisted name")
        executable = argv[0]
        allowed = self.execution_policy.allowed_executables
        if allowed and executable not in allowed:
            raise AgentPermissionError("executable is not allowed: " + executable)
        if timeout is not None and (
            isinstance(timeout, bool) or not isinstance(timeout, (int, float))
        ):
            raise ValidationError("timeout must be numeric")
        selected_timeout = (
            self.execution_policy.max_timeout if timeout is None else float(timeout)
        )
        if not 0.1 <= selected_timeout <= self.execution_policy.max_timeout:
            raise ValidationError("timeout exceeds ExecutionPolicy")
        environment = dict(env or {})
        if any(
            not isinstance(key, str) or not isinstance(value, str)
            for key, value in environment.items()
        ):
            raise ValidationError("env must be a string mapping")
        unexpected_env = set(environment).difference(self.execution_policy.allowed_env)
        if unexpected_env:
            raise AgentPermissionError(
                "environment variable is not allowed: " + sorted(unexpected_env)[0]
            )
        try:
            real_root = os.path.realpath(self.project_root)
            candidate = cwd if os.path.isabs(cwd) else os.path.join(real_root, cwd)
            real_cwd = os.path.realpath(candidate)
            if os.path.commonpath(
                (real_root, real_cwd)
            ) != real_root or not os.path.isdir(real_cwd):
                raise AgentPermissionError("cwd escapes project root")
            checked_cwd = os.path.relpath(real_cwd, real_root).replace(os.sep, "/")
        except (OSError, ValueError) as error:
            raise AgentPermissionError("cwd escapes project root") from error
        return self._call_tool(
            "ctx_shell",
            {
                "argv": list(argv),
                "cwd": checked_cwd,
                "env": environment,
                "timeout_ms": int(selected_timeout * 1000),
            },
            response_timeout=max(self.timeout, selected_timeout + 2.0),
        )

    def close(self) -> None:
        with self._lock:
            if self._closed:
                # Waits for a cleanup in progress and reports its stored result.
                self._terminate()
                return
            try:
                self._exchange({"op": "close"})
            except InstanceError:
                pass
            finally:
                self._closed = True
                self._terminate()

    def cancel(self) -> None:
        """Terminate an in-flight session without retrying its current operation.

        Repeated and parallel calls wait for the one cleanup and report its
        result: a failed cleanup is raised to every caller, never only once.
        """
        self._closed = True
        self._terminate()

    def reconnect(self) -> "AgentContext":
        """Close this process and return a fresh session with the same policy."""
        self.close()
        return AgentContext(
            self.project_root,
            task=self.task,
            permissions=self.permissions,
            execution_policy=self.execution_policy,
            instance_binary=self._instance_binary,
            timeout=self.timeout,
            gitlab_source=self._gitlab_source,
        )

    def _terminate(self) -> None:
        """Ends the session through the one cleanup routine.

        One caller at a time owns the cleanup; the others wait for it. A
        cleanup failure is stored and raised to every later caller, so success
        is reported only for a confirmed cleanup.
        """
        lock = getattr(self, "_terminate_lock", None)
        if lock is None:
            # The constructor failed before the context was fully built.
            self._terminate_once()
            return
        # A caller that does not own the cleanup waits for the owner within its
        # own budget; when that runs out it gets a typed error, never success.
        if not lock.acquire(timeout=_CLEANUP_WAIT_SECONDS):
            raise InstanceExecutionError("Agent Tools cleanup is still pending")
        try:
            failure = getattr(self, "_cleanup_failure", None)
            if failure is not None:
                raise failure
            try:
                self._terminate_once()
            except InstanceExecutionError as error:
                self._cleanup_failure = error
                raise
        finally:
            lock.release()

    def _engine_exited(self) -> bool:
        """Whether the instance has exited, found out without reaping it.

        The instance's process group is addressed by the leader's pid, and that
        number is this context's own only while the leader is unreaped. Only
        `_terminate_once` reaps, after its last signal. `Popen.poll()` would
        reap as a side effect, so it is not used for a real POSIX child. Where
        no non-reaping check exists the answer is "not known to have exited":
        the request then fails on the pipe or at its deadline instead.
        """
        process = self._process
        if process.returncode is not None:
            return True
        pid = getattr(process, "pid", None)
        if os.name == "nt" or not isinstance(pid, int) or pid <= 0:
            return process.poll() is not None
        waitid = getattr(os, "waitid", None)
        if waitid is None:
            return False
        try:
            return (
                waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
                is not None
            )
        except ChildProcessError:
            return True
        except OSError:
            return False

    def _terminate_once(self) -> None:
        cleanup_error: Optional[BaseException] = None
        process = getattr(self, "_process", None)
        pid = getattr(process, "pid", None)
        if (
            process is not None
            and os.name != "nt"
            and isinstance(pid, int)
            and pid > 0
        ):
            # Ownership rule: every signal goes out while the leader is
            # unreaped — running or exited, an unreaped leader pins its pid and
            # its group number. `returncode` is set only by a reap through this
            # Popen object, and nothing but this method reaps. A leader that
            # exited by itself is therefore still unreaped here, and the
            # descendants it left in its group are ended with it. Once reaped,
            # nothing is signalled by that number again.
            if process.returncode is None:
                cleanup_error = self._kill_posix_tree(pid)
                if cleanup_error is None:
                    cleanup_error = self._resend_group_kill(pid)
                elif (
                    isinstance(cleanup_error, PermissionError)
                    and self._group_has_live_members(pid) is False
                ):
                    # Darwin reports EPERM for a group whose only member is
                    # the exited, unreaped leader. Settled by looking, before
                    # the reap; if the look fails the error stands.
                    cleanup_error = None
                # Every wait is bounded: an instance that cannot be reaped is a
                # reported cleanup failure, not a hang.
                try:
                    process.wait(timeout=_REAP_SECONDS)
                except subprocess.TimeoutExpired:
                    process.kill()
                    try:
                        process.wait(timeout=_REAP_SECONDS)
                    except subprocess.TimeoutExpired as error:
                        cleanup_error = cleanup_error or error
        elif process is not None and process.poll() is None:
            if isinstance(pid, int) and pid > 0:
                cleanup_error = self._kill_windows_tree(pid)
            else:
                process.terminate()
            try:
                process.wait(timeout=_REAP_SECONDS)
            except subprocess.TimeoutExpired:
                process.kill()
                try:
                    process.wait(timeout=_REAP_SECONDS)
                except subprocess.TimeoutExpired as error:
                    cleanup_error = cleanup_error or error
        self._close_pipes()
        stderr = getattr(self, "_stderr", None)
        if stderr is not None and not stderr.closed:
            stderr.close()
        self._remove_policy()
        if cleanup_error is not None:
            raise InstanceExecutionError(
                "Agent Tools process tree could not be terminated"
            ) from cleanup_error

    @staticmethod
    def _kill_windows_tree(pid: int) -> Optional[BaseException]:
        """`taskkill /T` within a budget; a failed or hung tree kill is reported.

        Exit status 128 means the process was already gone. A descendant whose
        parent already exited is not reachable this way (needs a Job Object).
        """
        # Not subprocess.run(timeout=...): after its timeout that waits for the
        # killed helper without any bound. Here the helper's own reap has a
        # budget too, and a helper that overran or could not be ended is a
        # failed tree kill.
        try:
            helper = subprocess.Popen(
                ("taskkill", "/F", "/T", "/PID", str(pid)),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except OSError as error:
            return error
        try:
            status = helper.wait(timeout=_TASKKILL_SECONDS)
        except subprocess.TimeoutExpired as error:
            helper.kill()
            try:
                helper.wait(timeout=_REAP_SECONDS)
            except subprocess.TimeoutExpired:
                pass
            return error
        if status not in (0, 128):
            return OSError("taskkill failed with status %d" % status)
        return None

    def _close_pipes(self) -> None:
        """Release the pipe handles of an ended instance.

        A stream is left alone while one of this context's own threads may
        still be inside it; that thread's owner closes it afterwards.
        """
        process = getattr(self, "_process", None)
        # `returncode`, not `poll()`: this may run on a caller's thread while
        # the cleanup owner is still signalling, and `poll()` would reap.
        if process is None or process.returncode is None:
            return
        reader = getattr(self, "_reader", None)
        if reader is not None and reader is not threading.current_thread():
            reader.join(timeout=1)
        for name in ("stdin", "stdout"):
            stream = getattr(process, name, None)
            if stream is None or getattr(stream, "closed", True):
                continue
            if name == "stdin" and getattr(self, "_writing", False):
                continue
            if name == "stdout" and reader is not None and reader.is_alive():
                continue
            try:
                stream.close()
            except (OSError, ValueError):
                pass

    @staticmethod
    def _resend_group_kill(pid: int) -> Optional[BaseException]:
        """Ends what a first group kill missed and confirms the group is empty.

        A member that was in the middle of a fork when the group was signalled
        can leave a child the signal did not reach. The group is signalled
        again until the process table shows no live member, for at most one
        second. Called only while the leader is unreaped, which is what keeps
        the group number this context's own for the whole loop. Returns an
        error if live members remain; returns None when the group is empty or
        the process table cannot be read (then the result is unconfirmed).
        """
        for _ in range(3):
            time.sleep(0.002)
            try:
                os.killpg(pid, signal.SIGKILL)
            except OSError:
                break
        deadline = time.monotonic() + 1.0
        while AgentContext._group_has_live_members(pid):
            if time.monotonic() > deadline:
                return OSError("the instance's process group still has live members")
            try:
                os.killpg(pid, signal.SIGKILL)
            except OSError:
                pass
            time.sleep(0.01)
        return None

    @staticmethod
    def _group_has_live_members(pgid: int) -> Optional[bool]:
        """Whether the group has a member that is not a zombie. Only observes.

        None when the process table could not be read.
        """
        try:
            output = subprocess.run(
                ("ps", "-A", "-o", "pgid=", "-o", "stat="),
                check=True,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                timeout=_REAP_SECONDS,
            ).stdout.decode("ascii", "replace")
        except (OSError, subprocess.SubprocessError):
            return None
        for line in output.splitlines():
            fields = line.split()
            if len(fields) == 2 and fields[0] == str(pgid) and not fields[1].startswith("Z"):
                return True
        return False

    @staticmethod
    def _kill_posix_tree(pid: int) -> Optional[BaseException]:
        try:
            os.kill(pid, signal.SIGSTOP)
        except ProcessLookupError:
            return None
        except PermissionError as error:
            return error
        try:
            os.killpg(pid, signal.SIGKILL)
            return None
        except ProcessLookupError:
            return None
        except PermissionError as error:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            return error

    def _crash_message(self) -> str:
        if self._stderr.closed:
            return "Agent Tools instance exited"
        self._stderr.flush()
        self._stderr.seek(0)
        detail = self._stderr.read(4096).decode("utf-8", "replace").strip()
        return "Agent Tools instance exited" + ((": " + detail) if detail else "")

    def __enter__(self) -> "AgentContext":
        return self

    def __exit__(self, exc_type: object, exc: object, traceback: object) -> None:
        self.close()

    def __del__(self) -> None:
        try:
            self._terminate()
        except Exception:
            pass


class AsyncAgentContext:
    """Async facade with behavior identical to a serialized AgentContext."""

    def __init__(
        self,
        project_root: Union[os.PathLike[str], str],
        *,
        task: str = "",
        permissions: AgentPermissions = AgentPermissions(),
        execution_policy: ExecutionPolicy = ExecutionPolicy(),
        instance_binary: Optional[Union[os.PathLike[str], str]] = None,
        timeout: float = 30.0,
        gitlab_source: Optional[Union[GitLabSource, Mapping[str, object]]] = None,
        engine_binary: Optional[Union[os.PathLike[str], str]] = None,
        storage_root: Optional[Union[os.PathLike[str], str]] = None,
        telemetry: bool = True,
    ) -> None:
        selected_binary = _deprecation.renamed_kwarg(
            "engine_binary", engine_binary, "instance_binary", instance_binary, "lean-ctx"
        )
        self._factory: Callable[[], AgentContext] = partial(
            AgentContext,
            project_root,
            task=task,
            permissions=permissions,
            execution_policy=execution_policy,
            instance_binary=selected_binary,
            timeout=timeout,
            gitlab_source=_copy_gitlab_source(gitlab_source),
            storage_root=validate_storage_root(storage_root),
            telemetry=validate_telemetry(telemetry),
        )
        self._context: Optional[AgentContext] = None

    async def open(self) -> "AsyncAgentContext":
        if self._context is None:
            self._context = await asyncio.to_thread(self._factory)
        return self

    @property
    def context(self) -> AgentContext:
        if self._context is None:
            raise InstanceUnavailable("AsyncAgentContext is not open")
        return self._context

    @property
    def capabilities(self) -> Tuple[str, ...]:
        return self.context.capabilities

    @property
    def session_containment(self) -> str:
        return self.context.session_containment

    @property
    def metrics(self) -> AgentMetrics:
        return self.context.metrics

    async def _invoke(
        self,
        function: Callable[..., ToolResult],
        *args: object,
        **kwargs: object,
    ) -> ToolResult:
        try:
            return await asyncio.to_thread(function, *args, **kwargs)
        except asyncio.CancelledError:
            await asyncio.to_thread(self.context.cancel)
            raise

    async def call(
        self, tool: str, arguments: Optional[Mapping[str, object]] = None
    ) -> ToolResult:
        return await self._invoke(self.context.call, tool, arguments)

    async def read(
        self,
        path: str,
        mode: Union[ReadMode, str] = ReadMode.AUTO,
        *,
        fresh: bool = False,
    ) -> ToolResult:
        return await self._invoke(self.context.read, path, mode, fresh=fresh)

    async def search(self, pattern: str, **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.search, pattern, **kwargs)

    async def glob(self, pattern: str, **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.glob, pattern, **kwargs)

    async def tree(self, path: str = ".", **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.tree, path, **kwargs)

    async def compose(self, task: Optional[str] = None, **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.compose, task, **kwargs)

    async def symbol(self, name: str) -> ToolResult:
        return await self._invoke(self.context.symbol, name)

    async def patch(self, **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.patch, **kwargs)

    async def create_file(self, path: str, text: str) -> ToolResult:
        return await self._invoke(self.context.create_file, path, text)

    async def replace_unique(
        self, path: str, old_text: str, new_text: str
    ) -> ToolResult:
        return await self._invoke(self.context.replace_unique, path, old_text, new_text)

    async def run(self, argv: Sequence[str], **kwargs: object) -> ToolResult:
        return await self._invoke(self.context.run, argv, **kwargs)

    async def cancel(self) -> None:
        if self._context is not None:
            await asyncio.to_thread(self._context.cancel)

    async def reconnect(self) -> "AsyncAgentContext":
        if self._context is not None:
            await asyncio.to_thread(self._context.close)
        self._context = await asyncio.to_thread(self._factory)
        return self

    async def close(self) -> None:
        if self._context is not None:
            await asyncio.to_thread(self._context.close)

    async def __aenter__(self) -> "AsyncAgentContext":
        return await self.open()

    async def __aexit__(self, exc_type: object, exc: object, traceback: object) -> None:
        await self.close()


__all__ = [
    "AGENT_TOOLS_INTERFACE_VERSION",
    "AGENT_TOOLS_SCHEMA_VERSION",
    "AGENT_TOOLS_TRANSPORT_VERSION",
    "AgentContext",
    "AgentMetrics",
    "AgentPermissions",
    "AsyncAgentContext",
    "ExecutionPolicy",
    "ReadMode",
    "SUPPORTED_AGENT_TOOLS_ENGINE_VERSION",
    "ToolResult",
]

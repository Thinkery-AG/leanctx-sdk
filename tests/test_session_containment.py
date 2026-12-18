"""Session containment (Q13): what the SDK asks of the Engine binary and reports.

The stand-in Engine is a script run by this interpreter. On its own it has no
session starter, so the SDK must report reduced containment. With a real
Engine binary (``LEANCTX_INSTANCE_BIN``) the stand-in is started through that
binary's own session starter — the process an SDK gets from a real Engine —
and the Engine's containment itself is exercised.
"""

import hashlib
import json
import os
from pathlib import Path
import shlex
import stat
import sys
import tempfile
import time
import unittest
import unittest.mock

from leanctx_sdk import (
    AgentContext,
    ConfigurationError,
    ContextSession,
    ContextSource,
    InstanceExecutionError,
)
from leanctx_sdk._deprecation import instance_env as _instance_env
from leanctx_sdk.instance import SubprocessInstanceClient

_ENGINE_BIN = _instance_env("LEANCTX_INSTANCE_BIN")

_ACK = b'{"leanctx_session_containment":1}\n'
_PAYLOAD = b'{"payload": "\xc3\xa9", "n": 1}\n'

# A one-shot stand-in: optionally the acknowledgement, then fixed bytes, then
# the given exit code.
_ONE_SHOT = r'''
import os, sys
if {ack!r}:
    os.write(1, {ack_bytes!r})
os.write(1, {payload!r})
if {code!r}:
    os.write(2, b"engine: nonzero_exit\n")
sys.exit({code!r})
'''

_STAND_IN = r'''
import json, os, subprocess, sys

MODE = {mode!r}
ROOT = {root!r}
READ = ["ctx_compose", "ctx_glob", "ctx_read", "ctx_search", "ctx_symbol", "ctx_tree"]


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def publish(name, value):
    path = os.path.join(ROOT, name)
    with open(path + ".tmp", "w") as handle:
        handle.write(str(value))
    os.replace(path + ".tmp", path)


publish("containment.env", os.environ.get("LEAN_CTX_SESSION_CONTAINMENT", "<absent>"))
publish("instance.env", json.dumps(dict(os.environ), sort_keys=True))
if MODE == "ack":
    # What a session starter writes before the Engine exists.
    sys.stdout.write('{{"leanctx_session_containment":1}}\n')
    sys.stdout.flush()
hello = json.loads(sys.stdin.readline())
# Ignores SIGTERM and holds this process's output: only a group SIGKILL ends it.
descendant = subprocess.Popen(
    [sys.executable, "-c",
     "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"],
    stdin=subprocess.DEVNULL,
)
publish("descendant.pid", descendant.pid)
send(dict(id=hello["id"], ok=True, result=dict(
    agent_tools_interface_version="1.0.0", allow_exec=False, allow_write=False,
    capabilities=READ, engine_version="3.11.0", schema_version=1,
    transport_version=1)))
if MODE == "exit":
    os._exit(0)
for line in sys.stdin:
    request = json.loads(line)
    if request["op"] == "close":
        send(dict(id=request["id"], ok=True, result=dict()))
        break
'''


def _alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _gone(pid, seconds=3.0):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if not _alive(pid):
            return True
        time.sleep(0.01)
    return False


class SessionContainmentTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = os.path.realpath(self.directory.name)
        self.contexts = []

    def tearDown(self):
        for context in self.contexts:
            try:
                context.cancel()
            except Exception:
                pass
        path = os.path.join(self.root, "descendant.pid")
        if os.path.exists(path):
            try:
                os.kill(int(Path(path).read_text()), 9)
            except (ProcessLookupError, ValueError):
                pass
        self.directory.cleanup()

    def stand_in(self, mode):
        script = os.path.join(self.root, "stand-in-engine.py")
        with open(script, "w", encoding="utf-8") as handle:
            handle.write("#!" + sys.executable + "\n")
            handle.write(_STAND_IN.format(mode=mode, root=self.root))
        os.chmod(script, 0o700)
        return script

    def through_session_starter(self, stand_in):
        wrapper = os.path.join(self.root, "contained-engine")
        with open(wrapper, "w", encoding="utf-8") as handle:
            handle.write(
                "#!/bin/sh\nexec "
                + shlex.quote(os.path.realpath(_ENGINE_BIN))
                + " __session-starter --ack --watch-parent -- "
                + shlex.quote(stand_in)
                + ' "$@"\n'
            )
        os.chmod(wrapper, 0o700)
        return wrapper

    def open(self, binary):
        context = AgentContext(self.root, instance_binary=binary, timeout=5.0)
        self.contexts.append(context)
        return context

    def published(self, name):
        deadline = time.monotonic() + 3
        path = os.path.join(self.root, name)
        while time.monotonic() < deadline:
            if os.path.exists(path):
                return Path(path).read_text()
            time.sleep(0.01)
        self.fail("stand-in Engine did not publish " + name)

    @unittest.skipIf(os.name == "nt", "session containment is requested on POSIX only")
    def test_an_engine_without_the_starter_is_reported_as_unavailable(self):
        context = self.open(self.stand_in("serve"))
        # The request reached the binary; it has no starter and says nothing.
        self.assertEqual(self.published("containment.env"), "1")
        self.assertEqual(context.session_containment, "unavailable")
        context.close()

    @unittest.skipUnless(
        _ENGINE_BIN and os.name != "nt", "needs a real LeanCTX instance binary (LEANCTX_INSTANCE_BIN)"
    )
    def test_the_starter_acknowledges_and_hides_its_request_from_the_engine(self):
        context = self.open(self.through_session_starter(self.stand_in("serve")))
        self.assertEqual(context.session_containment, "engine-starter")
        self.assertEqual(self.published("containment.env"), "<absent>")
        context.close()

    @unittest.skipUnless(
        _ENGINE_BIN and os.name != "nt", "needs a real LeanCTX instance binary (LEANCTX_INSTANCE_BIN)"
    )
    def test_the_starter_ends_what_an_engine_that_exits_first_leaves_behind(self):
        context = self.open(self.through_session_starter(self.stand_in("exit")))
        descendant = int(self.published("descendant.pid"))
        # Nothing is asked of the SDK: the starter ends the Engine's group
        # before it exits itself.
        self.assertTrue(_gone(descendant), "the descendant outlived its Engine")
        self.assertEqual(context.session_containment, "engine-starter")

    @unittest.skipUnless(
        _ENGINE_BIN and os.name != "nt", "needs a real LeanCTX instance binary (LEANCTX_INSTANCE_BIN)"
    )
    def test_ending_the_starter_ends_the_engines_tree(self):
        context = self.open(self.through_session_starter(self.stand_in("serve")))
        descendant = int(self.published("descendant.pid"))
        self.assertTrue(_alive(descendant))
        # The SDK ends the process it started — the starter. The guard the
        # starter attached to the Engine's group ends the Engine and the
        # SIGTERM-ignoring descendant.
        context.cancel()
        self.assertTrue(_gone(descendant), "the descendant outlived the session")


    @unittest.skipIf(os.name == "nt", "session containment is requested on POSIX only")
    def test_an_acknowledging_stand_in_is_reported_and_its_line_is_not_a_response(self):
        # Hermetic: the stand-in writes the starter's line itself. The hello
        # that follows is still accepted, so the line was not taken for a
        # response.
        context = self.open(self.stand_in("ack"))
        self.assertEqual(context.session_containment, "engine-starter")
        context.close()


# Records the environment it was started with, then answers a fixed line.
_ENV_RECORDER = r'''
import json, os, sys
with open({path!r}, "w") as handle:
    json.dump(dict(os.environ), handle, sort_keys=True)
os.write(1, b"{{}}\n")
'''

_STORAGE_NAMES = {
    "LEAN_CTX_CONFIG_DIR", "LEAN_CTX_DATA_DIR", "LEAN_CTX_STATE_DIR", "LEAN_CTX_CACHE_DIR",
    "HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
    "XDG_CACHE_HOME", "DO_NOT_TRACK", "LEAN_CTX_TELEMETRY",
}


@unittest.skipIf(os.name == "nt", "the recorder is started as a POSIX script")
class InstanceStorageTests(unittest.TestCase):
    """storage_root and telemetry: what the instance is started with."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = os.path.realpath(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def recorded_env(self, **options):
        script = os.path.join(self.root, "env-recorder.py")
        record = os.path.join(self.root, "env.json")
        with open(script, "w", encoding="utf-8") as handle:
            handle.write("#!" + sys.executable + "\n")
            handle.write(_ENV_RECORDER.format(path=record))
        os.chmod(script, 0o700)
        client = SubprocessInstanceClient(script, timeout=10.0, **options)
        client._run("context-view", self.root, os.path.join(self.root, "request.json"))
        with open(record, encoding="utf-8") as handle:
            env = json.load(handle)
        # macOS adds its text-encoding hint to every process it starts.
        env.pop("__CF_USER_TEXT_ENCODING", None)
        return env

    def test_the_default_environment_is_unchanged(self):
        self.assertEqual(
            self.recorded_env(),
            {"LANG": "C", "LC_ALL": "C", "LEAN_CTX_SESSION_CONTAINMENT": "1",
             "PYTHONHASHSEED": "0", "TZ": "UTC"},
        )

    def test_a_storage_root_places_every_store_in_private_directories(self):
        store = os.path.join(self.root, "store")
        env = self.recorded_env(storage_root=store, telemetry=False)
        for name, sub in (("LEAN_CTX_CONFIG_DIR", "config"), ("LEAN_CTX_DATA_DIR", "data"),
                          ("LEAN_CTX_STATE_DIR", "state"), ("LEAN_CTX_CACHE_DIR", "cache"),
                          ("HOME", "home")):
            self.assertEqual(env[name], os.path.join(store, sub))
            self.assertEqual(stat.S_IMODE(os.lstat(env[name]).st_mode), 0o700)
        for name in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
            self.assertTrue(env[name].startswith(os.path.join(store, "home") + os.sep))
        self.assertEqual((env["DO_NOT_TRACK"], env["LEAN_CTX_TELEMETRY"]), ("1", "0"))
        # An allowlist: nothing else from this process reaches the instance.
        self.assertEqual(set(env) - _STORAGE_NAMES - {"USERPROFILE"},
                         {"LANG", "LC_ALL", "LEAN_CTX_SESSION_CONTAINMENT", "PYTHONHASHSEED", "TZ"})

    def test_telemetry_opt_out_alone_keeps_the_default_stores(self):
        env = self.recorded_env(telemetry=False)
        self.assertEqual((env["DO_NOT_TRACK"], env["LEAN_CTX_TELEMETRY"]), ("1", "0"))
        self.assertFalse({"HOME", "LEAN_CTX_DATA_DIR"} & set(env))

    def test_invalid_options_are_refused(self):
        for options in ({"storage_root": "relative/store"}, {"storage_root": ""},
                        {"storage_root": os.path.join(self.root, "missing", "store")},
                        {"telemetry": "no"}):
            with self.subTest(options=options), self.assertRaises(ConfigurationError):
                SubprocessInstanceClient("lean-ctx", **options)
        # A store directory that is a link elsewhere is refused before the start.
        os.mkdir(os.path.join(self.root, "store"))
        os.symlink(self.root, os.path.join(self.root, "store", "data"))
        with self.assertRaises(ConfigurationError):
            self.recorded_env(storage_root=os.path.join(self.root, "store"))
        with self.assertRaises(ConfigurationError):
            ContextSession("t", project_root=self.root, instance=SubprocessInstanceClient(),
                           storage_root=os.path.join(self.root, "store"))

    def test_agent_context_storage_root_replaces_inherited_stores(self):
        script = os.path.join(self.root, "stand-in-engine.py")
        with open(script, "w", encoding="utf-8") as handle:
            handle.write("#!" + sys.executable + "\n")
            handle.write(_STAND_IN.format(mode="serve", root=self.root))
        os.chmod(script, 0o700)
        store = os.path.join(self.root, "store")
        inherited = {"LEAN_CTX_DATA_DIR": os.path.join(self.root, "inherited")}
        with unittest.mock.patch.dict(os.environ, inherited):
            context = AgentContext(self.root, instance_binary=script, timeout=5.0,
                                   storage_root=store, telemetry=False)
        try:
            deadline = time.monotonic() + 3
            path = os.path.join(self.root, "instance.env")
            while not os.path.exists(path) and time.monotonic() < deadline:
                time.sleep(0.01)
            env = json.loads(Path(path).read_text())
        finally:
            context.cancel()
            pid = os.path.join(self.root, "descendant.pid")
            if os.path.exists(pid):
                try:
                    os.kill(int(Path(pid).read_text()), 9)
                except (ProcessLookupError, ValueError):
                    pass
        self.assertEqual(env["LEAN_CTX_DATA_DIR"], os.path.join(store, "data"))
        self.assertEqual(env["HOME"], os.path.join(store, "home"))
        self.assertEqual(env["DO_NOT_TRACK"], "1")

    @unittest.skipUnless(_ENGINE_BIN, "needs a real LeanCTX instance binary (LEANCTX_INSTANCE_BIN)")
    def test_a_real_instance_keeps_the_view_and_its_receipts_inside_the_root(self):
        project = os.path.join(self.root, "project")
        os.mkdir(project)
        marker = "storage-root " + os.urandom(16).hex()
        Path(project, "README.md").write_text(marker + "\n", encoding="utf-8")
        store = os.path.join(self.root, "store")
        session = ContextSession(
            "inspect", project_root=project, storage_root=store, telemetry=False)
        session._engine.instance_binary = _ENGINE_BIN
        view = session.prepare(ContextSource("README.md", project_root=project))
        self.assertIn(marker, view.require_text())
        self.assertTrue(session.complete({"ok": True}, outcome="completed").verify())
        written = [p for p in Path(store).rglob("*") if p.is_file()]
        holding = [p for p in written if marker.encode() in p.read_bytes()]
        self.assertTrue(holding, "the view text was not kept under the storage root")
        self.assertEqual(list(Path(store, "home").iterdir()), [])
        # The same content-addressed view is absent from every default store.
        names = {p.name for p in holding}
        home = Path.home()
        for default in (home / ".lean-ctx", home / ".local/share/lean-ctx",
                        home / "Library/Application Support/lean-ctx"):
            for name in names:
                self.assertFalse(
                    (default / "engine-interface/v1/outputs" / name).exists(), default)


@unittest.skipIf(os.name == "nt", "session containment is requested on POSIX only")
class OneShotSessionContainmentTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = os.path.realpath(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def client(self, *, ack, code=0):
        script = os.path.join(self.root, "one-shot-engine.py")
        with open(script, "w", encoding="utf-8") as handle:
            handle.write("#!" + sys.executable + "\n")
            handle.write(
                _ONE_SHOT.format(ack=ack, ack_bytes=_ACK, payload=_PAYLOAD, code=code)
            )
        os.chmod(script, 0o700)
        return SubprocessInstanceClient(script, timeout=10.0)

    def run_once(self, client):
        return client._run("context-view", self.root, os.path.join(self.root, "request.json"))

    def test_without_an_acknowledgement_the_bytes_are_unchanged(self):
        client = self.client(ack=False)
        self.assertEqual(client.last_session_containment, "unavailable")
        self.assertEqual(self.run_once(client), _PAYLOAD)
        self.assertEqual(client.last_session_containment, "unavailable")

    def test_an_acknowledgement_is_stripped_and_the_payload_is_identical(self):
        client = self.client(ack=True)
        self.assertEqual(self.run_once(client), _PAYLOAD)
        self.assertEqual(client.last_session_containment, "engine-starter")

    def test_a_failed_run_still_records_the_acknowledgement(self):
        client = self.client(ack=True, code=3)
        with self.assertRaises(InstanceExecutionError):
            self.run_once(client)
        self.assertEqual(client.last_session_containment, "engine-starter")


if __name__ == "__main__":
    unittest.main()

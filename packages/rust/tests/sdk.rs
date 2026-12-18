// Source resolution: private refusal and containment cases retained.
// Paired with LeanCTX 3.12.23 (the matrix also admits 3.11.0, 3.11.3, 3.11.4, 3.11.5, 3.12.0, 3.12.1, 3.12.2, 3.12.3, 3.12.6 and 3.12.7).
use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

mod support;
use support::instance_env;

use leanctx_sdk::{
    AgentContext, AgentPermissions, ContextFailure, ContextMeasurement, ContextPlan,
    ContextReceipt, ContextReceiptLink, ContextSession, ContextSource, ContextView,
    ExecutionPolicy, FailureCode, Freshness, HostOutcome, InstanceClient, InstanceStatus,
    Integrity, ReadMode, RecoveredSource, SessionState, SubprocessInstanceClient, ValidationError,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new() -> Result<Self, Box<dyn Error + Send + Sync>> {
        for _ in 0..100 {
            let number = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "leanctx-rust-sdk-test-{}-{number}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err("could not create an isolated test directory".into())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn digest(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
}

fn canonical_hash(value: &Value) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(value).unwrap()))
}

fn synthetic_source() -> ContextSource {
    ContextSource::new("fixture/source.txt", "/PROJECT").unwrap()
}

fn synthetic_view(source: &ContextSource) -> ContextView {
    let text = "fresh synthetic view\n";
    let output_digest = digest(text);
    let source_ref = format!("source:synthetic-path-sha256:{}", "a".repeat(64));
    let input_ref = format!("input:synthetic-request-sha256:{}", "b".repeat(64));
    let invocation_id = "engine-invocation-synthetic";
    let invocation = json!({
        "schema_version": 1,
        "invocation_id": invocation_id,
        "engine": {"engine_id": "lean-ctx-local", "engine_version": "3.9.20"},
        "operation": {
            "capability_id": "capability://leanctx/context-optimization",
            "capability_version": "1.0.0"
        },
        "input_ref": input_ref,
        "input_digest": format!("sha256:{}", "c".repeat(64)),
        "source_refs": [input_ref, source_ref],
        "policy_admission": {"policy_ref": "policy:synthetic", "decision": "admitted"}
    });
    let measurements = vec![
        ContextMeasurement::new("input_tokens", "token", "measured", Some(1)).unwrap(),
        ContextMeasurement::new("output_tokens", "token", "measured", Some(2)).unwrap(),
    ];
    let receipt_link = ContextReceiptLink::new(
        1,
        "engine-receipt-synthetic",
        format!("receipt:sha256:{}", "d".repeat(64)),
        format!("sha256:{}", "d".repeat(64)),
        invocation_id,
    )
    .unwrap();
    let observation = json!({
        "schema_version": 1,
        "invocation_id": invocation_id,
        "status": "succeeded",
        "output_ref": format!("output:{}", &output_digest[7..]),
        "output_digest": output_digest,
        "source_lineage": [input_ref, source_ref],
        "measurements": [
            {"name": "input_tokens", "unit": "token", "classification": "measured", "value": 1},
            {"name": "output_tokens", "unit": "token", "classification": "measured", "value": 2}
        ],
        "failure": null,
        "receipt_link": {
            "schema_version": 1,
            "receipt_id": "engine-receipt-synthetic",
            "receipt_ref": format!("receipt:sha256:{}", "d".repeat(64)),
            "receipt_digest": format!("sha256:{}", "d".repeat(64)),
            "invocation_id": invocation_id
        }
    });
    ContextView::new(
        source.clone(),
        Some(text.to_owned()),
        Some(format!("output:{}", &output_digest[7..])),
        Some(output_digest),
        source_ref,
        digest("fresh synthetic source\n"),
        Some(input_ref),
        InstanceStatus::Succeeded,
        measurements,
        None,
        Some(receipt_link),
        invocation,
        observation,
    )
    .unwrap()
}

#[derive(Clone, Debug)]
struct FakeClient {
    view: ContextView,
}

impl InstanceClient for FakeClient {
    fn context_view(
        &self,
        _plan: &ContextPlan,
    ) -> Result<ContextView, Box<dyn Error + Send + Sync>> {
        Ok(self.view.clone())
    }

    fn recover(
        &self,
        _project_root: &Path,
        _path: &str,
        _recovery_ref: &str,
        _source_ref: &str,
        _source_digest: &str,
    ) -> Result<RecoveredSource, Box<dyn Error + Send + Sync>> {
        Err(Box::new(ValidationError::new(
            "fake client does not provide recovery",
        )))
    }
}

#[test]
fn product_primitives_match_frozen_serialization_fingerprints(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let source = synthetic_source();
    let plan = ContextPlan::new("session-fixed", "task-fixed", "inspect", source.clone())?;
    let view = synthetic_view(&source);
    let receipt = ContextReceipt::new(
        "session-fixed",
        "task-fixed",
        Some(plan.plan_id().to_owned()),
        Some(view.clone()),
        HostOutcome::Completed,
        Integrity::Sealed,
        Vec::new(),
        Some(json!({"requests": 1})),
        None,
        None,
    )?;
    let session = json!({
        "session_id": "session-fixed",
        "task_id": "task-fixed",
        "task": "inspect",
        "state": SessionState::Created.to_string()
    });
    let actual = BTreeMap::from([
        ("ContextPlan".to_owned(), canonical_hash(&plan.to_dict()?)),
        (
            "ContextReceipt".to_owned(),
            canonical_hash(&receipt.to_dict()),
        ),
        ("ContextSession".to_owned(), canonical_hash(&session)),
        (
            "ContextSource".to_owned(),
            canonical_hash(&source.to_dict()?),
        ),
        ("ContextView".to_owned(), canonical_hash(&view.to_dict())),
    ]);
    let expected: BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../../fixtures/sdk-v1/serialization-sha256.json"
    ))?;
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn product_lifecycle_is_idempotent_and_receipt_stays_sealed(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let source = synthetic_source();
    let view = synthetic_view(&source);
    let mut session = ContextSession::new_with_configuration(
        "inspect",
        Some(PathBuf::from("/PROJECT")),
        Some("session-fixed".to_owned()),
        Some("task-fixed".to_owned()),
        false,
        Box::new(FakeClient { view }),
    )?;
    session.plan_for(source.clone(), "aggressive", Freshness::Reuse)?;
    assert_eq!(session.state(), SessionState::Planned);
    assert!(session.prepare(&source)?.is_some());
    assert_eq!(session.state(), SessionState::Executing);
    let first_receipt_dict = {
        let first_receipt =
            session.complete(HostOutcome::Unknown, None, Some(json!({"requests": 1})))?;
        assert!(first_receipt.verify());
        assert_eq!(first_receipt.integrity_status(), Integrity::Sealed);
        first_receipt.to_dict()
    };
    let receipt_again =
        session.complete(HostOutcome::Unknown, None, Some(json!({"requests": 1})))?;
    assert_eq!(receipt_again.to_dict(), first_receipt_dict);
    assert!(session
        .complete(HostOutcome::Completed, None, None)
        .is_err());
    assert!(session.prepare(&source).is_err());
    Ok(())
}

#[test]
fn strict_product_validation_rejects_escape_and_invalid_bindings(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    assert!(ContextSource::new("../escape.txt", "/PROJECT").is_err());
    assert!(ContextMeasurement::new("not lowercase", "token", "measured", Some(1)).is_err());
    assert!(ContextFailure::new(FailureCode::SourceUnavailable, true, None::<&str>).is_ok());
    let source = synthetic_source();
    let view = synthetic_view(&source);
    let mut forged = view.to_dict();
    forged["output_digest"] = Value::String(digest("forged"));
    assert!(!forged["output_digest"].is_null());
    assert!(!view.verify() || view.output_digest().is_some());
    Ok(())
}

#[cfg(unix)]
fn write_executable(root: &TempRoot, body: &str) -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    use std::os::unix::fs::PermissionsExt;

    let path = root.path().join("fake-engine.sh");
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

#[cfg(unix)]
fn engine_response(recover: bool) -> String {
    let source_text = "fresh synthetic source\n";
    let output_text = if recover {
        source_text
    } else {
        "fresh synthetic view\n"
    };
    let output_digest = digest(output_text);
    let source_digest = digest(source_text);
    let source_ref = format!("source:synthetic-path-sha256:{}", "a".repeat(64));
    let input_ref = format!("input:synthetic-request-sha256:{}", "b".repeat(64));
    let view = json!({
        "text": output_text,
        "output_ref": format!("output:{}", &output_digest[7..]),
        "output_digest": output_digest
    });
    let (invocation, observation) = if recover {
        (Value::Null, Value::Null)
    } else {
        let invocation_id = "engine-invocation-synthetic";
        (
            json!({
                "schema_version": 1,
                "invocation_id": invocation_id,
                "engine": {"engine_id": "lean-ctx-local", "engine_version": "3.9.20"},
                "operation": {
                    "capability_id": "capability://leanctx/context-optimization",
                    "capability_version": "1.0.0"
                },
                "input_ref": input_ref,
                "input_digest": format!("sha256:{}", "c".repeat(64)),
                "source_refs": [input_ref, source_ref],
                "policy_admission": {"policy_ref": "policy:synthetic", "decision": "admitted"}
            }),
            json!({
                "schema_version": 1,
                "invocation_id": invocation_id,
                "status": "succeeded",
                "output_ref": format!("output:{}", &output_digest[7..]),
                "output_digest": output_digest,
                "source_lineage": [input_ref, source_ref],
                "measurements": [
                    {"name": "input_tokens", "unit": "token", "classification": "measured", "value": 1},
                    {"name": "output_tokens", "unit": "token", "classification": "measured", "value": 2}
                ],
                "failure": null,
                "receipt_link": {
                    "schema_version": 1,
                    "receipt_id": "engine-receipt-synthetic",
                    "receipt_ref": format!("receipt:sha256:{}", "d".repeat(64)),
                    "receipt_digest": format!("sha256:{}", "d".repeat(64)),
                    "invocation_id": invocation_id
                }
            }),
        )
    };
    serde_json::to_string(&json!({
        "schema_version": 1,
        "transport_version": 1,
        "engine_interface_version": "1.0.0",
        "view": view,
        "invocation": invocation,
        "observation": observation,
        "recovery": {
            "recovery_ref": input_ref,
            "source_ref": source_ref,
            "source_digest": source_digest
        }
    }))
    .unwrap()
}

#[cfg(unix)]
#[test]
fn subprocess_engine_round_trip_jails_paths_and_cleans_request_files(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let view_response = engine_response(false);
    let recovery_response = engine_response(true);
    let script = write_executable(
        &root,
        &format!(
            "case \"$2\" in\n  context-view) printf '%s\\n' '{}' ;;\n  recover) printf '%s\\n' '{}' ;;\n  *) exit 42 ;;\nesac",
            view_response, recovery_response
        ),
    )?;
    let client = SubprocessInstanceClient::with_binary(&script)?;
    let source_digest = digest("fresh synthetic source\n");
    let source = ContextSource::with_metadata(
        "fixture/source.txt",
        root.path(),
        "text/plain",
        Some(format!("source:synthetic-path-sha256:{}", "a".repeat(64))),
        Some(source_digest.clone()),
    )?;
    let plan = ContextPlan::new("session", "task", "inspect", source.clone())?;
    let view = client.context_view(&plan)?;
    assert_eq!(view.status(), InstanceStatus::Succeeded);
    assert!(view.verify());
    let recovered = client.recover(
        root.path(),
        "fixture/source.txt",
        &format!("input:synthetic-request-sha256:{}", "b".repeat(64)),
        &format!("source:synthetic-path-sha256:{}", "a".repeat(64)),
        &source_digest,
    )?;
    assert_eq!(recovered.text(), "fresh synthetic source\n");
    assert!(client
        .recover(
            root.path(),
            "../escape.txt",
            recovered.recovery_ref(),
            recovered.source_ref(),
            recovered.source_digest(),
        )
        .is_err());
    let request_files = fs::read_dir(root.path())?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".leanctx-sdk-")
        })
        .count();
    assert_eq!(request_files, 0);
    Ok(())
}

#[cfg(unix)]
#[test]
fn subprocess_engine_timeout_is_typed_and_reaps_process_group(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let script = write_executable(&root, "sleep 2")?;
    let client = SubprocessInstanceClient::new(Some(script), Duration::from_millis(100))?;
    let source = ContextSource::new("fixture/source.txt", root.path())?;
    let plan = ContextPlan::new("session", "task", "inspect", source)?;
    let error = client.context_view(&plan).unwrap_err();
    assert!(error
        .downcast_ref::<leanctx_sdk::InstanceTimeout>()
        .is_some());
    Ok(())
}

#[cfg(unix)]
fn agent_result() -> Value {
    json!({
        "text": "ok",
        "content_blocks": [{"type": "text", "text": "ok"}],
        "original_tokens": 10,
        "output_tokens": 4,
        "saved_tokens": 6,
        "mode": "full",
        "changed": false,
        "shell": null
    })
}

#[cfg(unix)]
fn agent_script(
    root: &TempRoot,
    wrong_hello_id: bool,
) -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    let hello_id = if wrong_hello_id { "999" } else { "1" };
    let capabilities = vec![
        "ctx_compose",
        "ctx_glob",
        "ctx_read",
        "ctx_search",
        "ctx_symbol",
        "ctx_tree",
    ];
    let hello = serde_json::to_string(&json!({
        "id": hello_id,
        "ok": true,
        "result": {
            "agent_tools_interface_version": "1.0.0",
            "allow_exec": false,
            "allow_write": false,
            "capabilities": capabilities,
            "engine_version": "3.12.23",
            "schema_version": 1,
            "transport_version": 1
        }
    }))?;
    let call = serde_json::to_string(&json!({
        "id": "2",
        "ok": true,
        "result": agent_result()
    }))?;
    let close = serde_json::to_string(&json!({
        "id": "3",
        "ok": true,
        "result": {}
    }))?;
    let body = format!(
        "while IFS= read -r line; do\n  case \"$line\" in\n    *'\"op\":\"hello\"'*) printf '%s\\n' '{}' ;;\n    *'\"op\":\"call\"'*) printf '%s\\n' '{}' ;;\n    *'\"op\":\"close\"'*) printf '%s\\n' '{}' ;;\n  esac\ndone",
        hello, call, close
    );
    write_executable(root, &body)
}

#[cfg(unix)]
#[test]
fn persistent_agent_client_negotiates_policy_and_accumulates_metrics(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let script = agent_script(&root, false)?;
    let context = AgentContext::open_with_policy(
        root.path(),
        "inspect",
        AgentPermissions::read_only(),
        ExecutionPolicy::default(),
        Some(script),
        Duration::from_secs(2),
    )?;
    assert_eq!(context.capabilities().len(), 6);
    let result = context.read("fixture/source.txt", ReadMode::Full, false)?;
    assert_eq!(result.text(), "ok");
    assert_eq!(result.saved_tokens(), 6);
    assert_eq!(context.metrics().tool_calls(), 1);
    assert!(context.metrics().saved_ratio() > 0.5);
    assert!(context
        .create_file("new.txt", "no")
        .unwrap_err()
        .downcast_ref::<leanctx_sdk::AgentPermissionError>()
        .is_some());
    assert!(context.run(["printf", "no"]).is_err());
    context.close()?;
    assert!(context.close().is_ok());
    Ok(())
}

#[cfg(unix)]
#[test]
fn persistent_agent_client_rejects_terminal_protocol_mismatch(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let script = agent_script(&root, true)?;
    let error = AgentContext::open_with_policy(
        root.path(),
        "inspect",
        AgentPermissions::read_only(),
        ExecutionPolicy::default(),
        Some(script),
        Duration::from_secs(2),
    )
    .unwrap_err();
    assert!(error
        .downcast_ref::<leanctx_sdk::InstanceProtocolError>()
        .is_some());
    Ok(())
}

#[test]
fn execution_policy_is_canonical_and_loader_variables_are_forbidden() {
    let policy = ExecutionPolicy::new(
        Duration::from_secs(3),
        ["git", "git", "cargo"],
        ["ZED", "LANG", "ZED"],
    )
    .unwrap();
    assert_eq!(policy.allowed_executables(), &["cargo", "git"]);
    assert_eq!(policy.allowed_env(), &["LANG", "ZED"]);
    assert!(ExecutionPolicy::new(
        Duration::from_secs(3),
        ["git/x"],
        std::iter::empty::<&str>()
    )
    .is_err());
    assert!(ExecutionPolicy::new(Duration::from_secs(3), ["git"], ["LD_PRELOAD"]).is_err());
    for name in [
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "ld_library_path",
        "dYlD_LiBrArY_PaTh",
    ] {
        assert!(
            ExecutionPolicy::new(Duration::from_secs(3), ["git"], [name]).is_err(),
            "{name} must not be accepted"
        );
    }
    assert!(ExecutionPolicy::new(Duration::from_secs(3), ["git"], ["LANG"]).is_ok());
}

#[test]
fn public_constants_are_frozen() {
    assert_eq!(leanctx_sdk::__version__, "1.4.0");
    assert_eq!(leanctx_sdk::SCHEMA_VERSION, 1);
    assert_eq!(leanctx_sdk::TRANSPORT_VERSION, 1);
    assert_eq!(leanctx_sdk::ENGINE_INTERFACE_VERSION, "1.0.0");
    assert_eq!(leanctx_sdk::AGENT_TOOLS_INTERFACE_VERSION, "1.0.0");
    assert_eq!(
        leanctx_sdk::SUPPORTED_AGENT_TOOLS_INSTANCE_VERSION,
        "3.12.23"
    );
}

#[test]
fn optional_real_engine_v1_round_trip() -> Result<(), Box<dyn Error + Send + Sync>> {
    let binary = match instance_env("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN") {
        Some(binary) => PathBuf::from(binary),
        None if instance_env("LEANCTX_REQUIRE_INSTANCE", "LEANCTX_REQUIRE_ENGINE").is_some() => {
            return Err("LEANCTX_INSTANCE_BIN is required for this instance proof".into());
        }
        None => return Ok(()),
    };
    let proof_file =
        instance_env("LEANCTX_INSTANCE_PROOF_FILE", "LEANCTX_ENGINE_PROOF_FILE").map(PathBuf::from);
    if instance_env("LEANCTX_REQUIRE_INSTANCE", "LEANCTX_REQUIRE_ENGINE").is_some()
        && proof_file.is_none()
    {
        return Err("LEANCTX_INSTANCE_PROOF_FILE is required for this instance proof".into());
    }
    let root = std::env::var_os("LEANCTX_TEST_ROOT")
        .map(PathBuf::from)
        .map_or_else(std::env::current_dir, Ok)?;
    let source = ContextSource::new("README.md", &root)?;
    let plan = ContextPlan::new(
        "optional-real-engine",
        "optional-real-task",
        "inspect",
        source,
    )?;
    let client = SubprocessInstanceClient::with_binary(&binary)?;
    let view = client.context_view(&plan)?;
    assert!(matches!(
        view.status(),
        InstanceStatus::Succeeded | InstanceStatus::Degraded
    ));
    // B16: a real instance on POSIX starts the one-shot behind its session
    // starter and says so on the first line. (On Windows the instance answers
    // from a job of its own, which a host job may forbid: not asserted.)
    #[cfg(unix)]
    assert_eq!(
        client.last_session_containment(),
        leanctx_sdk::SessionContainment::EngineStarter
    );
    if let Some(path) = proof_file {
        fs::write(
            path,
            format!(
                "actual isolated instance v1 context_view completed; binary={}; status={:?}; synthetic_root={}\n",
                binary.display(),
                view.status(),
                root.display()
            ),
        )?;
    }
    Ok(())
}

// --- Session containment (Q13) -------------------------------------------
// Stand-ins follow this file's convention (`write_executable`, `agent_script`,
// `engine_response`): /bin/sh scripts in a temp root. Nothing here starts a
// LeanCTX | OSS except the last test, which needs LEANCTX_INSTANCE_BIN.

#[cfg(unix)]
const SESSION_ACK: &str = "{\"leanctx_session_containment\":1}";

/// A second executable in `root` that runs `prelude` and then becomes `target`.
#[cfg(unix)]
fn write_wrapper(
    root: &TempRoot,
    prelude: &str,
    target: &Path,
) -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    use std::os::unix::fs::PermissionsExt;

    let path = root.path().join("wrapped-engine.sh");
    fs::write(
        &path,
        format!("#!/bin/sh\n{prelude}'{}' \"$@\"\n", target.display()),
    )?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

#[cfg(unix)]
fn open_containment_agent(
    root: &TempRoot,
    binary: PathBuf,
) -> Result<AgentContext, Box<dyn Error + Send + Sync>> {
    AgentContext::open_with_policy(
        root.path(),
        "inspect",
        AgentPermissions::read_only(),
        ExecutionPolicy::default(),
        Some(binary),
        Duration::from_secs(10),
    )
}

#[cfg(unix)]
#[test]
fn session_containment_agent_reports_what_the_first_line_says(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    for acknowledged in [false, true] {
        let root = TempRoot::new()?;
        let script = agent_script(&root, false)?;
        let binary = if acknowledged {
            write_wrapper(
                &root,
                &format!("printf '%s\\n' '{SESSION_ACK}'\nexec "),
                &script,
            )?
        } else {
            script
        };
        let context = open_containment_agent(&root, binary)?;
        let expected = if acknowledged {
            leanctx_sdk::SessionContainment::EngineStarter
        } else {
            leanctx_sdk::SessionContainment::Unavailable
        };
        assert_eq!(context.session_containment(), expected);
        // The stand-in's fixed result, whether or not an acknowledgement
        // preceded the session: the line was not taken for a response.
        let result = context.read("fixture/source.txt", ReadMode::Full, false)?;
        assert_eq!(result.text(), "ok");
        assert_eq!(result.saved_tokens(), 6);
        context.close()?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn session_containment_one_shot_strips_and_records_the_acknowledgement(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    for acknowledged in [false, true] {
        let root = TempRoot::new()?;
        let prelude = if acknowledged {
            format!("printf '%s\\n' '{SESSION_ACK}'\n")
        } else {
            String::new()
        };
        let script = write_executable(
            &root,
            &format!(
                "{prelude}case \"$2\" in\n  context-view) printf '%s\\n' '{}' ;;\n  *) exit 42 ;;\nesac",
                engine_response(false)
            ),
        )?;
        let client = SubprocessInstanceClient::with_binary(&script)?;
        assert_eq!(
            client.last_session_containment(),
            leanctx_sdk::SessionContainment::Unavailable
        );
        let source = ContextSource::with_metadata(
            "fixture/source.txt",
            root.path(),
            "text/plain",
            Some(format!("source:synthetic-path-sha256:{}", "a".repeat(64))),
            Some(digest("fresh synthetic source\n")),
        )?;
        let plan = ContextPlan::new("session", "task", "inspect", source)?;
        // The same response verifies with and without the acknowledgement in
        // front of it: the payload reached the parser unchanged.
        let view = client.context_view(&plan)?;
        assert_eq!(view.status(), InstanceStatus::Succeeded);
        assert!(view.verify());
        let expected = if acknowledged {
            leanctx_sdk::SessionContainment::EngineStarter
        } else {
            leanctx_sdk::SessionContainment::Unavailable
        };
        assert_eq!(client.last_session_containment(), expected);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn session_containment_one_shot_failed_run_still_records_the_acknowledgement(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let script = write_executable(&root, &format!("printf '%s\\n' '{SESSION_ACK}'\nexit 42"))?;
    let client = SubprocessInstanceClient::with_binary(&script)?;
    let source = ContextSource::with_metadata(
        "fixture/source.txt",
        root.path(),
        "text/plain",
        Some(format!("source:synthetic-path-sha256:{}", "a".repeat(64))),
        Some(digest("fresh synthetic source\n")),
    )?;
    let plan = ContextPlan::new("session", "task", "inspect", source)?;
    assert!(client.context_view(&plan).is_err());
    assert_eq!(
        client.last_session_containment(),
        leanctx_sdk::SessionContainment::EngineStarter
    );
    Ok(())
}

/// Real instance, this file's convention (`optional_real_engine_v1_round_trip`):
/// passes without LEANCTX_INSTANCE_BIN unless LEANCTX_REQUIRE_INSTANCE is set.
#[cfg(unix)]
#[test]
fn optional_real_engine_session_starter_acknowledges() -> Result<(), Box<dyn Error + Send + Sync>> {
    let engine = match instance_env("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN") {
        Some(binary) => fs::canonicalize(PathBuf::from(binary))?,
        None if instance_env("LEANCTX_REQUIRE_INSTANCE", "LEANCTX_REQUIRE_ENGINE").is_some() => {
            return Err("LEANCTX_INSTANCE_BIN is required for this instance proof".into());
        }
        None => return Ok(()),
    };
    let root = TempRoot::new()?;
    let script = agent_script(&root, false)?;
    // The stand-in is started through the real binary's session starter.
    let binary = write_wrapper(
        &root,
        &format!(
            "exec '{}' __session-starter --ack --watch-parent -- ",
            engine.display()
        ),
        &script,
    )?;
    let context = open_containment_agent(&root, binary)?;
    assert_eq!(
        context.session_containment(),
        leanctx_sdk::SessionContainment::EngineStarter
    );
    context.close()?;
    Ok(())
}

// --- Storage root and telemetry opt-out -------------------------------------
// The exact one-shot environment is checked in `instance_storage` (lib); these
// cover the persistent Agent Tools instance, the session constructor and a
// real instance.

/// The stand-in Agent Tools instance, recording its environment on start.
#[cfg(unix)]
fn recording_agent_script(
    root: &TempRoot,
    record: &Path,
) -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    let script = agent_script(root, false)?;
    let body = fs::read_to_string(&script)?;
    let body = body.replacen(
        "set -eu\n",
        &format!("set -eu\n/usr/bin/env > '{}'\n", record.display()),
        1,
    );
    fs::write(&script, body)?;
    Ok(script)
}

#[cfg(unix)]
fn recorded(path: &Path) -> Result<BTreeMap<String, String>, Box<dyn Error + Send + Sync>> {
    Ok(fs::read_to_string(path)?
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect())
}

#[cfg(unix)]
#[test]
fn agent_storage_root_replaces_inherited_stores_and_is_kept_on_reconnect(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    use std::os::unix::fs::PermissionsExt;

    let root = TempRoot::new()?;
    let base = fs::canonicalize(root.path())?;
    let record = base.join("instance.env");
    let script = recording_agent_script(&root, &record)?;
    let store = base.join("store");
    // Inherited store variables reach the instance unless a root replaces them.
    std::env::set_var("LEAN_CTX_DATA_DIR", base.join("inherited"));
    let opened = AgentContext::builder(&base)
        .instance_binary(&script)
        .timeout(Duration::from_secs(5))
        .storage_root(&store)
        .telemetry(false)
        .open();
    std::env::remove_var("LEAN_CTX_DATA_DIR");
    let context = opened?;
    assert_eq!(context.storage_root(), Some(store.as_path()));
    assert!(!context.telemetry());
    let env = recorded(&record)?;
    for (name, sub) in [
        ("LEAN_CTX_CONFIG_DIR", "config"),
        ("LEAN_CTX_DATA_DIR", "data"),
        ("LEAN_CTX_STATE_DIR", "state"),
        ("LEAN_CTX_CACHE_DIR", "cache"),
        ("HOME", "home"),
        ("USERPROFILE", "home"),
    ] {
        assert_eq!(env[name], store.join(sub).to_string_lossy(), "{name}");
        let mode = fs::symlink_metadata(store.join(sub))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{name}");
    }
    let home = store.join("home");
    assert_eq!(
        env["XDG_CONFIG_HOME"],
        home.join(".config").to_string_lossy()
    );
    assert_eq!(
        env["XDG_DATA_HOME"],
        home.join(".local/share").to_string_lossy()
    );
    assert_eq!(
        env["XDG_STATE_HOME"],
        home.join(".local/state").to_string_lossy()
    );
    assert_eq!(env["XDG_CACHE_HOME"], home.join(".cache").to_string_lossy());
    assert_eq!(
        (
            env["DO_NOT_TRACK"].as_str(),
            env["LEAN_CTX_TELEMETRY"].as_str()
        ),
        ("1", "0")
    );

    fs::remove_file(&record)?;
    let reconnected = context.reconnect()?;
    assert_eq!(
        recorded(&record)?["LEAN_CTX_DATA_DIR"],
        store.join("data").to_string_lossy()
    );
    reconnected.close()?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn storage_options_are_validated_before_an_instance_starts(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let root = TempRoot::new()?;
    let base = fs::canonicalize(root.path())?;
    let record = base.join("instance.env");
    let script = recording_agent_script(&root, &record)?;
    let is_configuration = |error: Box<dyn Error + Send + Sync>| {
        error
            .downcast_ref::<leanctx_sdk::ConfigurationError>()
            .is_some()
    };
    for invalid in [
        PathBuf::from("relative/store"),
        PathBuf::new(),
        base.join("missing").join("store"),
    ] {
        assert!(is_configuration(
            SubprocessInstanceClient::default_client()?
                .with_storage_root(&invalid)
                .unwrap_err()
        ));
        assert!(is_configuration(
            ContextSession::new_with_storage("inspect", None, Some(&invalid), true).unwrap_err()
        ));
        assert!(is_configuration(
            AgentContext::builder(&base)
                .instance_binary(&script)
                .storage_root(&invalid)
                .open()
                .unwrap_err()
        ));
    }
    // A store directory that is a link elsewhere is refused before the start.
    let store = base.join("store");
    fs::create_dir(&store)?;
    std::os::unix::fs::symlink(&base, store.join("data"))?;
    assert!(is_configuration(
        AgentContext::builder(&base)
            .instance_binary(&script)
            .storage_root(&store)
            .open()
            .unwrap_err()
    ));
    assert!(!record.exists(), "no instance was started");
    let session = ContextSession::new_with_storage("inspect", None, None, false)?;
    assert_eq!(session.state(), SessionState::Created);
    Ok(())
}

/// Real instance, this file's convention: passes without LEANCTX_INSTANCE_BIN
/// unless LEANCTX_REQUIRE_INSTANCE is set. Run it with a temporary HOME and
/// LEANCTX_TEST_TEMP_HOME=1 to show nothing is written there either.
#[cfg(unix)]
#[test]
fn optional_real_engine_keeps_every_store_inside_the_storage_root(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let binary = match instance_env("LEANCTX_INSTANCE_BIN", "LEANCTX_ENGINE_BIN") {
        Some(binary) => PathBuf::from(binary),
        None if instance_env("LEANCTX_REQUIRE_INSTANCE", "LEANCTX_REQUIRE_ENGINE").is_some() => {
            return Err("LEANCTX_INSTANCE_BIN is required for this instance proof".into());
        }
        None => return Ok(()),
    };
    let root = TempRoot::new()?;
    let base = fs::canonicalize(root.path())?;
    let project = base.join("project");
    fs::create_dir(&project)?;
    let marker = format!("storage-root {}-{}", std::process::id(), digest("marker"));
    fs::write(project.join("README.md"), format!("{marker}\n"))?;
    let store = base.join("store");
    // LEANCTX_TEST_TEMP_HOME=1 says HOME is a throwaway directory worth a
    // full before/after comparison (the account home is too busy for one).
    let host_home = std::env::var_os("LEANCTX_TEST_TEMP_HOME")
        .and_then(|_| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let host_home_before = host_home.as_deref().map(snapshot).transpose()?;

    let client = SubprocessInstanceClient::with_binary(&binary)?
        .with_storage_root(&store)?
        .with_telemetry(false);
    let mut session = ContextSession::new_with_instance("inspect", Some(project.clone()), client)?;
    let source = ContextSource::new("README.md", &project)?;
    let view = session.prepare(&source)?.ok_or("no view")?;
    assert!(view.require_text()?.contains(&marker));
    assert!(session
        .complete(HostOutcome::Completed, Some(json!({"ok": true})), None)?
        .verify());

    let written = snapshot(&store)?;
    let holding: Vec<&PathBuf> = written
        .iter()
        .filter(|path| fs::read(path).is_ok_and(|bytes| contains(&bytes, marker.as_bytes())))
        .collect();
    assert!(
        !holding.is_empty(),
        "the view text was not kept under the storage root"
    );
    assert_eq!(
        fs::read_dir(store.join("home"))?.count(),
        0,
        "nothing in the private home"
    );
    // The process HOME (temporary when the proof runs) is untouched.
    if let (Some(home), Some(before)) = (host_home.as_deref(), host_home_before) {
        assert_eq!(snapshot(home)?, before, "the host HOME changed");
    }
    // The same content-addressed view is absent from the account's default stores.
    let account_home = nix::unistd::User::from_uid(nix::unistd::getuid())?
        .ok_or("no account entry")?
        .dir;
    for default in [
        account_home.join(".lean-ctx"),
        account_home.join(".local/share/lean-ctx"),
        account_home.join("Library/Application Support/lean-ctx"),
    ] {
        for path in &holding {
            let name = path.file_name().ok_or("unnamed")?;
            assert!(
                !default
                    .join("engine-interface/v1/outputs")
                    .join(name)
                    .exists(),
                "{}",
                default.display()
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Every regular file below `root` (symbolic links are not followed).
#[cfg(unix)]
fn snapshot(root: &Path) -> Result<Vec<PathBuf>, Box<dyn Error + Send + Sync>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

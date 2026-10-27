//! The production query scheduler may run beside replicated execution only
//! when explicitly requested. The default remains PocketIC's serialized mode.

use candid::Principal;
use futures::future::join_all;
use ic_agent::{Agent, identity::BasicIdentity};
use pocket_ic::common::rest::{
    BlobCompression, RawCanisterCall, RawCanisterResult, RawEffectivePrincipal,
};
use pocket_ic::{PocketIc, PocketIcBuilder, Time};
use reqwest::{StatusCode, Url, blocking::Client};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;

const COUNTER_WAT: &str = r#"
(module
  (import "ic0" "msg_reply" (func $reply))
  (import "ic0" "msg_reply_data_append" (func $append (param i32 i32)))
  (import "ic0" "msg_arg_data_copy" (func $args (param i32 i32 i32)))
  (import "ic0" "performance_counter" (func $counter (param i32) (result i64)))
  (import "ic0" "stable64_read" (func $stable_read (param i64 i64 i64)))
  (memory (export "memory") 1)
  (global $value (mut i32) (i32.const 0))
  (func $read
    (i32.store (i32.const 0) (global.get $value))
    (call $append (i32.const 0) (i32.const 4))
    (call $reply))
  (func $increment
    (global.set $value (i32.add (global.get $value) (i32.const 1)))
    (call $read))
  (func (export "canister_update metered_write")
    (global.set $value (i32.add (global.get $value) (i32.const 1)))
    (i32.store (i32.const 0) (global.get $value))
    (i64.store (i32.const 8) (call $counter (i32.const 0)))
    (call $append (i32.const 0) (i32.const 16))
    (call $reply))
  (func (export "canister_query busy") (local $n i32)
    (call $args (i32.const 32) (i32.const 0) (i32.const 4))
    (local.set $n (i32.load (i32.const 32)))
    (loop $again
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br_if $again (local.get $n)))
    (call $read))
  (func (export "canister_query stable_value")
    (call $stable_read (i64.const 0) (i64.const 0) (i64.const 4))
    (call $append (i32.const 0) (i32.const 4))
    (call $reply))
  (export "canister_query read" (func $read))
  (export "canister_query inc_read" (func $increment))
  (export "canister_update write" (func $increment)))
"#;

struct Server {
    child: Child,
    url: Url,
    _directory: TempDir,
}

impl Server {
    fn start(concurrent: bool) -> Self {
        let binary = std::env::var_os("POCKET_IC_BIN")
            .map(PathBuf::from)
            .or_else(|| option_env!("CARGO_BIN_EXE_pocket-ic-server").map(PathBuf::from))
            .expect("set POCKET_IC_BIN to the server under test");
        let directory = tempfile::tempdir().unwrap();
        let port_file = directory.path().join("server.port");
        let mut command = Command::new(binary);
        command
            .arg("--port-file")
            .arg(&port_file)
            .args(["--ttl", "300", "--log-levels", "warn"])
            // The server under test must also execute its own sandbox modes.
            .env_remove("SANDBOX_BINARY")
            .env_remove("COMPILER_BINARY")
            .env_remove("LAUNCHER_BINARY")
            .stdout(Stdio::null());
        if concurrent {
            command.arg("--concurrent-queries");
        }
        let mut child = command.spawn().expect("start PocketIC server");
        let deadline = Instant::now() + Duration::from_secs(60);
        let url = loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "server exited at startup"
            );
            if let Ok(port) = std::fs::read_to_string(&port_file)
                && let Ok(port) = port.trim().parse::<u16>()
            {
                break Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("server did not publish its port");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        Self {
            child,
            url,
            _directory: directory,
        }
    }

    fn instance(&self, time: Time) -> PocketIc {
        PocketIcBuilder::new()
            .with_server_url(self.url.clone())
            .with_nns_subnet()
            .with_application_subnet()
            .with_initial_time(time)
            .build()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn http() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap()
}

fn install(pic: &PocketIc) -> Principal {
    let canister = pic.create_canister_on_subnet(None, None, pic.topology().get_app_subnets()[0]);
    pic.add_cycles(canister, 2_000_000_000_000);
    pic.install_canister(canister, wat::parse_str(COUNTER_WAT).unwrap(), vec![], None);
    canister
}

fn instance_url(pic: &PocketIc, path: &str) -> Url {
    pic.get_server_url()
        .join(&format!("instances/{}/{path}", pic.instance_id()))
        .unwrap()
}

fn call(canister: Principal, method: &str, payload: Vec<u8>) -> RawCanisterCall {
    RawCanisterCall {
        sender: Principal::anonymous().as_slice().to_vec(),
        canister_id: canister.as_slice().to_vec(),
        effective_principal: RawEffectivePrincipal::CanisterId(canister.as_slice().to_vec()),
        method: method.to_string(),
        payload,
        sender_info: None,
    }
}

fn busy_call(canister: Principal, loops: u32, nonce: u32) -> RawCanisterCall {
    let mut payload = loops.to_le_bytes().to_vec();
    payload.extend_from_slice(&nonce.to_le_bytes());
    call(canister, "busy", payload)
}

fn graph_url(server: &Url, result: &Value) -> Url {
    let mut url = server.join("read_graph/").unwrap();
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .push(result["state_label"].as_str().unwrap())
        .push(result["op_id"].as_str().unwrap());
    url
}

fn start_busy(pic: &PocketIc, canister: Principal, nonce: u32) -> Url {
    // This is below the native query instruction limit, but long enough to
    // establish an in-flight operation without relying on an arbitrary sleep.
    let response = http()
        .post(instance_url(pic, "read/query"))
        .header("processing-timeout-ms", "0")
        .json(&busy_call(canister, 400_000_000, nonce))
        .send()
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let graph = graph_url(&pic.get_server_url(), &response.json::<Value>().unwrap());
    assert_graph_pending(http().get(graph.clone()).send().unwrap(), &graph);
    graph
}

fn assert_graph_pending(response: reqwest::blocking::Response, graph: &Url) {
    let status = response.status();
    let body = response.text().unwrap();
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "unexpected graph response from {graph}: {body}"
    );
    let error: Value = serde_json::from_str(&body).unwrap_or_else(|error| {
        panic!("invalid graph response from {graph}: {error}; body={body}")
    });
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("state_label / op_id not found:")),
        "404 from {graph} did not identify a missing graph result: {body}"
    );
}

fn wait_graph(graph: &Url) -> RawCanisterResult {
    let deadline = Instant::now() + Duration::from_secs(120);
    let client = http();
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("query result was lost: {graph}"));
        let response = client
            .get(graph.clone())
            .timeout(remaining)
            .send()
            .unwrap_or_else(|error| panic!("polling {graph} failed: {error}"));
        if response.status() == StatusCode::OK {
            let body = response.text().unwrap();
            return serde_json::from_str(&body).unwrap_or_else(|error| {
                panic!("invalid query result from {graph}: {error}; body={body}")
            });
        }
        assert_graph_pending(response, graph);
        assert!(Instant::now() < deadline, "query result was lost: {graph}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn result_value(result: RawCanisterResult) -> u32 {
    let RawCanisterResult::Ok(bytes) = result else {
        panic!("query rejected: {result:?}");
    };
    u32::from_le_bytes(bytes.try_into().unwrap())
}

fn read(pic: &PocketIc, canister: Principal) -> u32 {
    u32::from_le_bytes(
        pic.query_call(canister, Principal::anonymous(), "read", vec![])
            .unwrap()
            .try_into()
            .unwrap(),
    )
}

#[test]
fn default_is_serialized_and_flag_allows_rounds_during_queries() {
    for concurrent in [false, true] {
        let server = Server::start(concurrent);
        let pic = server.instance(SystemTime::now().into());
        let canister = install(&pic);
        let graph = start_busy(&pic, canister, 0);
        let tick = http()
            .post(instance_url(&pic, "update/tick"))
            .header("processing-timeout-ms", "60000")
            .json(&json!({}))
            .send()
            .unwrap();
        if concurrent {
            assert_eq!(
                tick.status(),
                StatusCode::OK,
                "round was blocked by a query"
            );
            assert_eq!(
                http().get(graph.clone()).send().unwrap().status(),
                StatusCode::NOT_FOUND,
                "the round must complete while the long query is still executing"
            );
        } else {
            assert_eq!(tick.status(), StatusCode::CONFLICT);
        }
        assert_eq!(result_value(wait_graph(&graph)), 0);
        assert_eq!(read(&pic, canister), 0);
    }
}

#[test]
fn concurrent_mode_preserves_charges_freshness_and_query_write_isolation() {
    let time = Time::from(SystemTime::now());
    let mut charges = Vec::new();
    for concurrent in [false, true] {
        let server = Server::start(concurrent);
        let pic = server.instance(time);
        let canister = install(&pic);
        let before = pic.cycle_balance(canister);
        assert_eq!(read(&pic, canister), 0);
        assert_eq!(
            pic.query_call(canister, Principal::anonymous(), "inc_read", vec![])
                .unwrap(),
            1_u32.to_le_bytes()
        );
        assert_eq!(
            read(&pic, canister),
            0,
            "query writes leaked into replicated state"
        );
        assert_eq!(
            pic.cycle_balance(canister),
            before,
            "query changed the cycle balance"
        );
        let result = pic
            .update_call(canister, Principal::anonymous(), "metered_write", vec![])
            .unwrap();
        assert_eq!(
            read(&pic, canister),
            1,
            "completed update was not certified"
        );
        charges.push((before - pic.cycle_balance(canister), result));
        pic.tick();
        assert_eq!(read(&pic, canister), 1);
        // Administrative operations can commit state without executing a
        // replicated round. They must publish a fresh certified read view too.
        pic.set_stable_memory(
            canister,
            73_u32.to_le_bytes().to_vec(),
            BlobCompression::NoCompression,
        );
        assert_eq!(
            pic.query_call(canister, Principal::anonymous(), "stable_value", vec![])
                .unwrap(),
            73_u32.to_le_bytes(),
            "direct stable-memory commit was not visible to a query"
        );
    }
    assert_eq!(
        charges[0], charges[1],
        "query mode changed priced execution"
    );
}

#[test]
fn two_hundred_queries_do_not_block_replicated_execution() {
    let server = Server::start(true);
    let pic = server.instance(SystemTime::now().into());
    let canister = install(&pic);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let update = pocket_ic::nonblocking::PocketIc::new_from_existing_instance(
        server.url.clone(),
        pic.instance_id(),
        Some(120_000),
    );
    runtime.block_on(async {
        // Admission can execute inspect_message on the native query scheduler.
        // Admit this ingress first: its replicated execution must then progress
        // beside a saturated query queue without inventing ingress priority.
        let message = update
            .submit_call(canister, Principal::anonymous(), "write", vec![])
            .await
            .unwrap();
        let client = reqwest::Client::new();
        let url = instance_url(&pic, "read/query");
        let responses = join_all((0..200).map(|nonce| {
            client
                .post(url.clone())
                .header("processing-timeout-ms", "0")
                .json(&busy_call(canister, 60_000_000, nonce))
                .send()
        }))
        .await;
        let mut graphs = Vec::new();
        for response in responses {
            let response = response.unwrap();
            match response.status() {
                StatusCode::ACCEPTED => graphs.push(graph_url(
                    &server.url,
                    &response.json::<Value>().await.unwrap(),
                )),
                StatusCode::OK => {
                    response.json::<RawCanisterResult>().await.unwrap();
                }
                other => panic!("concurrent query admission failed: {other}"),
            }
        }
        assert!(
            !graphs.is_empty(),
            "the query load did not establish a backlog"
        );
        let reply = tokio::time::timeout(Duration::from_secs(30), update.await_call(message))
            .await
            .expect("replicated execution starved behind query traffic")
            .unwrap();
        assert_eq!(reply, 1_u32.to_le_bytes());
        let states = join_all(graphs.iter().map(|graph| client.get(graph.clone()).send())).await;
        assert!(
            states
                .iter()
                .any(|result| result.as_ref().unwrap().status() == StatusCode::NOT_FOUND),
            "replicated execution ran only after all 200 queries completed"
        );
        assert_eq!(
            update
                .query_call(canister, Principal::anonymous(), "read", vec![])
                .await
                .unwrap(),
            1_u32.to_le_bytes()
        );
        // Drain every detached query before the instance is dropped.
        let deadline = Instant::now() + Duration::from_secs(120);
        for graph in graphs {
            loop {
                let response = client.get(graph.clone()).send().await.unwrap();
                if response.status() == StatusCode::OK {
                    assert!(result_value(response.json().await.unwrap()) <= 1);
                    break;
                }
                assert_eq!(response.status(), StatusCode::NOT_FOUND);
                assert!(
                    Instant::now() < deadline,
                    "query result was lost under load"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });
}

#[test]
fn signed_http_queries_and_certified_reads_work_during_a_query() {
    let server = Server::start(true);
    let pic = server.instance(SystemTime::now().into());
    let canister = install(&pic);
    let subnet = pic.topology().get_app_subnets()[0];
    let agent = Agent::builder()
        .with_url(instance_url(&pic, ""))
        .with_identity(BasicIdentity::from_raw_key(&[37; 32]))
        .build()
        .unwrap();
    agent.set_root_key(pic.root_key().unwrap());

    // A fast path must retain HTTP signature validation as well as execution.
    let signed = agent.query(&canister, "read").sign().unwrap();
    let mut envelope: serde_cbor::Value = serde_cbor::from_slice(&signed.signed_query).unwrap();
    let serde_cbor::Value::Map(fields) = &mut envelope else {
        panic!("query envelope is not a map")
    };
    let serde_cbor::Value::Bytes(signature) = fields
        .get_mut(&serde_cbor::Value::Text("sender_sig".into()))
        .unwrap()
    else {
        panic!("missing query signature")
    };
    signature[0] ^= 1;
    let response = http()
        .post(instance_url(
            &pic,
            &format!("api/v2/canister/{canister}/query"),
        ))
        .header("content-type", "application/cbor")
        .body(serde_cbor::to_vec(&envelope).unwrap())
        .send()
        .unwrap();
    let status = response.status();
    let body = response.text().unwrap();
    // The native HTTP validator maps invalid signatures to 400, and supplies
    // the rejection reason in its body.
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "tampered query signature returned {status}: {body}"
    );
    assert!(
        body.to_ascii_lowercase().contains("signature"),
        "tampered query was rejected for another reason: {body}"
    );

    let graph = start_busy(&pic, canister, 1);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert_eq!(
            agent
                .query(&canister, "read")
                .call_with_verification()
                .await
                .unwrap(),
            0_u32.to_le_bytes()
        );
        assert_eq!(
            agent
                .read_state_canister_module_hash(canister)
                .await
                .unwrap(),
            ic_crypto_sha2::Sha256::hash(&wat::parse_str(COUNTER_WAT).unwrap())
        );
        assert_eq!(
            agent
                .read_state_subnet_metrics(subnet)
                .await
                .unwrap()
                .num_canisters,
            1
        );
    });
    assert_eq!(result_value(wait_graph(&graph)), 0);
    pic.update_call(canister, Principal::anonymous(), "write", vec![])
        .unwrap();
    runtime.block_on(async {
        assert_eq!(
            agent
                .query(&canister, "read")
                .call_with_verification()
                .await
                .unwrap(),
            1_u32.to_le_bytes()
        );
    });
}

#[test]
fn deleting_an_instance_drains_a_detached_query() {
    let server = Server::start(true);
    let pic = server.instance(SystemTime::now().into());
    let canister = install(&pic);
    let graph = start_busy(&pic, canister, 2);
    let identical = start_busy(&pic, canister, 2);
    assert_ne!(
        graph, identical,
        "overlapping identical queries share a polling slot"
    );
    let response = http().delete(instance_url(&pic, "")).send().unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        result_value(wait_graph(&graph)),
        0,
        "deletion lost a timed-out request's result"
    );
    assert_eq!(result_value(wait_graph(&identical)), 0);
    assert_eq!(
        http()
            .post(instance_url(&pic, "read/query"))
            .json(&call(canister, "read", vec![]))
            .send()
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
}

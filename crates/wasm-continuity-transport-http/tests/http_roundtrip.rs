//! Integration tests for the HTTP envelope transport.

use std::net::SocketAddr;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEnvelope, EnvelopeBody, Generation,
    LogicalEncoding, LogicalState, WorkloadId,
};
use wasm_continuity_transport_http::{HandoffAck, HttpClient, HttpServer, HttpTransportError};

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn sample_envelope() -> ContinuityEnvelope {
    EnvelopeBody::new(
        WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "counter".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"fake-component-bytes"),
        },
        LogicalState::new(LogicalEncoding::Json, b"{\"n\":42}".to_vec()),
    )
    .seal()
    .unwrap()
}

#[test]
fn roundtrip_over_loopback() {
    let envelope = sample_envelope();
    let expected_workload = envelope.body.workload_id;

    let (addr, join) = HttpServer::serve_one(loopback(), move |received| {
        assert_eq!(received.body.workload_id, expected_workload);
        received
            .verify_integrity()
            .expect("integrity checked before handler runs");
        HandoffAck::Activated {
            activated_generation: received.body.source_generation.next().unwrap(),
        }
    })
    .unwrap();

    let client = HttpClient::new(format!("http://{addr}/handoff"));
    let src_ack = client.source_handoff(&envelope).unwrap();
    let dst_ack = join.join().unwrap().unwrap();

    assert_eq!(
        src_ack,
        HandoffAck::Activated {
            activated_generation: Generation::new(2)
        }
    );
    assert_eq!(src_ack, dst_ack);
}

#[test]
fn integrity_failure_caught_at_server() {
    // Build a valid envelope, then tamper with the body so the destination's
    // integrity check trips.
    let mut envelope = sample_envelope();
    envelope.body.logical_state.bytes = b"{\"n\":999}".to_vec();

    let (addr, join) = HttpServer::serve_one(loopback(), |_env| {
        unreachable!("handler must not run when integrity check fails")
    })
    .unwrap();

    let client = HttpClient::new(format!("http://{addr}/handoff"));
    let src_ack = client.source_handoff(&envelope).unwrap();
    let dst_err = join.join().unwrap().unwrap_err();

    match src_ack {
        HandoffAck::Rejected { reason } => {
            assert!(reason.contains("integrity"), "unexpected reason: {reason}");
        }
        HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
    }
    assert!(matches!(dst_err, HttpTransportError::IntegrityFailure));
}

#[test]
fn handler_returned_rejected_reaches_client() {
    let (addr, join) = HttpServer::serve_one(loopback(), |_env| HandoffAck::Rejected {
        reason: "policy: destination declined".into(),
    })
    .unwrap();

    let client = HttpClient::new(format!("http://{addr}/handoff"));
    let src_ack = client.source_handoff(&sample_envelope()).unwrap();
    let dst_ack = join.join().unwrap().unwrap();

    match src_ack {
        HandoffAck::Rejected { reason } => {
            assert_eq!(reason, "policy: destination declined");
        }
        HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
    }
    assert_eq!(
        dst_ack,
        HandoffAck::Rejected {
            reason: "policy: destination declined".into()
        }
    );
}

#[test]
fn frame_cap_enforced_by_server() {
    // Cap the server at 128 bytes; a normal envelope is larger, so the
    // client should see a 413 surfaced as HttpTransportError::Wire.
    let (addr, join) = HttpServer::serve_one_with(loopback(), 128, |_env| {
        unreachable!("cap should trip before the handler runs")
    })
    .unwrap();

    // Client has a generous cap so it actually POSTs the bytes.
    let client = HttpClient::new(format!("http://{addr}/handoff"));
    let err = client.source_handoff(&sample_envelope()).unwrap_err();
    match err {
        HttpTransportError::Wire(msg) => {
            assert!(msg.contains("payload too large"), "unexpected msg: {msg}");
        }
        other => panic!("expected Wire, got {other:?}"),
    }

    let dst_err = join.join().unwrap().unwrap_err();
    match dst_err {
        HttpTransportError::Wire(msg) => {
            assert!(msg.contains("payload too large"), "unexpected msg: {msg}");
        }
        other => panic!("expected Wire on server, got {other:?}"),
    }
}

#[test]
fn wrong_verb_is_rejected() {
    let (addr, join) = HttpServer::serve_one(loopback(), |_env| {
        unreachable!("handler must not run for GET /handoff")
    })
    .unwrap();

    let response = reqwest::blocking::Client::new()
        .get(format!("http://{addr}/handoff"))
        .send()
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
    drop(response);

    let dst_err = join.join().unwrap().unwrap_err();
    assert!(matches!(dst_err, HttpTransportError::Server(_)));

    // Also verify the crate's own client surfaces a non-2xx status as
    // ::Client. We use POST here so the source_handoff code path runs and
    // rely on the server responding 404 for the wrong path (see next test)
    // to drive that branch — this test targets the verb branch only.
}

#[test]
fn wrong_path_is_rejected() {
    let (addr, join) = HttpServer::serve_one(loopback(), |_env| {
        unreachable!("handler must not run for POST /other")
    })
    .unwrap();

    let client = HttpClient::new(format!("http://{addr}/other"));
    let err = client.source_handoff(&sample_envelope()).unwrap_err();
    match err {
        HttpTransportError::Client(msg) => {
            assert!(msg.contains("404"), "unexpected msg: {msg}");
        }
        other => panic!("expected Client, got {other:?}"),
    }

    let dst_err = join.join().unwrap().unwrap_err();
    assert!(matches!(dst_err, HttpTransportError::Server(_)));
}

#[test]
fn handler_panic_surfaces_on_server_side() {
    let (addr, join) = HttpServer::serve_one(loopback(), |_env| {
        panic!("simulated handler failure")
    })
    .unwrap();

    let client = HttpClient::new(format!("http://{addr}/handoff"));
    let src_ack = client.source_handoff(&sample_envelope()).unwrap();
    let dst_err = join.join().unwrap().unwrap_err();

    match src_ack {
        HandoffAck::Rejected { reason } => {
            assert!(reason.contains("panic"), "unexpected reason: {reason}");
        }
        HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
    }
    match dst_err {
        HttpTransportError::Server(msg) => {
            assert!(msg.contains("panic"), "unexpected server msg: {msg}");
        }
        other => panic!("expected Server, got {other:?}"),
    }
}

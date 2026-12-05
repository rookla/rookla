//! The gateway against a mock Google OAuth endpoint and FCM API.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::signature::{RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use rookla_push::fcm::ServiceAccount;
use rookla_push::Config;
use serde_json::{json, Value};

/// A throwaway RSA key generated for these tests only.
const TEST_KEY: &str = include_str!("data/test-only-rsa-key.pem");

#[derive(Default)]
struct Google {
    token_requests: Mutex<u32>,
    messages: Mutex<Vec<Value>>,
}

fn public_key() -> Vec<u8> {
    let der: String = TEST_KEY
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect();
    let pair = RsaKeyPair::from_pkcs8(&STANDARD.decode(der).unwrap()).unwrap();
    pair.public().as_ref().to_vec()
}

async fn token(State(google): State<Arc<Google>>, body: String) -> (StatusCode, Json<Value>) {
    let assertion = body
        .split('&')
        .find_map(|p| p.strip_prefix("assertion="))
        .unwrap();
    assert!(body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"));
    let (input, sig) = assertion.rsplit_once('.').unwrap();
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public_key())
        .verify(input.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
        .expect("assertion is signed with the service account key");
    let claims: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(input.split('.').nth(1).unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(claims["iss"], "gateway@test-project.iam.example");
    assert_eq!(
        claims["scope"],
        "https://www.googleapis.com/auth/firebase.messaging"
    );
    *google.token_requests.lock().unwrap() += 1;
    (
        StatusCode::OK,
        Json(json!({"access_token": "at-1", "expires_in": 3600, "token_type": "Bearer"})),
    )
}

async fn send(
    State(google): State<Arc<Google>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(headers["authorization"], "Bearer at-1");
    let token = body["message"]["token"].as_str().unwrap().to_owned();
    google.messages.lock().unwrap().push(body);
    if token == "dead-token" {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"code": 404, "status": "NOT_FOUND",
                "details": [{"errorCode": "UNREGISTERED"}]}})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({"name": "projects/test-project/messages/1"})),
    )
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    url
}

async fn start(with_fcm: bool) -> (String, Arc<Google>) {
    let google = Arc::new(Google::default());
    let google_url = serve(
        Router::new()
            .route("/token", post(token))
            .route("/v1/projects/test-project/messages:send", post(send))
            .with_state(google.clone()),
    )
    .await;
    let config = Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        fcm: with_fcm.then(|| ServiceAccount {
            project_id: "test-project".into(),
            client_email: "gateway@test-project.iam.example".into(),
            private_key: TEST_KEY.into(),
            token_uri: format!("{google_url}/token"),
        }),
        validate_only: false,
        fcm_url: google_url,
        trusted_proxy: None,
        per_token_per_minute: 3,
        per_ip_per_minute: 1000,
    };
    (serve(rookla_push::app(config)).await, google)
}

async fn push(gateway: &str, body: Value) -> (StatusCode, Value) {
    let res = reqwest::Client::new()
        .post(format!("{gateway}/v1/push"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = res.status();
    (status, res.json().await.unwrap_or(Value::Null))
}

fn request(token: &str) -> Value {
    json!({
        "token": token,
        "payload": URL_SAFE_NO_PAD.encode([7u8; 120]),
        "urgency": "high",
        "ttl": 30,
    })
}

#[tokio::test]
async fn forwards_pushes_to_fcm() {
    let (gateway, google) = start(true).await;
    let (s, _) = push(&gateway, request("device-1")).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = push(&gateway, json!({"token":"device-1","payload":URL_SAFE_NO_PAD.encode([1u8; 8]),"urgency":"normal","ttl":86400})).await;
    assert_eq!(s, StatusCode::OK);
    // One access token serves both pushes.
    assert_eq!(*google.token_requests.lock().unwrap(), 1);
    let messages = google.messages.lock().unwrap().clone();
    assert_eq!(messages[0]["validate_only"], false);
    assert_eq!(
        messages[0]["message"],
        json!({
            "token": "device-1",
            "data": {"p": URL_SAFE_NO_PAD.encode([7u8; 120])},
            "android": {"priority": "HIGH", "ttl": "30s"},
        })
    );
    assert_eq!(messages[1]["message"]["android"]["priority"], "NORMAL");

    // Dead tokens are reported so the home server forgets the device.
    let (s, body) = push(&gateway, request("dead-token")).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::GONE, Some("unregistered"))
    );
}

#[tokio::test]
async fn rejects_bad_requests_and_floods() {
    let (gateway, google) = start(true).await;
    for body in [
        json!({"token":"t","payload":"not base64!","urgency":"high","ttl":1}),
        json!({"token":"","payload":"AAAA","urgency":"high","ttl":1}),
        json!({"token":"t","payload":URL_SAFE_NO_PAD.encode(vec![0u8; 3000]),"urgency":"high","ttl":1}),
        json!({"token":"t"}),
    ] {
        let (s, body) = push(&gateway, body).await;
        assert_eq!(
            (s, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_body"))
        );
    }
    for _ in 0..3 {
        assert_eq!(push(&gateway, request("busy")).await.0, StatusCode::OK);
    }
    let (s, body) = push(&gateway, request("busy")).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::TOO_MANY_REQUESTS, Some("rate_limited"))
    );
    assert_eq!(google.messages.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn runs_without_credentials() {
    let (gateway, _) = start(false).await;
    let (s, body) = push(&gateway, request("device-1")).await;
    assert_eq!(
        (s, body["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("fcm_unconfigured"))
    );
    let health: Value = reqwest::get(format!("{gateway}/health"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health, json!({"status": "ok", "fcm": false}));
}

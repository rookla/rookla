mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::{header, StatusCode as AxumStatus};
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use axum::Router;
use reqwest::{Method, StatusCode};
use sqlx::PgPool;

use common::{spawn, spawn_with};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

/// A small website on 127.0.0.1 and a counter of page requests.
async fn website() -> (SocketAddr, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = Router::new()
        .route(
            "/page",
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async {
                    (
                        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        r#"<html><head><title>Fallback</title>
                        <meta property="og:title" content="Hello &amp; welcome">
                        <meta property="og:description" content="A test page">
                        <meta property="og:site_name" content="Test site">
                        <meta property="og:image" content="/img.png">
                        </head><body>body</body></html>"#,
                    )
                }
            }),
        )
        .route("/redirect", get(|| async { Redirect::temporary("/page") }))
        .route(
            "/loop",
            get(|| async { Redirect::temporary("/loop") }),
        )
        .route(
            "/img.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], PNG) }),
        )
        .route(
            "/fake-image",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/html")],
                    r#"<head><meta property="og:title" content="t"><meta property="og:image" content="/evil.svg"></head>"#,
                )
            }),
        )
        .route(
            "/evil.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
                )
            }),
        )
        .route(
            "/text",
            get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "just text") }),
        )
        .route(
            "/missing",
            get(|| async { AxumStatus::NOT_FOUND.into_response() }),
        )
        .route(
            "/direct.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], PNG) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, hits)
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn query(url: &str) -> String {
    format!("/link-preview?url={}", encode(url))
}

fn image_query(url: &str) -> String {
    format!("/link-preview/image?url={}", encode(url))
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn fetches_and_caches_previews(db: PgPool) {
    let srv = spawn(db).await;
    let alice = srv.register("alice").await;
    let (site, hits) = website().await;
    let page = format!("http://{site}/page#section");

    let (status, body) = srv
        .call(Method::GET, &query(&page), Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["url"], format!("http://{site}/page"));
    assert_eq!(body["title"], "Hello & welcome");
    assert_eq!(body["description"], "A test page");
    assert_eq!(body["site_name"], "Test site");
    let image = body["image"].as_str().unwrap().to_owned();
    assert_eq!(image, format!("http://{site}/img.png"));

    // Cached: the site is not asked again.
    let (status, _) = srv
        .call(Method::GET, &query(&page), Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Redirects are followed (and checked), loops are not.
    let (status, body) = srv
        .call(
            Method::GET,
            &query(&format!("http://{site}/redirect")),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["title"], "Hello & welcome");
    for path in ["loop", "text", "missing"] {
        let (status, body) = srv
            .call(
                Method::GET,
                &query(&format!("http://{site}/{path}")),
                Some(&alice.token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["code"], "no_preview");
    }
    for bad in ["javascript:alert(1)", "file:///etc/passwd", "not a url"] {
        let (status, _) = srv
            .call(Method::GET, &query(bad), Some(&alice.token), None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{bad}");
    }

    // The image proxy serves images of known previews only.
    let res = srv
        .http
        .get(srv.url(&format!("/api/v0{}", image_query(&image))))
        .bearer_auth(&alice.token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert_eq!(res.bytes().await.unwrap().as_ref(), PNG);
    let (status, _) = srv
        .call(
            Method::GET,
            &image_query(&format!("http://{site}/direct.png")),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not an open proxy");

    // A link to an image is its own preview.
    let (status, body) = srv
        .call(
            Method::GET,
            &query(&format!("http://{site}/direct.png")),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["image"], format!("http://{site}/direct.png"));

    // Content that isn't really an image is refused despite its header.
    let (status, body) = srv
        .call(
            Method::GET,
            &query(&format!("http://{site}/fake-image")),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = srv
        .call(
            Method::GET,
            &image_query(body["image"].as_str().unwrap()),
            Some(&alice.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Logged-out requests are refused.
    let (status, _) = srv.call(Method::GET, &query(&page), None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "rookla_server::MIGRATOR")]
async fn refuses_private_targets_and_respects_switch(db: PgPool) {
    let (site, hits) = website().await;
    let page = format!("http://{site}/page");

    let srv = spawn_with(db.clone(), |c| c.previews.allow_private = false).await;
    let alice = srv.register("alice").await;
    let (status, _) = srv
        .call(Method::GET, &query(&page), Some(&alice.token), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "loopback must not be contacted"
    );

    let off = spawn_with(db, |c| c.previews.enabled = false).await;
    let bob = off.register("bob").await;
    let (status, body) = off
        .call(
            Method::GET,
            &query("https://example.org/"),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "no_preview");
}

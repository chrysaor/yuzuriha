//! A private fixture. Only the trusted host chooses a tenant binding.
use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use reqwest::{Client, Url};
use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::Notify, time::Instant};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_broker_check::{MAX, authorize, validate_reply};
use yuzuriha_engine::{Lookup, Trust, execute_with_lookup};

const ACTOR: &str = include_str!("../examples/lookup.ts");
// Observe the actual bridge before the normal actor maps errors to tags.
// Return only a fixed success sentinel or the validated integer.
const INSPECT: &str = r#"
export default async function inspect(ctx) {
    if (Reflect.ownKeys(ctx).sort().join() !== "input,tools" ||
        Reflect.ownKeys(ctx.input).join() !== "id" ||
        Reflect.ownKeys(ctx.tools).join() !== "lookup" ||
        !Object.isFrozen(ctx.tools)) return -1;
    try {
        return await ctx.tools.lookup(ctx.input.id);
    } catch (error) {
        if (!(error instanceof Error) || error.message !== "lookup failed") return -2;
        const details = Reflect.ownKeys(error).map(key => String(error[key])).join(" ");
        if (/synthetic-|https?:|Bearer |alpha|beta/.test(details)) return -3;
        return 1;
    }
}
"#;
const TOKENS: [&str; 2] = ["synthetic-alpha-key", "synthetic-beta-key"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Denied,
    Failed,
    Complete,
    Overloaded,
    Deadline,
    Cancelled,
}
struct Host {
    pool: AdaptivePool,
    urls: [Url; 2],
    audit: Vec<Outcome>,
    metrics: [usize; 6],
    cancel: Option<Arc<Notify>>,
}
impl Host {
    fn call(&mut self, principal: &str, request: &str, source: &str) -> Result<i32, Outcome> {
        let result = self.invoke(principal, request, source);
        let outcome = match &result {
            Err(e) => *e,
            Ok(_) => Outcome::Complete,
        };
        self.audit.push(outcome);
        self.metrics[outcome as usize] += 1;
        result
    }

    fn invoke(&mut self, principal: &str, request: &str, source: &str) -> Result<i32, Outcome> {
        let cancel = self.cancel.take();
        let (t, id) = authorize(principal, request).ok_or(Outcome::Denied)?;
        let url = self.urls[t].clone();
        let input = serde_json::json!({"id":id}).to_string();
        let at = Instant::now() + Duration::from_secs(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let mark = cancelled.clone();
        let lookup = Lookup::new(self.pool.clone(), t, t, at, id, move |id| async move {
            let Some(cancel) = cancel else {
                return fetch(url, t, id).await;
            };
            tokio::select! {
                biased;
                _ = cancel.notified() => {
                    mark.store(true, SeqCst);
                    Err(())
                }
                result = fetch(url, t, id) => result,
            }
        });
        let output = execute_with_lookup(Trust::Reviewed, source, &input, lookup).map_err(|e| {
            if e == yuzuriha_engine::Error::Deadline {
                Outcome::Deadline
            } else {
                Outcome::Failed
            }
        })?;
        if cancelled.load(SeqCst) {
            return Err(Outcome::Cancelled);
        }
        match output.as_str() {
            r#""denied""# => Err(Outcome::Denied),
            r#""overloaded""# => Err(Outcome::Overloaded),
            r#""deadline""# => Err(Outcome::Deadline),
            _ => serde_json::from_str(&output).map_err(|_| Outcome::Failed),
        }
    }
}

async fn fetch(url: Url, t: usize, id: String) -> Result<i32, ()> {
    let client = Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| ())?;
    let mut response = client
        .post(url)
        .bearer_auth(TOKENS[t])
        .body(id.clone())
        .send()
        .await
        .map_err(|_| ())?;
    if response.status() != StatusCode::OK {
        return Err(());
    }
    let mut encodings = response.headers().get_all(header::CONTENT_ENCODING).iter();
    let gzip = match (encodings.next(), encodings.next()) {
        (None, None) => false,
        (Some(e), None) if e == "gzip" => true,
        _ => return Err(()),
    };
    let mut wire = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if chunk.len() > MAX - wire.len() {
            return Err(());
        }
        wire.extend_from_slice(&chunk);
    }
    let body = if gzip {
        let mut decoded = vec![];
        MultiGzDecoder::new(&wire[..])
            .take((MAX + 1) as u64)
            .read_to_end(&mut decoded)
            .map_err(|_| ())?;
        if decoded.len() > MAX {
            return Err(());
        }
        decoded
    } else {
        wire
    };
    validate_reply(t, &id, &body).ok_or(())
}

#[derive(Default)]
struct Seen {
    requests: AtomicUsize,
    verified: AtomicUsize,
    redirected: AtomicUsize,
    cancel: Arc<Notify>,
}
async fn listener() -> (TcpListener, Url) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/lookup", l.local_addr().unwrap())).unwrap();
    (l, url)
}

async fn setup(p: AdaptivePool, seen: Arc<Seen>, mode: Arc<AtomicUsize>) -> [Url; 2] {
    let (capture, target) = listener().await;
    let hits = seen.clone();
    let catch = Router::new().fallback(move || async move {
        hits.redirected.fetch_add(1, SeqCst);
        StatusCode::FORBIDDEN
    });
    tokio::spawn(async move { axum::serve(capture, catch).await.unwrap() });
    let mut urls = vec![];
    for t in 0..2 {
        let (socket, url) = listener().await;
        urls.push(url);
        let (p, seen, mode, target) = (p.clone(), seen.clone(), mode.clone(), target.clone());
        let router = Router::new().fallback(move |req: Request| {
            let (p, seen, mode, target) = (p.clone(), seen.clone(), mode.clone(), target.clone());
            async move {
                seen.requests.fetch_add(1, SeqCst);
                let expected = format!("Bearer {}", TOKENS[t]);
                let s = p.snapshot();
                if req.method() != "POST"
                    || req.uri() != "/lookup"
                    || s.active != 1
                    || s.by_route[t][t] != 1
                    || req
                        .headers()
                        .get(header::AUTHORIZATION)
                        .is_none_or(|v| v != expected.as_str())
                {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let Ok(body) = axum::body::to_bytes(req.into_body(), 128).await else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let id = std::str::from_utf8(&body).unwrap_or_default();
                if id != "shared" && id != ["alpha", "beta"][t] {
                    return StatusCode::FORBIDDEN.into_response();
                }
                seen.verified.fetch_add(1, SeqCst);
                let current = mode.load(SeqCst);
                if current == 11 || current == 12 {
                    if current == 12 {
                        seen.cancel.notify_one();
                    }
                    return std::future::pending().await;
                }
                respond(t, id, current, target)
            }
        });
        tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    }
    urls.try_into().unwrap()
}

fn respond(t: usize, id: &str, mode: usize, target: Url) -> Response {
    let mut reply = serde_json::json!({"owner":t,"id":id,"value":([17,29][t])});
    match mode {
        1 => {
            return (
                StatusCode::TEMPORARY_REDIRECT,
                [(header::LOCATION, target.as_str())],
            )
                .into_response();
        }
        2 => {
            return (
                StatusCode::BAD_GATEWAY,
                "synthetic-private-payload".repeat(128),
            )
                .into_response();
        }
        3 => {
            reply["owner"] = (1 - t).into();
            reply["value"] = [29, 17][t].into();
        }
        4 => reply["id"] = "foreign".into(),
        5 => reply["extra"] = "synthetic-private-payload".into(),
        6 => reply["value"] = "synthetic-private-payload".into(),
        10 => {
            return serde_json::json!([t, id, ([17, 29][t])])
                .to_string()
                .into_response();
        }
        7..=9 => {
            let mut bytes = reply.to_string().into_bytes();
            bytes.resize(MAX + usize::from(mode != 7), b' ');
            if mode == 9 {
                return bytes.into_response();
            }
            let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
            gzip.write_all(&bytes).unwrap();
            let encoded = gzip.finish().unwrap();
            assert!(encoded.len() < MAX);
            return ([(header::CONTENT_ENCODING, "gzip")], encoded).into_response();
        }
        _ => {}
    }
    reply.to_string().into_response()
}

#[test]
fn two_tenants_share_a_tool_without_sharing_authority() {
    let server = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let seen = Arc::new(Seen::default());
    let mode = Arc::new(AtomicUsize::new(0));
    let cfg = Tenant {
        base: 1,
        max: 1,
        weight: 1,
        queue: 0,
        routes: vec![1, 0],
    };
    let peer = Tenant {
        routes: vec![0, 1],
        ..cfg.clone()
    };
    let pool = AdaptivePool::new(2, vec![1, 1], vec![cfg, peer]).unwrap();
    let empty = pool.snapshot();
    let urls = server.block_on(setup(pool.clone(), seen.clone(), mode.clone()));
    let mut host = Host {
        pool,
        urls,
        audit: vec![],
        metrics: [0; 6],
        cancel: None,
    };
    let shared = r#"{"tool":"lookup","id":"shared"}"#;
    for (who, req) in [
        ("unknown", shared),
        ("alpha", r#"["lookup","shared"]"#),
        ("alpha", r#"{"tool":"other","id":"shared"}"#),
        ("alpha", r#"{"tool":"lookup","id":"beta"}"#),
        ("beta", r#"{"tool":"lookup","id":"alpha"}"#),
        (
            "alpha",
            r#"{"tool":"lookup","id":"shared","tenant":"beta"}"#,
        ),
        (
            "beta",
            r#"{"tool":"lookup","id":"shared","url":"http://invalid"}"#,
        ),
        ("alpha", &format!("{shared:width$}", width = MAX + 1)),
    ] {
        assert_eq!(host.call(who, req, ACTOR), Err(Outcome::Denied));
    }
    let bypass = ACTOR.replace(
        "ctx.tools.lookup(ctx.input.id)",
        "Deno.core.ops.op_yuzuriha_lookup('beta')",
    );
    assert_eq!(host.call("alpha", shared, &bypass), Err(Outcome::Denied));
    assert_eq!(seen.requests.load(SeqCst), 0);
    let held = host
        .pool
        .try_start(
            0,
            0,
            Instant::now() + Duration::from_secs(5),
            std::future::pending::<Result<(), ()>>,
        )
        .unwrap();
    assert_eq!(host.call("alpha", shared, ACTOR), Err(Outcome::Overloaded));
    assert_eq!(seen.requests.load(SeqCst), 0);
    drop(held);
    assert_eq!(host.pool.snapshot(), empty);
    for (who, value) in [("alpha", 17), ("beta", 29)] {
        for m in 0..=10 {
            mode.store(m, SeqCst);
            let before = seen.requests.load(SeqCst);
            let output = host.call(who, &format!("{shared:MAX$}"), ACTOR);
            let expected = if m == 0 || m == 7 {
                Ok(value)
            } else {
                Err(Outcome::Failed)
            };
            assert_eq!(output, expected, "unexpected actor result for mode {m}");
            assert_eq!(seen.requests.load(SeqCst), before + 1);
            assert_eq!(seen.verified.load(SeqCst), before + 1);
            assert_eq!(seen.redirected.load(SeqCst), 0);
            assert_eq!(host.pool.snapshot(), empty);
        }
    }
    for (stall, failure) in [(11, Outcome::Deadline), (12, Outcome::Cancelled)] {
        if failure == Outcome::Cancelled {
            host.cancel = Some(seen.cancel.clone());
        }
        mode.store(stall, SeqCst);
        let before = seen.verified.load(SeqCst);
        assert_eq!(host.call("alpha", shared, ACTOR), Err(failure));
        assert_eq!(seen.verified.load(SeqCst), before + 1);
        assert_eq!(host.pool.snapshot(), empty);
        mode.store(0, SeqCst);
        assert_eq!(host.call("alpha", shared, ACTOR), Ok(17));
        assert_eq!(host.pool.snapshot(), empty);
    }
    assert_eq!(host.metrics, [9, 18, 6, 1, 1, 1]);
    assert_eq!(host.audit.len(), 36);
    let [denied, failed, completed, overloaded, deadline, cancelled] = host.metrics;
    println!(
        "denied={denied} failed={failed} completed={completed} overloaded={overloaded} deadline={deadline} cancelled={cancelled} recovery=ok"
    );
    // Keep the matched 36-call comparison above separate from bridge probes.
    for (who, value) in [("alpha", 17), ("beta", 29)] {
        let own = serde_json::json!({"tool":"lookup","id":who}).to_string();
        for (scenario, expected) in [(0, value), (1, 1), (2, 1), (3, 1), (5, 1), (6, 1)] {
            mode.store(scenario, SeqCst);
            let before = seen.requests.load(SeqCst);
            assert!(
                host.call(who, &own, INSPECT) == Ok(expected),
                "bridge probe failed in case {scenario}"
            );
            assert_eq!(seen.requests.load(SeqCst), before + 1);
            assert_eq!(seen.verified.load(SeqCst), before + 1);
            assert_eq!(seen.redirected.load(SeqCst), 0);
            assert_eq!(host.pool.snapshot(), empty);
        }
    }
    let diagnostics = format!("{:?} {:?}", host.metrics, host.audit);
    for secret in [
        TOKENS[0],
        TOKENS[1],
        "synthetic-private-payload",
        ACTOR,
        shared,
        "http://",
    ] {
        assert!(!diagnostics.contains(secret));
    }
}

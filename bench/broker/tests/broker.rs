//! A private fixture. Only the trusted host chooses a tenant binding.
use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{net::TcpListener, time::Instant};
use yuzuriha::{AdaptivePool, Tenant};
use yuzuriha_engine::{Lookup, Trust, execute_with_lookup};

const MAX: usize = 256;
const ACTOR: &str = r#"export default async function execute(ctx) {
    if (Object.keys(ctx.input).join() !== "id") throw Error("unexpected context");
    try { return await ctx.tools.lookup(ctx.input.id); }
    catch (error) { return error.message; }
}"#;
const TOKENS: [&str; 2] = ["synthetic-alpha-key", "synthetic-beta-key"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query<'a> {
    tool: &'a str,
    id: &'a str,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    owner: usize,
    id: String,
    value: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Denied,
    Failed,
    Complete,
}
struct Host {
    pool: AdaptivePool,
    urls: [Url; 2],
    audit: Vec<Outcome>,
    metrics: [usize; 3],
}
impl Host {
    fn call(&mut self, principal: &str, request: &str, source: &str) -> Result<String, Outcome> {
        let result = self.invoke(principal, request, source);
        let outcome = match &result {
            Err(e) => *e,
            Ok(output) if output.parse::<i32>().is_ok() => Outcome::Complete,
            Ok(_) => Outcome::Failed,
        };
        self.audit.push(outcome);
        self.metrics[outcome as usize] += 1;
        result
    }

    fn invoke(&self, principal: &str, request: &str, source: &str) -> Result<String, Outcome> {
        let t = match principal {
            "alpha" => 0,
            "beta" => 1,
            _ => return Err(Outcome::Denied),
        };
        if request.len() > MAX {
            return Err(Outcome::Denied);
        }
        let query: Query = serde_json::from_str(request).map_err(|_| Outcome::Denied)?;
        if query.tool != "lookup" || !["shared", principal].contains(&query.id) {
            return Err(Outcome::Denied);
        }
        let url = self.urls[t].clone();
        let input = serde_json::json!({"id":query.id}).to_string();
        let at = Instant::now() + Duration::from_secs(5);
        let lookup = Lookup::new(self.pool.clone(), t, t, at, query.id, move |id| {
            fetch(url, t, id)
        });
        execute_with_lookup(Trust::Reviewed, source, &input, lookup).map_err(|_| Outcome::Failed)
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
    let reply: Reply = serde_json::from_slice(&body).map_err(|_| ())?;
    if reply.owner != t || reply.id != id {
        return Err(());
    }
    Ok(reply.value)
}

#[derive(Default)]
struct Seen {
    requests: AtomicUsize,
    verified: AtomicUsize,
    redirected: AtomicUsize,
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
                respond(t, id, mode.load(SeqCst), target)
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
        metrics: [0; 3],
    };
    let shared = r#"{"tool":"lookup","id":"shared"}"#;
    for (who, req) in [
        ("unknown", shared),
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
    assert_eq!(
        host.call("alpha", shared, &bypass).unwrap(),
        r#""lookup denied""#
    );
    assert_eq!(seen.requests.load(SeqCst), 0);
    for (who, value) in [("alpha", "17"), ("beta", "29")] {
        for m in 0..=9 {
            mode.store(m, SeqCst);
            let before = seen.requests.load(SeqCst);
            let output = host.call(who, &format!("{shared:MAX$}"), ACTOR).unwrap();
            assert!(
                output
                    == if m == 0 || m == 7 {
                        value
                    } else {
                        r#""lookup failed""#
                    },
                "unexpected actor result for mode {m}"
            );
            assert_eq!(seen.requests.load(SeqCst), before + 1);
            assert_eq!(seen.verified.load(SeqCst), before + 1);
            assert_eq!(seen.redirected.load(SeqCst), 0);
            assert_eq!(host.pool.snapshot(), empty);
        }
    }
    assert_eq!(host.metrics, [7, 17, 4]);
    assert_eq!(host.audit.len(), 28);
    let diagnostics = format!("{:?} {:?}", host.metrics, host.audit);
    for secret in [TOKENS[0], TOKENS[1], "synthetic-private-payload"] {
        assert!(!diagnostics.contains(secret));
    }
}

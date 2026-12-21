use deno_core::futures::FutureExt;
use deno_core::{OpState, op2, v8};
use deno_error::JsErrorBox;
use std::pin::Pin;
use tokio::time::Instant;
use yuzuriha::{AdaptivePool, AdmissionError, Failure};

type Response = Pin<Box<dyn Future<Output = Result<i32, ()>>>>;

/// One lookup grant for a single reviewed invocation. The host chooses all
/// routing, authorization and timing data. The script supplies only an ID.
pub struct Lookup {
    pool: AdaptivePool,
    tenant: usize,
    upstream: usize,
    deadline: Instant,
    allowed_id: String,
    handler: Box<dyn FnOnce(String) -> Response + Send>,
}
impl Lookup {
    pub(crate) fn clamp(&mut self, at: Instant) {
        self.deadline = self.deadline.min(at);
    }

    /// Bind an object ID authorized by the host for this tenant.
    /// The handler runs only after admission. Include the entire bounded read
    /// in its future and never detach work. The deadline includes preparation.
    pub fn new<F, Fut>(
        pool: AdaptivePool,
        tenant: usize,
        upstream: usize,
        deadline: Instant,
        allowed_id: impl Into<String>,
        handler: F,
    ) -> Self
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = Result<i32, ()>> + 'static,
    {
        Self {
            pool,
            tenant,
            upstream,
            deadline,
            allowed_id: allowed_id.into(),
            handler: Box::new(move |id| Box::pin(handler(id))),
        }
    }
}

// Reserve at op dispatch. Lazy polling keeps host code outside the V8 callback.
#[op2(async(lazy), nofast)]
fn op_yuzuriha_lookup<'s, 'i>(
    scope: &mut v8::PinScope<'s, 'i>,
    state: &mut OpState,
    value: v8::Local<'s, v8::Value>,
) -> Result<impl Future<Output = Result<i32, JsErrorBox>> + use<>, JsErrorBox> {
    let denied = || JsErrorBox::generic("lookup denied");
    let id = v8::Local::<v8::String>::try_from(value).map_err(|_| denied())?;
    if !(1..=128).contains(&id.length()) {
        return Err(denied());
    }
    let id = id.to_rust_string_lossy(scope);
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(denied());
    }
    let lookup = state.try_take::<Lookup>().ok_or_else(denied)?;
    begin(lookup, id)
}

fn begin(
    lookup: Lookup,
    id: String,
) -> Result<impl Future<Output = Result<i32, JsErrorBox>>, JsErrorBox> {
    if id != lookup.allowed_id {
        return Err(JsErrorBox::generic("lookup denied"));
    }
    let Lookup {
        pool,
        tenant,
        upstream,
        deadline,
        handler,
        ..
    } = lookup;
    let job = pool
        .try_start(tenant, upstream, deadline, move || handler(id))
        .map_err(|e| match e {
            AdmissionError::Expired => JsErrorBox::generic("lookup deadline"),
            AdmissionError::QueueFull => JsErrorBox::generic("lookup overloaded"),
            _ => JsErrorBox::generic("lookup denied"),
        })?;
    Ok(async move {
        std::panic::AssertUnwindSafe(job)
            .catch_unwind()
            .await
            .map_err(|_| JsErrorBox::generic("lookup failed"))?
            .map_err(|e| match e {
                Failure::Deadline => JsErrorBox::generic("lookup deadline"),
                Failure::Upstream(()) => JsErrorBox::generic("lookup failed"),
            })
    })
}
deno_core::extension!(lookup_bridge, ops = [op_yuzuriha_lookup]);

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::pending,
        task::{Context, Waker},
        time::Duration,
    };
    use yuzuriha::Tenant;

    #[tokio::test]
    async fn synchronous_reservation_and_cancellation() {
        let t = Tenant {
            base: 1,
            max: 1,
            queue: 1,
            weight: 1,
            routes: vec![1],
        };
        let p = AdaptivePool::new(1, vec![1], vec![t]).unwrap();
        let empty = p.snapshot();
        let at = Instant::now() + Duration::from_secs(10);
        let start = || {
            begin(
                Lookup::new(p.clone(), 0, 0, at, "x", |_| pending()),
                "x".to_owned(),
            )
            .unwrap()
        };
        let mut first = Box::pin(start());
        assert_eq!(p.snapshot().active, 1);
        assert!(
            first
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let second = start();
        assert_eq!(p.snapshot().queued, [1]);
        drop(second);
        assert_eq!(p.snapshot().queued, [0]);
        let promoted = start();
        drop(first);
        assert_eq!(p.snapshot().active, 1);
        assert_eq!(p.snapshot().queued, [0]);
        drop(promoted);
        assert_eq!(p.snapshot(), empty);
    }
}

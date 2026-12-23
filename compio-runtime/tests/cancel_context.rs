use compio_runtime::{CancelToken, FutureExt, Runtime};

// Keep this in a downstream crate. With optimizations, the code attaching the
// token and the runtime looking it up may use different codegen units.
#[test]
fn cancel_context_crosses_crate_boundaries() {
    Runtime::new().unwrap().block_on(async {
        let token = CancelToken::new();
        let seen = CancelToken::current().with_cancel(token.clone()).await;
        assert_eq!(seen, Some(token));
        assert!(CancelToken::current().await.is_none());
    });
}

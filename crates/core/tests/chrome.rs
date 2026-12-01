//! Live checks against the locally installed Google Chrome (no Google account involved).
//!
//! Run with `cargo test -p gflow-core --test chrome -- --ignored`.

use std::time::Duration;

use gflow_core::{
    GfError,
    chrome::{BrowserHandle, BrowserOptions, Visibility, find_chrome},
};

#[tokio::test]
#[ignore = "starts the local Google Chrome"]
async fn test_should_launch_headless_chrome_and_read_an_empty_session() {
    let chrome = find_chrome(None).await.expect("Google Chrome is installed");
    let dir = tempfile::tempdir().expect("tempdir");
    let options = BrowserOptions {
        chrome,
        user_data_dir: dir.path().join("chrome"),
        visibility: Visibility::Headless,
        navigation_timeout: Duration::from_secs(30),
        profile: "probe".into(),
        proxy: None,
        warmup: Duration::ZERO,
    };
    let browser = BrowserHandle::launch(options).await.expect("launch");
    let session = browser.session().await;
    assert!(
        matches!(session, Err(GfError::SignedOut { ref profile }) if profile == "probe"),
        "{session:?}"
    );
    browser.shutdown().await;
}

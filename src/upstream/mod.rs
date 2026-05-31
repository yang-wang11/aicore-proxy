pub mod token;

pub use token::{TokenRefresher, TokenSnapshot};

use std::time::Duration;

/// Build the `reqwest::Client` used for *all* upstream calls (auth + inference).
/// `connect_timeout` and `request_timeout` are per-attempt; total deadlines are
/// enforced by the retry loop, not here (§3.9).
pub fn build_http_client(
    connect_timeout: Duration,
    request_timeout: Duration,
    pool_max_idle_per_host: usize,
) -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(connect_timeout)
        .timeout(request_timeout)
        .pool_max_idle_per_host(pool_max_idle_per_host)
        .tcp_nodelay(true)
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .build()
}

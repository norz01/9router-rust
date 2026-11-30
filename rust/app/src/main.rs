mod original;
mod units;

use std::net::SocketAddr;

use axum::serve::ListenerExt;
use config_rs::load_config;
use original::shutdown_signal;

#[tokio::main]
async fn main() {
    original::report_fallbacks();
    let config = load_config();
    let original = original::Original::start().await;
    let app = units::router().with_state(original.clone());
    let port = config.port as u16;
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))
        .await
        .expect("binding the port");
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("serving");
    original.stop();
}

//! banchina-daemon: root axum daemon wrapping the read-only portuale CLI.

use banchina_daemon::{AppState, app, config::Config};

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    let state = AppState {
        config: config.clone(),
    };
    let listener = tokio::net::TcpListener::bind(&config.listen)
        .await
        .expect("banchina: failed to bind BANCHINA_LISTEN");
    eprintln!("banchina-daemon listening on {}", config.listen);
    axum::serve(listener, app(state))
        .await
        .expect("banchina: server error");
}

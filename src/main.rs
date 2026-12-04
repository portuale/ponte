//! ponte-daemon: root axum daemon wrapping the read-only portuale CLI.

use ponte_daemon::{AppState, app, config::Config, jobs::JobManager};

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    let jobs = JobManager::new(config.job_dir.clone(), config.max_jobs);
    let state = AppState::new(config.clone(), jobs);
    state.start_watcher();
    state.start_eager();
    ponte_daemon::pages_ops::warm_default_plan(&state);
    let listener = tokio::net::TcpListener::bind(&config.listen)
        .await
        .expect("ponte: failed to bind PONTE_LISTEN");
    eprintln!("ponte-daemon listening on {}", config.listen);
    axum::serve(listener, app(state))
        .await
        .expect("ponte: server error");
}

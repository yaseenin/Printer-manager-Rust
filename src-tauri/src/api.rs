use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Json},
    routing::get,
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
    task::JoinHandle,
};

use crate::store::{self, DatabasePaths};

const API_ADDRESS: &str = "0.0.0.0:5000";

#[derive(Deserialize)]
struct DaysQuery {
    days: Option<i64>,
}

async fn index() -> Json<Value> {
    Json(json!({"status":"PrintShop API v14 running"}))
}

async fn database_status(State(paths): State<Arc<DatabasePaths>>) -> Json<Value> {
    Json(store::database_status(&paths))
}

fn db_error(error: String) -> (StatusCode, Json<Value>) {
    let status = if error.starts_with("Database file not found:") {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    (status, Json(json!({"error":error})))
}

async fn dashboard(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::dashboard(&paths)).await
        .map_err(|error| db_error(format!("Dashboard worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn machines(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::machine_list(&paths)).await
        .map_err(|error| db_error(format!("Machine-list worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn reports(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::reports(&paths)).await
        .map_err(|error| db_error(format!("Reports worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn analytics_daily(
    State(paths): State<Arc<DatabasePaths>>,
    Query(query): Query<DaysQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let days = query.days.unwrap_or(7);
    let result = tokio::task::spawn_blocking(move || store::analytics_daily(&paths, days)).await
        .map_err(|error| db_error(format!("Daily analytics worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn analytics_heatmap(
    State(paths): State<Arc<DatabasePaths>>,
    Query(query): Query<DaysQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let days = query.days.unwrap_or(7);
    let result = tokio::task::spawn_blocking(move || store::analytics_heatmap(&paths, days)).await
        .map_err(|error| db_error(format!("Heatmap worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn analytics_live(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::analytics_live(&paths)).await
        .map_err(|error| db_error(format!("Live analytics worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn analytics_peak(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::analytics_peak(&paths)).await
        .map_err(|error| db_error(format!("Peak analytics worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

pub struct ApiServerHandle {
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    task: Mutex<Option<JoinHandle<Result<(), std::io::Error>>>>,
}

pub async fn start(paths: DatabasePaths) -> Result<ApiServerHandle, String> {
    let listener = TcpListener::bind(API_ADDRESS)
        .await
        .map_err(|error| format!("Could not start local API on {API_ADDRESS}: {error}"))?;

    let address = listener.local_addr()
        .map_err(|error| format!("Could not read local API address: {error}"))?;
    let shared_paths = Arc::new(paths);

    let app = Router::new()
        .route("/", get(index))
        .route("/health", get(database_status))
        .route("/dashboard", get(dashboard))
        .route("/machines", get(machines))
        .route("/reports", get(reports))
        .route("/analytics/daily", get(analytics_daily))
        .route("/analytics/heatmap", get(analytics_heatmap))
        .route("/analytics/live", get(analytics_live))
        .route("/analytics/peak", get(analytics_peak))
        .with_state(shared_paths);

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async { let _ = shutdown_rx.await; })
            .await
    });

    tracing::info!("Local compatibility API listening on http://{address}");
    Ok(ApiServerHandle {
        shutdown: Mutex::new(Some(shutdown_tx)),
        task: Mutex::new(Some(task)),
    })
}

pub async fn stop(server: &ApiServerHandle) -> Result<(), String> {
    if let Some(shutdown) = server.shutdown.lock().await.take() {
        let _ = shutdown.send(());
    }
    if let Some(task) = server.task.lock().await.take() {
        task.await.map_err(|error| format!("API server task failed: {error}"))?
            .map_err(|error| format!("API server shutdown failed: {error}"))?;
    }
    tracing::info!("Local compatibility API stopped");
    Ok(())
}

use axum::{
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Json,
    routing::{get, post},
    Router,
};
use chrono::NaiveDateTime;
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
struct ConsumableNoteRequest { machine_id: i64, code: String, note: String }
#[derive(Deserialize)]
struct ConsumableResetRequest { machine_id: i64, code: String, new_counter: i64, note: String }

async fn consumables_list(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || crate::consumables::list(&paths.consumables, &paths.primary)).await
        .map_err(|error| db_error(format!("Consumables worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}
async fn consumables_logs(State(paths): State<Arc<DatabasePaths>>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || crate::consumables::logs(&paths.consumables)).await
        .map_err(|error| db_error(format!("Consumables log worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}
async fn consumables_seed(State(paths): State<Arc<DatabasePaths>>, Json(request): Json<crate::consumables::SeedRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || crate::consumables::seed(&paths.consumables, request.machine_id, request.current_counter)).await
        .map_err(|error| db_error(format!("Consumables seed worker failed: {error}")))?;
    result.map(|inserted| Json(json!({"inserted":inserted}))).map_err(db_error)
}
async fn consumables_note(State(paths): State<Arc<DatabasePaths>>, Json(request): Json<ConsumableNoteRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || crate::consumables::update_note(&paths.consumables, request.machine_id, &request.code, &request.note)).await
        .map_err(|error| db_error(format!("Consumables note worker failed: {error}")))?;
    result.map(|_| Json(json!({"ok":true}))).map_err(db_error)
}
async fn consumables_reset(State(paths): State<Arc<DatabasePaths>>, Json(request): Json<ConsumableResetRequest>) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || crate::consumables::reset(&paths.consumables, request.machine_id, &request.code, request.new_counter, &request.note)).await
        .map_err(|error| db_error(format!("Consumables reset worker failed: {error}")))?;
    result.map(|_| Json(json!({"ok":true}))).map_err(db_error)
}

#[derive(Deserialize)]
struct DaysQuery {
    days: Option<i64>,
}

#[derive(Deserialize)]
struct AnalyticsReportQuery {
    start_date: String,
    end_date: String,
    machine_id: Option<i64>,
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

async fn analytics_report(
    State(paths): State<Arc<DatabasePaths>>,
    Query(query): Query<AnalyticsReportQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || {
        store::analytics_report(&paths, &query.start_date, &query.end_date, query.machine_id)
    }).await.map_err(|error| db_error(format!("Analytics report worker failed: {error}")))?;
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

async fn analytics_live(
    State(paths): State<Arc<DatabasePaths>>,
    Extension(app_started_at): Extension<NaiveDateTime>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || store::analytics_live(&paths, app_started_at)).await
        .map_err(|error| db_error(format!("Live analytics worker failed: {error}")))?;
    result.map(Json).map_err(db_error)
}

async fn analytics_live_detail(
    State(paths): State<Arc<DatabasePaths>>,
    Extension(app_started_at): Extension<NaiveDateTime>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let result = tokio::task::spawn_blocking(move || {
        store::analytics_live_detail(&paths, app_started_at)
    }).await.map_err(|error| db_error(format!("Live analytics worker failed: {error}")))?;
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

pub async fn start(paths: DatabasePaths, app_started_at: NaiveDateTime) -> Result<ApiServerHandle, String> {
    let listener = match TcpListener::bind(API_ADDRESS).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(
                "Local compatibility API could not bind to {API_ADDRESS}; continuing without the API server: {error}"
            );
            return Ok(ApiServerHandle {
                shutdown: Mutex::new(None),
                task: Mutex::new(None),
            });
        }
    };

    let address = listener.local_addr()
        .map_err(|error| format!("Could not read local API address: {error}"))?;
    let shared_paths = Arc::new(paths);

    let app = Router::new()
        .route("/", get(index))
        .route("/health", get(database_status))
        .route("/dashboard", get(dashboard))
        .route("/machines", get(machines))
        .route("/reports", get(reports))
        .route("/consumables", get(consumables_list))
        .route("/consumables/logs", get(consumables_logs))
        .route("/consumables/seed", post(consumables_seed))
        .route("/consumables/note", post(consumables_note))
        .route("/consumables/reset", post(consumables_reset))
        .route("/analytics/daily", get(analytics_daily))
        .route("/analytics/report", get(analytics_report))
        .route("/analytics/heatmap", get(analytics_heatmap))
        .route("/analytics/live/detail", get(analytics_live_detail).layer(Extension(app_started_at)))
        .route("/analytics/live", get(analytics_live).layer(Extension(app_started_at)))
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
        tracing::info!("Local compatibility API stopped");
    }
    Ok(())
}

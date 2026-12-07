use axum::{
    http::StatusCode,
    response::{IntoResponse, Json},
    routing::get,
    Router,
};
use serde::Serialize;
use tokio::{
    net::TcpListener,
    sync::{oneshot, Mutex},
    task::JoinHandle,
};

const API_ADDRESS: &str = "0.0.0.0:5000";

#[derive(Serialize)]
struct ApiStatus {
    status: &'static str,
}

#[derive(Serialize)]
struct ApiUnavailable {
    error: &'static str,
}

async fn index() -> Json<ApiStatus> {
    Json(ApiStatus {
        status: "PrintShop API v14 running",
    })
}

async fn database_not_connected() -> impl IntoResponse {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(ApiUnavailable {
            error: "Database integration is not connected yet",
        }),
    )
}

pub struct ApiServerHandle {
    shutdown: Mutex<Option<oneshot::Sender<()>>>,
    task: Mutex<Option<JoinHandle<Result<(), std::io::Error>>>>,
}

pub async fn start() -> Result<ApiServerHandle, String> {
    let listener = TcpListener::bind(API_ADDRESS)
        .await
        .map_err(|error| format!("Could not start local API on {API_ADDRESS}: {error}"))?;

    let address = listener
        .local_addr()
        .map_err(|error| format!("Could not read local API address: {error}"))?;

    let app = Router::new()
        .route("/", get(index))
        .route("/dashboard", get(database_not_connected))
        .route("/machines", get(database_not_connected))
        .route("/reports", get(database_not_connected))
        .route("/analytics/daily", get(database_not_connected))
        .route("/analytics/heatmap", get(database_not_connected))
        .route("/analytics/live", get(database_not_connected))
        .route("/analytics/peak", get(database_not_connected));

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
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
        task.await
            .map_err(|error| format!("API server task failed: {error}"))?
            .map_err(|error| format!("API server shutdown failed: {error}"))?;
    }

    tracing::info!("Local compatibility API stopped");
    Ok(())
}

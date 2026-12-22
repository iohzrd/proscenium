//! `POST /api/v1/reports`: a report of a user or a post to the operator. The report form
//! of the web pages (`web::report`) stores reports through `store` too.

use super::{AppState, ClientAddress, internal_error};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use protocol::ReportRequest;
use serde::Serialize;
use tokio::time::Instant;

/// The largest body of a report request, in bytes.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Why a report was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportError {
    /// `limits.max_reports_per_hour` reports were stored within the last hour, or
    /// `limits.reports_per_address_per_hour` came from the client's address.
    TooMany,
    Internal,
}

impl ReportError {
    pub fn status(self) -> StatusCode {
        match self {
            Self::TooMany => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::TooMany => "too many reports right now; try again later",
            Self::Internal => "internal error",
        }
    }
}

/// Store `report`, which came in through `source` (`web` or `api`) from `address`.
/// Returns the report's id.
pub async fn store(
    state: &AppState,
    address: ClientAddress,
    report: ReportRequest,
    source: &str,
) -> Result<i64, ReportError> {
    if !state
        .rate_limits
        .reports
        .try_acquire(address.0, Instant::now())
    {
        return Err(ReportError::TooMany);
    }
    let stored = state
        .storage
        .insert_report(&report, source, state.config.limits.max_reports_per_hour)
        .await
        .map_err(|e| {
            internal_error(e);
            ReportError::Internal
        })?;
    let id = stored.ok_or(ReportError::TooMany)?;
    tracing::info!(
        "[reports] report {id} ({}) of {}",
        report.reason.as_str(),
        report.target.fmt_short()
    );
    Ok(id)
}

#[derive(Serialize)]
struct Message {
    message: &'static str,
}

async fn report(
    State(state): State<AppState>,
    address: ClientAddress,
    Json(request): Json<ReportRequest>,
) -> (StatusCode, Json<Message>) {
    match store(&state, address, request, "api").await {
        Ok(_) => (
            StatusCode::CREATED,
            Json(Message {
                message: "report received",
            }),
        ),
        Err(e) => (
            e.status(),
            Json(Message {
                message: e.message(),
            }),
        ),
    }
}

/// The route sends no CORS headers, so a browser does not deliver a cross-origin POST
/// with a JSON body to it.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/reports", post(report))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}

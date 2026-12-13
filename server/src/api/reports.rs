//! `POST /api/v1/reports`: a report of a user or a post to the operator. The report form
//! of the web pages (`web::report`) stores reports through `store` too.

use super::{AppState, internal_error};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use protocol::{MAX_REPORT_CONTACT, MAX_REPORT_DETAILS, ReportRequest};
use serde::Serialize;

/// The largest body of a report request, in bytes.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Why a report was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportError {
    /// `details` or `contact` is longer than the protocol allows.
    TooLong,
    /// `limits.max_reports_per_hour` reports were stored within the last hour.
    TooMany,
    Internal,
}

impl ReportError {
    pub fn status(self) -> StatusCode {
        match self {
            Self::TooLong => StatusCode::BAD_REQUEST,
            Self::TooMany => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::TooLong => "the details or the contact address are too long",
            Self::TooMany => "too many reports right now; try again later",
            Self::Internal => "internal error",
        }
    }
}

/// Store `report`, which came in through `source` (`web` or `api`), with its text
/// trimmed. Returns the report's id.
pub async fn store(
    state: &AppState,
    mut report: ReportRequest,
    source: &str,
) -> Result<i64, ReportError> {
    report.details = report.details.trim().to_string();
    report.contact = report.contact.trim().to_string();
    if report.details.len() > MAX_REPORT_DETAILS || report.contact.len() > MAX_REPORT_CONTACT {
        return Err(ReportError::TooLong);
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
    Json(request): Json<ReportRequest>,
) -> (StatusCode, Json<Message>) {
    match store(&state, request, "api").await {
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

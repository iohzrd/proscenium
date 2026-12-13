//! The report form: `GET /report` shows it, `POST /report` stores the report for the
//! operator (`proscenium-server reports` lists them).

use super::layout;
use crate::api::{AppState, ReportError, store_report};
use axum::Router;
use axum::extract::{DefaultBodyLimit, Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use maud::html;
use protocol::{Id, MAX_REPORT_CONTACT, MAX_REPORT_DETAILS, Pubkey, ReportReason, ReportRequest};
use serde::Deserialize;

/// The largest body of a sent form, in bytes: the fields at their longest are percent-
/// encoded to at most three times their size.
const MAX_FORM_BYTES: usize = 16 * 1024;
/// Where a stored report leads, so that a reload does not send the form again.
const SENT: &str = "/report/sent";

/// The fields of the form, and of the link to it (`user` and `post`).
#[derive(Deserialize, Default)]
struct ReportForm {
    #[serde(default)]
    user: String,
    #[serde(default)]
    post: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    details: String,
    #[serde(default)]
    contact: String,
    /// A field no person sees. A form that arrives with it filled in was filled in by a
    /// program and is not stored.
    #[serde(default)]
    website: String,
}

impl ReportForm {
    /// The report the form describes, or what is wrong with the form.
    fn to_request(&self) -> Result<ReportRequest, &'static str> {
        let target: Pubkey = self
            .user
            .trim()
            .parse()
            .map_err(|_| "The public key of the user is not valid.")?;
        let post = match self.post.trim() {
            "" => None,
            id => Some(
                id.parse::<Id>()
                    .map_err(|_| "The id of the post is not valid.")?,
            ),
        };
        let reason: ReportReason = self.reason.parse().map_err(|()| "Choose a reason.")?;
        Ok(ReportRequest {
            target,
            post,
            reason,
            details: self.details.clone(),
            contact: self.contact.clone(),
        })
    }
}

fn form_page(state: &AppState, form: &ReportForm, error: Option<&str>) -> Html<String> {
    let content = html! {
        h1.section-title { "Report a user or a post" }
        @if let Some(error) = error {
            p.form-error { (error) }
        }
        form.report-form method="post" action="/report" {
            label for="user" { "Public key of the user" }
            input #user name="user" type="text" required value=(form.user)
                autocomplete="off" spellcheck="false";
            label for="post" { "Id of the post (empty to report the user)" }
            input #post name="post" type="text" value=(form.post)
                autocomplete="off" spellcheck="false";
            label for="reason" { "Reason" }
            select #reason name="reason" required {
                option value="" selected[form.reason.is_empty()] { "Choose a reason" }
                @for reason in ReportReason::ALL {
                    option value=(reason.as_str()) selected[form.reason == reason.as_str()] {
                        (reason.label())
                    }
                }
            }
            label for="details" { "Details (optional)" }
            textarea #details name="details" rows="5" maxlength=(MAX_REPORT_DETAILS) {
                (form.details)
            }
            label for="contact" { "How we can reach you (optional)" }
            input #contact name="contact" type="text" maxlength=(MAX_REPORT_CONTACT)
                value=(form.contact) autocomplete="email";
            div.form-extra aria-hidden="true" {
                label for="website" { "Leave this field empty" }
                input #website name="website" type="text" tabindex="-1" autocomplete="off";
            }
            button.btn type="submit" { "Send report" }
        }
        p.form-note {
            "The report goes to the operator of this server, who can remove a user or a post \
             from this server. It does not reach the reported user. Do not attach or paste \
             illegal material; the public key and the post are enough to find it. See the "
            a href="/child-safety" { "child safety standards" }
            " and the "
            a href="/privacy" { "privacy policy" }
            "."
        }
    };
    Html(layout::page("Report", &state.config.server.name, content).into_string())
}

async fn show_form(State(state): State<AppState>, Query(form): Query<ReportForm>) -> Html<String> {
    form_page(&state, &form, None)
}

/// Store the report of a sent form and lead to `SENT`. A form with a mistake is shown
/// again with what is wrong. A form sent by another site's page is refused.
async fn send_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<ReportForm>,
) -> Response {
    let cross_site = headers
        .get("sec-fetch-site")
        .is_some_and(|site| site.as_bytes() == b"cross-site");
    if cross_site {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !form.website.is_empty() {
        return Redirect::to(SENT).into_response();
    }
    let request = match form.to_request() {
        Ok(request) => request,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                form_page(&state, &form, Some(error)),
            )
                .into_response();
        }
    };
    match store_report(&state, request, "web").await {
        Ok(_) => Redirect::to(SENT).into_response(),
        Err(error) => {
            let text = match error {
                ReportError::TooLong => "The details or the contact address are too long.",
                ReportError::TooMany => {
                    "Too many reports arrived within the last hour. Try again later, or write \
                     to the contact address in the child safety standards."
                }
                ReportError::Internal => "The report could not be stored. Try again later.",
            };
            (error.status(), form_page(&state, &form, Some(text))).into_response()
        }
    }
}

async fn sent_page(State(state): State<AppState>) -> Html<String> {
    let content = html! {
        h1.section-title { "Report received" }
        p.form-note {
            "Thank you. The operator of this server reviews reports, and reports about the \
             safety of children first."
        }
        p.form-note {
            "In the app you can also block the user, which hides their posts on your device \
             and can delete them from it."
        }
    };
    Html(layout::page("Report received", &state.config.server.name, content).into_string())
}

/// Path of the report form for the user `user`, or for their post `post`.
pub fn report_href(user: &Pubkey, post: Option<&Id>) -> String {
    match post {
        Some(post) => format!("/report?user={user}&post={post}"),
        None => format!("/report?user={user}"),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/report", get(show_form).post(send_form))
        .route(SENT, get(sent_page))
        .layer(DefaultBodyLimit::max(MAX_FORM_BYTES))
}

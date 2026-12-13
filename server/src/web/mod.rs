mod documents;
mod layout;
mod media;
mod pages;
mod report;

use crate::api::{AppState, html_security_headers};
use axum::Router;
use tower_http::set_header::SetResponseHeaderLayer;

/// HTML page routes, whose responses carry the headers of `html_security_headers`, and
/// the media route.
pub fn routes() -> Router<AppState> {
    let mut router = pages::routes()
        .merge(documents::routes())
        .merge(report::routes());
    for (name, value) in html_security_headers() {
        router = router.layer(SetResponseHeaderLayer::overriding(name, value));
    }
    router.merge(media::routes())
}

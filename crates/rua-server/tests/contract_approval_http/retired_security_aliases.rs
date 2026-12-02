use axum::http::{Method, StatusCode};
use serde_json::json;

use super::support::{build_full_app, request};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn security_prefixed_approval_aliases_are_retired() {
    let app = build_full_app();

    for (method, path, body) in [
        (
            Method::POST,
            "/api/security/request-approval",
            Some(json!({"tool_name": "shell"})),
        ),
        (Method::GET, "/api/security/pending-approvals", None),
        (
            Method::POST,
            "/api/security/pending-approvals/approval-1/approve",
            None,
        ),
        (
            Method::POST,
            "/api/security/pending-approvals/approval-1/deny",
            None,
        ),
        (
            Method::POST,
            "/api/security/approvals/approval-1/approve",
            None,
        ),
        (
            Method::POST,
            "/api/security/approvals/approval-1/deny",
            None,
        ),
        (
            Method::POST,
            "/api/security/approvals/approval-1/reject",
            None,
        ),
    ] {
        let response = request(&app.app, method.clone(), path, body, Some("default")).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{method} {path} must be retired"
        );
    }
}

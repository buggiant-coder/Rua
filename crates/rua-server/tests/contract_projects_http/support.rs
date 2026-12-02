use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request};
use axum::response::Response;
use axum::Router;
use http_body_util::BodyExt;
use rua_channel::core::console::ConsoleChatFacade;
use rua_server::{router, AppState, ServerProfile};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

pub struct TestApp {
    pub app: Router,
    pub state: AppState,
    pub _temp: TempDir,
}

pub fn build_app() -> TestApp {
    build_app_with_console_facade(None)
}

pub fn build_app_with_console_facade(facade: Option<Arc<dyn ConsoleChatFacade>>) -> TestApp {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut state = AppState::from_tempdir(temp.path().join("data"), ServerProfile::Test);
    if let Some(facade) = facade {
        state.console_facade = facade;
    }
    // Structural authentication is always on. Register one fixture user and
    // attach its signed token to every request made through this TestApp.
    let token = state
        .auth
        .register_user("fixture-user", "fixture-password", None)
        .expect("register fixture user");
    let app = router::build_app(state.clone(), None).layer(axum::middleware::from_fn(
        move |mut request: Request<Body>, next: axum::middleware::Next| {
            let token = token.clone();
            async move {
                request.headers_mut().insert(
                    header::AUTHORIZATION,
                    format!("Bearer {token}")
                        .parse()
                        .expect("fixture authorization header"),
                );
                next.run(request).await
            }
        },
    ));
    TestApp {
        app,
        state,
        _temp: temp,
    }
}

pub fn local_device_id(state: &AppState) -> String {
    state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .map(|device| hex::encode(device.device_id_short()))
        .expect("local Device")
}

pub async fn request(app: &Router, method: Method, uri: &str, body: Option<Value>) -> Response {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&value).unwrap())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("response")
}

pub async fn json(response: Response) -> Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

pub async fn wait_for_chat_idle(state: &rua_server::AppState, chat_id: &str) {
    let address = rua_core::ChatAddress::new(chat_id);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if state
                .conversation_authority
                .active_turn(&address)
                .await
                .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Project Chat did not become idle");
}
